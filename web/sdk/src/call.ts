// The media layer's WebRTC (SPEC.md §3.5, §3.6). The room decides; this file
// carries its media commands out. A remote track is known by the order of its
// transceiver and by its mid, never by its track id, which browsers do not
// keep from end to end.

import { fromBase64url } from "./bytes.ts";
import type { Room } from "./room.ts";
import { attach, connectionConfig } from "./transform.ts";
import type { MediaCommand, RemoteTrack, Signal, Slot, Slots } from "./types.ts";

export const SLOTS: readonly Slot[] = ["camera", "screen", "mic", "screen_audio"];

export function kindOf(slot: Slot): "video" | "audio" {
  return slot === "camera" || slot === "screen" ? "video" : "audio";
}

/** The most each slot sends, in bits per second. */
export const MAX_BITRATE: Readonly<Record<Slot, number>> = {
  camera: 1_000_000,
  screen: 2_500_000,
  mic: 32_000,
  screen_audio: 96_000,
};

export interface CallOptions {
  /** The frame worker. A module worker running the package's worker.js by default. */
  worker?: Worker;
  /** Replaces the limits of `MAX_BITRATE` for the slots it names. */
  maxBitrate?: Partial<Record<Slot, number>>;
}

/** Frames through this member's transforms since the call began. */
export interface FrameStats {
  encrypted: number;
  decrypted: number;
  /** Frames that could not be encrypted or decrypted, or came from the wrong sender. */
  dropped: number;
}

type TrackListener = (leaf: number, slot: Slot, track: MediaStreamTrack | null) => void;
type SlotsListener = (leaf: number, slots: Slots) => void;

export class Call {
  private readonly worker: Worker;
  private readonly maxBitrate: Record<Slot, number>;
  private readonly local = new Map<Slot, MediaStreamTrack>();
  private readonly peers = new Map<number, Peer>();
  private sfu: SfuLink | undefined;
  private nextReceiver = 0;
  /** Each member's tracks that could carry media, by slot. */
  private readonly tracks = new Map<number, Map<Slot, MediaStreamTrack>>();
  /** What each member's last `slots` said. */
  private readonly remoteSlots = new Map<number, Slots>();
  private readonly shown = new Map<number, Map<Slot, MediaStreamTrack>>();
  private readonly trackListeners = new Set<TrackListener>();
  private readonly slotsListeners = new Set<SlotsListener>();
  private readonly stopListening: () => void;

  constructor(
    readonly room: Room,
    options: CallOptions = {},
  ) {
    this.worker =
      options.worker ?? new Worker(new URL("./worker.js", import.meta.url), { type: "module" });
    this.maxBitrate = { ...MAX_BITRATE, ...options.maxBitrate };
    this.stopListening = room.onMedia((command) => this.carryOut(command));
  }

  /** What this member sends on `slot`; null stops it. Never renegotiates. */
  async setTrack(slot: Slot, track: MediaStreamTrack | null): Promise<void> {
    if (track === null) this.local.delete(slot);
    else this.local.set(slot, track);
    const senders = [...this.peers.values()].map((peer) => peer.sender(slot));
    if (this.sfu !== undefined) senders.push(this.sfu.sender(slot));
    await Promise.all(senders.map((sender) => sender?.replaceTrack(track)));
    this.room.setSlots(this.slots());
  }

  /** A member's track on a slot while the slot is on, and null when it stops. */
  onTrack(listener: TrackListener): () => void {
    this.trackListeners.add(listener);
    return () => this.trackListeners.delete(listener);
  }

  /** Which slots a member says carry media. */
  onSlots(listener: SlotsListener): () => void {
    this.slotsListeners.add(listener);
    return () => this.slotsListeners.delete(listener);
  }

  close(): void {
    this.stopListening();
    for (const leaf of [...this.peers.keys()]) this.closePeer(leaf);
    this.sfu?.close();
    this.sfu = undefined;
    this.worker.terminate();
  }

  stats(): Promise<FrameStats> {
    const channel = new MessageChannel();
    const answer = new Promise<FrameStats>((resolve) => {
      channel.port1.onmessage = (event: MessageEvent<FrameStats>) => resolve(event.data);
    });
    this.worker.postMessage({ type: "stats", port: channel.port2 }, [channel.port2]);
    return answer;
  }

  localTrack(slot: Slot): MediaStreamTrack | null {
    return this.local.get(slot) ?? null;
  }

  configuration(): RTCConfiguration {
    return { ...connectionConfig, iceServers: this.room.iceServers };
  }

  /** Without STUN, as SPEC.md §3.6 says: Chromium drops media from an address it knows as a STUN server. */
  sfuConfiguration(): RTCConfiguration {
    const iceServers = this.room.iceServers.flatMap((server) => {
      const urls = [server.urls].flat().filter((url) => !url.startsWith("stun"));
      return urls.length > 0 ? [{ ...server, urls }] : [];
    });
    return { ...connectionConfig, iceServers };
  }

  /** Prefers the slot's codec, limits its bitrate and attaches the sender's transform. */
  prepareSender(transceiver: RTCRtpTransceiver, slot: Slot): void {
    preferCodec(transceiver, kindOf(slot));
    this.limit(transceiver.sender, slot);
    attach(this.worker, transceiver.sender, { side: "send", slot: SLOTS.indexOf(slot) });
  }

  limit(sender: RTCRtpSender, slot: Slot): void {
    limitBitrate(sender, this.maxBitrate[slot]);
  }

  /** Attaches a receiver's transform; `expected` can be given later with `expect`. */
  prepareReceiver(
    transceiver: RTCRtpTransceiver,
    expected: { leaf: number; slot: Slot } | null,
  ): number {
    const id = this.nextReceiver++;
    if (expected !== null) this.expect(id, expected.leaf, expected.slot);
    attach(this.worker, transceiver.receiver, { side: "receive", id });
    return id;
  }

  expect(id: number, leaf: number, slot: Slot): void {
    this.worker.postMessage({ type: "receiver", id, leaf, slot: SLOTS.indexOf(slot) });
  }

  unexpect(id: number): void {
    this.worker.postMessage({ type: "unmap", id });
  }

  /** A connection has, or no longer has, a line for a member's slot. */
  setRemoteTrack(leaf: number, slot: Slot, track: MediaStreamTrack | null): void {
    const tracks = this.tracks.get(leaf) ?? new Map<Slot, MediaStreamTrack>();
    this.tracks.set(leaf, tracks);
    if (track === null) tracks.delete(slot);
    else tracks.set(slot, track);
    this.show(leaf, slot);
  }

  private show(leaf: number, slot: Slot): void {
    const on = this.remoteSlots.get(leaf)?.[slot] ?? false;
    const track = (on ? this.tracks.get(leaf)?.get(slot) : undefined) ?? null;
    const shown = this.shown.get(leaf) ?? new Map<Slot, MediaStreamTrack>();
    this.shown.set(leaf, shown);
    if ((shown.get(slot) ?? null) === track) return;
    if (track === null) shown.delete(slot);
    else shown.set(slot, track);
    for (const listener of this.trackListeners) listener(leaf, slot, track);
  }

  private slots(): Slots {
    return {
      camera: this.local.has("camera"),
      screen: this.local.has("screen"),
      mic: this.local.has("mic"),
      screen_audio: this.local.has("screen_audio"),
    };
  }

  private carryOut(command: MediaCommand): void {
    switch (command.type) {
      case "keys":
        this.worker.postMessage({
          type: "keys",
          epoch: command.epoch,
          baseKey: fromBase64url(command.base_key),
          leaf: command.leaf,
        });
        break;
      case "sfu_open":
        this.sfu?.close();
        this.sfu = new SfuLink(this);
        break;
      case "open":
        this.closePeer(command.leaf);
        this.peers.set(command.leaf, new Peer(this, command.leaf, command.offer));
        break;
      case "close":
        this.closePeer(command.leaf);
        break;
      case "signal":
        this.peers.get(command.from)?.signal(command.signal);
        break;
      case "slots":
        this.remoteSlots.set(command.leaf, command.slots);
        for (const slot of SLOTS) this.show(command.leaf, slot);
        for (const listener of this.slotsListeners) listener(command.leaf, command.slots);
        break;
      case "left":
        this.remoteSlots.delete(command.leaf);
        for (const slot of SLOTS) this.show(command.leaf, slot);
        this.tracks.delete(command.leaf);
        this.shown.delete(command.leaf);
        break;
      case "tracks":
        this.sfu?.map(command.tracks);
        break;
      case "sfu_answer":
        this.sfu?.answer(command.sdp);
        break;
      case "sfu_renegotiate":
        this.sfu?.renegotiate(command.video, command.audio);
        break;
    }
  }

  private closePeer(leaf: number): void {
    const peer = this.peers.get(leaf);
    if (peer === undefined) return;
    this.peers.delete(leaf);
    peer.close();
  }
}

/** Candidates found within this go in one message: a signature alone is 2.4 KB. */
const GATHER_MS = 50;

/** P2P: one connection to one member, four send-and-receive lines in slot order. */
class Peer {
  private readonly connection: RTCPeerConnection;
  private transceivers: RTCRtpTransceiver[] = [];
  private receivers: number[] = [];
  private readonly early: RTCIceCandidateInit[] = [];
  private readonly found: RTCIceCandidateInit[] = [];
  private sending: ReturnType<typeof setTimeout> | undefined;
  private queue = Promise.resolve();

  constructor(
    private readonly call: Call,
    private readonly leaf: number,
    offer: boolean,
  ) {
    this.connection = new RTCPeerConnection(call.configuration());
    this.connection.onicecandidate = ({ candidate }) => {
      if (candidate === null) return this.sendCandidates();
      this.found.push(candidate.toJSON());
      this.sending ??= setTimeout(() => this.sendCandidates(), GATHER_MS);
    };
    if (offer) {
      onFailure(this.connection, () => this.enqueue(() => this.offer()));
      this.transceivers = SLOTS.map((slot) =>
        this.connection.addTransceiver(kindOf(slot), { direction: "sendrecv" }),
      );
      this.setUp();
      this.enqueue(() => this.offer());
    }
  }

  private async offer(): Promise<void> {
    const description = await this.connection.createOffer();
    await this.connection.setLocalDescription(description);
    this.call.room.signal(this.leaf, { offer: description.sdp ?? "" });
  }

  sender(slot: Slot): RTCRtpSender | undefined {
    return this.transceivers[SLOTS.indexOf(slot)]?.sender;
  }

  signal(signal: Signal): void {
    this.enqueue(async () => {
      if ("offer" in signal) {
        await this.connection.setRemoteDescription({ type: "offer", sdp: signal.offer });
        // Another offer after a failure is for the same lines.
        if (this.transceivers.length === 0) {
          this.transceivers = this.connection.getTransceivers().slice(0, SLOTS.length);
          for (const transceiver of this.transceivers) transceiver.direction = "sendrecv";
          this.setUp();
        }
        const description = await this.connection.createAnswer();
        await this.connection.setLocalDescription(description);
        // Only now does Chromium's answering side have encodings to limit.
        SLOTS.forEach((slot, index) => {
          const sender = this.transceivers[index]?.sender;
          if (sender !== undefined) this.call.limit(sender, slot);
        });
        this.call.room.signal(this.leaf, { answer: description.sdp ?? "" });
        this.offerTracks();
        await this.addEarlyCandidates();
      } else if ("answer" in signal) {
        await this.connection.setRemoteDescription({ type: "answer", sdp: signal.answer });
        this.offerTracks();
        await this.addEarlyCandidates();
      } else if (this.connection.remoteDescription === null) {
        this.early.push(...signal.ice);
      } else {
        for (const candidate of signal.ice) await this.connection.addIceCandidate(candidate);
      }
    });
  }

  close(): void {
    clearTimeout(this.sending);
    this.connection.close();
    for (const id of this.receivers) this.call.unexpect(id);
    for (const slot of SLOTS) this.call.setRemoteTrack(this.leaf, slot, null);
  }

  /** The `track` event is not used: it comes before the answering side knows its lines. */
  private offerTracks(): void {
    this.transceivers.forEach((transceiver, index) => {
      this.call.setRemoteTrack(this.leaf, SLOTS[index] as Slot, transceiver.receiver.track);
    });
  }

  private setUp(): void {
    this.receivers = this.transceivers.map((transceiver, index) => {
      const slot = SLOTS[index] as Slot;
      void transceiver.sender.replaceTrack(this.call.localTrack(slot));
      this.call.prepareSender(transceiver, slot);
      return this.call.prepareReceiver(transceiver, { leaf: this.leaf, slot });
    });
  }

  private sendCandidates(): void {
    clearTimeout(this.sending);
    this.sending = undefined;
    const ice = this.found.splice(0);
    if (ice.length > 0) this.call.room.signal(this.leaf, { ice });
  }

  private async addEarlyCandidates(): Promise<void> {
    for (const candidate of this.early.splice(0)) {
      await this.connection.addIceCandidate(candidate);
    }
  }

  private enqueue(step: () => Promise<void>): void {
    this.queue = this.queue.then(step).catch((error: unknown) => {
      console.warn("blindrtc: p2p negotiation failed", error);
    });
  }
}

/** SFU: one connection to the SFU. The member always offers. */
class SfuLink {
  private readonly connection: RTCPeerConnection;
  private readonly sending: RTCRtpTransceiver[];
  private readonly receiving: { transceiver: RTCRtpTransceiver; id: number; shown?: RemoteTrack }[] = [];
  private queue = Promise.resolve();
  private answered: ((sdp: string) => void) | undefined;

  constructor(private readonly call: Call) {
    this.connection = new RTCPeerConnection(call.sfuConfiguration());
    this.sending = SLOTS.map((slot) => {
      const transceiver = this.connection.addTransceiver(kindOf(slot), { direction: "sendonly" });
      void transceiver.sender.replaceTrack(call.localTrack(slot));
      call.prepareSender(transceiver, slot);
      return transceiver;
    });
    onFailure(this.connection, () => this.enqueue(() => this.offer()));
    this.enqueue(() => this.offer());
  }

  sender(slot: Slot): RTCRtpSender | undefined {
    return this.sending[SLOTS.indexOf(slot)]?.sender;
  }

  answer(sdp: string): void {
    this.answered?.(sdp);
    this.answered = undefined;
  }

  /** SPEC.md §3.6: add receive-only lines of each kind until there are enough, then offer again. */
  renegotiate(video: number, audio: number): void {
    this.enqueue(async () => {
      for (const [kind, wanted] of [["video", video], ["audio", audio]] as const) {
        const have = this.receiving.filter(({ transceiver }) => transceiver.receiver.track.kind === kind);
        for (let count = have.length; count < wanted; count++) {
          const transceiver = this.connection.addTransceiver(kind, { direction: "recvonly" });
          preferCodec(transceiver, kind);
          this.receiving.push({ transceiver, id: this.call.prepareReceiver(transceiver, null) });
        }
      }
      await this.offer();
    });
  }

  /** The `tracks` of the last answer, as members' leaves. */
  map(tracks: RemoteTrack[]): void {
    for (const line of this.receiving) {
      const track = tracks.find((candidate) => candidate.mid === line.transceiver.mid);
      const before = line.shown;
      if (before !== undefined && (track === undefined || track.leaf !== before.leaf || track.slot !== before.slot)) {
        this.call.unexpect(line.id);
        this.call.setRemoteTrack(before.leaf, before.slot, null);
        line.shown = undefined;
      }
      if (track !== undefined && line.shown === undefined) {
        this.call.expect(line.id, track.leaf, track.slot);
        this.call.setRemoteTrack(track.leaf, track.slot, line.transceiver.receiver.track);
        line.shown = track;
      }
    }
  }

  close(): void {
    this.answered = undefined;
    this.connection.close();
    this.map([]);
    for (const { id } of this.receiving) this.call.unexpect(id);
  }

  private async offer(): Promise<void> {
    const description = await this.connection.createOffer();
    await this.connection.setLocalDescription(description);
    const answer = new Promise<string>((resolve) => {
      this.answered = resolve;
    });
    this.call.room.sfuOffer(description.sdp ?? "");
    await this.connection.setRemoteDescription({ type: "answer", sdp: await answer });
  }

  private enqueue(step: () => Promise<void>): void {
    this.queue = this.queue.then(step).catch((error: unknown) => {
      console.warn("blindrtc: SFU negotiation failed", error);
    });
  }
}

/** SPEC.md §3.5, §3.6: a connection whose network path is gone looks for another with a new offer. */
function onFailure(connection: RTCPeerConnection, offer: () => void): void {
  connection.onconnectionstatechange = () => {
    if (connection.connectionState !== "failed") return;
    connection.restartIce();
    offer();
  };
}

function limitBitrate(sender: RTCRtpSender, maxBitrate: number): void {
  const parameters = sender.getParameters();
  for (const encoding of parameters.encodings) encoding.maxBitrate = maxBitrate;
  sender.setParameters(parameters).catch((error: unknown) => {
    console.warn("blindrtc: could not limit a bitrate", error);
  });
}

/** SPEC.md §3.3: VP8 for video and Opus for audio. */
function preferCodec(transceiver: RTCRtpTransceiver, kind: "video" | "audio"): void {
  const wanted = kind === "video" ? "video/vp8" : "audio/opus";
  const codecs = RTCRtpReceiver.getCapabilities(kind)?.codecs ?? [];
  const chosen = codecs.filter((codec) => codec.mimeType.toLowerCase() === wanted);
  if (chosen.length > 0 && "setCodecPreferences" in transceiver) {
    transceiver.setCodecPreferences(chosen);
  }
}
