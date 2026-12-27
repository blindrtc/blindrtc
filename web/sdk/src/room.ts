// The room layer over a WebSocket. Every rule is the core's: this file only
// carries its outputs out, keeps its timer and reconnects.

import init, { WasmRoom } from "../wasm/blindrtc.js";
import { fromBase64url, toBase64url } from "./bytes.ts";
import type { Input, JsonEvent, MediaCommand, Mode, Output, RoomEvent, Signal, Slots } from "./types.ts";

let loaded: Promise<unknown> | undefined;

/** Loads the core. Browsers can leave out `source`; elsewhere pass its bytes. */
export function load(source?: BufferSource): Promise<unknown> {
  loaded ??= init(source === undefined ? undefined : { module_or_path: source });
  return loaded;
}

export interface Options {
  /** The server's WebSocket URL. */
  server: string;
  /** Where to keep what a reload needs (SPEC.md §4.7). The tab's sessionStorage by default. */
  storage?: Pick<Storage, "getItem" | "setItem" | "removeItem">;
}

type Listener<T> = (value: T) => void;

const RECONNECT_FIRST_MS = 500;
const RECONNECT_MAX_MS = 10_000;

export class Room {
  /** This member's fingerprint, as SPEC.md §2.4 shows it. */
  readonly fingerprint: string;
  readonly mode: Mode;
  /** The STUN and TURN servers the server named. */
  iceServers: RTCIceServer[] = [];
  /** Whether the server is reachable. While it is not, the room keeps trying. */
  connected = false;

  private socket: WebSocket | undefined;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private retry: ReturnType<typeof setTimeout> | undefined;
  private started = false;
  private stopped = false;
  private failures = 0;
  private readonly start = performance.now();
  private readonly events = new Set<Listener<RoomEvent>>();
  private readonly media = new Set<Listener<MediaCommand>>();
  private readonly connection = new Set<Listener<boolean>>();

  private constructor(
    private readonly core: WasmRoom,
    private readonly options: Options,
  ) {
    this.fingerprint = core.fingerprint();
    this.mode = core.mode() as Mode;
    this.connect();
  }

  /**
   * Some servers let only who knows their password open a room. Without the
   * right one the room ends at once, with the reason `denied`.
   */
  static async create(options: Options & { name: string; mode: Mode; password?: string }): Promise<Room> {
    await load();
    return new Room(WasmRoom.create(options.name, options.mode, options.password ?? ""), options);
  }

  static async join(options: Options & { link: string; name: string }): Promise<Room> {
    await load();
    return new Room(WasmRoom.join(options.link, options.name), options);
  }

  /** Comes back after a reload, if this tab kept something for `link`. */
  static async restore(options: Options & { link: string }): Promise<Room | undefined> {
    await load();
    const saved = storageOf(options).getItem(keyOf(options.link));
    const core = saved === null ? undefined : WasmRoom.restore(saved);
    return core === undefined ? undefined : new Room(core, options);
  }

  /** The part of the room link after `#`. */
  get link(): string {
    return this.core.link();
  }

  /** The room's name on the server, the same for every member. Keep it out of logs. */
  get id(): string {
    return this.core.id();
  }

  onEvent(listener: Listener<RoomEvent>): () => void {
    this.events.add(listener);
    return () => this.events.delete(listener);
  }

  onMedia(listener: Listener<MediaCommand>): () => void {
    this.media.add(listener);
    return () => this.media.delete(listener);
  }

  /** Hears each change of `connected`. */
  onConnection(listener: Listener<boolean>): () => void {
    this.connection.add(listener);
    return () => this.connection.delete(listener);
  }

  admit(applicant: string): void {
    this.input({ type: "admit", applicant });
  }

  remove(leaf: number): void {
    this.input({ type: "remove", leaf });
  }

  setAdmin(leaf: number, admin: boolean): void {
    this.input({ type: "set_admin", leaf, admin });
  }

  /** Throws on more than 4000 characters. */
  chat(text: string): void {
    this.input({ type: "chat", text });
  }

  /**
   * The application's own message to the group, such as a reaction. `type` tells
   * its kinds apart. Throws if it and `data` do not fit in 64 KiB together
   * with their lengths, 9 bytes at most.
   */
  sendApp(type: string, data: Uint8Array): void {
    this.input({ type: "app", app_type: type, data: toBase64url(data) });
  }

  /** Leaves on purpose: the others remove this member at once. */
  leave(): void {
    this.input({ type: "leave" });
  }

  setSlots(slots: Slots): void {
    this.input({ type: "slots", slots });
  }

  signal(to: number, signal: Signal): void {
    this.input({ type: "signal", to, signal });
  }

  sfuOffer(sdp: string): void {
    this.input({ type: "sfu_offer", sdp });
  }

  /**
   * Drops the connection without leaving, as a closing tab does. The others
   * remove this member after a minute, unless `restore` brings it back first.
   */
  close(): void {
    this.stop();
    this.socket?.close();
  }

  private connect(): void {
    const socket = new WebSocket(this.options.server);
    socket.binaryType = "arraybuffer";
    this.socket = socket;
    socket.onopen = () => {
      this.failures = 0;
      this.setConnected(true);
      if (this.started) {
        this.input({ type: "reconnected" });
      } else {
        this.started = true;
        this.carryOut(this.core.start());
      }
    };
    socket.onmessage = (message) => {
      if (socket === this.socket && message.data instanceof ArrayBuffer) {
        this.carryOut(this.core.server(new Uint8Array(message.data), this.now()));
      }
    };
    socket.onclose = () => {
      if (socket !== this.socket) return;
      this.setConnected(false);
      if (this.stopped) return;
      const wait = Math.min(RECONNECT_FIRST_MS * 2 ** this.failures, RECONNECT_MAX_MS);
      this.failures += 1;
      this.retry = setTimeout(() => this.connect(), wait);
    };
  }

  /**
   * An open socket is left for the server to close: a close from here would
   * give up the place this room comes back to (SPEC.md §4.3).
   */
  private reconnect(): void {
    clearTimeout(this.retry);
    const old = this.socket;
    this.setConnected(false);
    this.connect();
    if (old?.readyState === WebSocket.CONNECTING) old.close();
  }

  private setConnected(connected: boolean): void {
    if (connected === this.connected) return;
    this.connected = connected;
    for (const listener of this.connection) listener(connected);
  }

  private input(input: Input): void {
    if (!this.stopped) {
      this.carryOut(this.core.handle(JSON.stringify(input), this.now()));
    }
  }

  private carryOut(json: string): void {
    const outputs = JSON.parse(json) as Output[];
    for (const output of outputs) {
      switch (output.type) {
        case "send":
          this.send(this.core.next_message());
          break;
        case "ice_servers":
          this.iceServers = output.servers;
          break;
        case "close":
          this.stop();
          this.socket?.close();
          break;
        case "reconnect":
          this.reconnect();
          break;
        case "save":
          storageOf(this.options).setItem(keyOf(this.link), output.saved);
          break;
        case "forget":
          storageOf(this.options).removeItem(keyOf(this.link));
          break;
        case "event": {
          const event = readEvent(output.event);
          if (event.type === "ended") {
            this.stop();
          }
          for (const listener of this.events) listener(event);
          break;
        }
        case "media":
          for (const listener of this.media) listener(output.command);
          break;
      }
    }
    this.schedule();
  }

  private send(message: Uint8Array | undefined): void {
    // Whatever is said meanwhile, the core says again once it is back.
    if (message !== undefined && this.connected) this.socket?.send(message as Uint8Array<ArrayBuffer>);
  }

  private schedule(): void {
    clearTimeout(this.timer);
    const deadline = this.core.next_deadline();
    if (deadline !== undefined && !this.stopped) {
      const wait = Math.max(0, deadline - this.now());
      this.timer = setTimeout(() => this.input({ type: "tick" }), wait);
    }
  }

  private stop(): void {
    this.stopped = true;
    clearTimeout(this.timer);
    clearTimeout(this.retry);
  }

  private now(): number {
    return performance.now() - this.start;
  }
}

function readEvent(event: JsonEvent): RoomEvent {
  return event.type === "app" ? { ...event, data: fromBase64url(event.data) } : event;
}

function keyOf(link: string): string {
  return `blindrtc:${link}`;
}

function storageOf(options: Options): Pick<Storage, "getItem" | "setItem" | "removeItem"> {
  const storage = options.storage ?? globalThis.sessionStorage;
  if (storage === undefined) {
    throw new Error("no storage: pass one in the options");
  }
  return storage;
}
