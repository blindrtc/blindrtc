// A small conference page over the SDK. It holds no protocol rule: everything
// it shows comes from the room and the call.

import { Call, type Member, type Mode, Room, type RoomEvent, type Slot } from "@blindrtc/sdk";

const server = new URLSearchParams(location.search).get("server") ?? "ws://127.0.0.1:8080/";

function element<T extends HTMLElement = HTMLElement>(id: string): T {
  const found = document.getElementById(id);
  if (found === null) throw new Error(`no #${id}`);
  return found as T;
}

async function main(): Promise<void> {
  const link = location.hash.slice(1);
  if (link !== "") {
    const restored = await Room.restore({ server, link }).catch(() => undefined);
    if (restored !== undefined) return enter(restored);
  }
  showLobby(link);
}

function showLobby(link: string): void {
  element("lobby").hidden = false;
  element("mode-row").hidden = link !== "";
  element("enter").textContent = link === "" ? "Create room" : "Join";
  element<HTMLFormElement>("lobby-form").onsubmit = async (event) => {
    event.preventDefault();
    const name = element<HTMLInputElement>("name").value.trim();
    const mode = element<HTMLSelectElement>("mode").value as Mode;
    try {
      const room =
        link === ""
          ? await Room.create({ server, name, mode })
          : await Room.join({ server, link, name });
      enter(room);
    } catch (error) {
      element("lobby-error").textContent = error instanceof Error ? error.message : String(error);
    }
  };
}

function enter(room: Room): void {
  history.replaceState(null, "", `${location.search}#${room.link}`);
  element("lobby").hidden = true;
  element("room").hidden = false;
  element("fingerprint").textContent = room.fingerprint;
  element("status").textContent = "Knocking: an admin of the room must let you in.";

  const call = new Call(room);
  let members: Member[] = [];
  let me = -1;

  const nameOf = (leaf: number) => members.find((member) => member.leaf === leaf)?.name ?? `#${leaf}`;
  const amAdmin = () => members.some((member) => member.leaf === me && member.admin);

  room.onEvent((event: RoomEvent) => {
    switch (event.type) {
      case "knock":
        showKnock(room, event.applicant, event.name, event.fingerprint, amAdmin);
        break;
      case "knock_gone":
        document.querySelector(`[data-applicant="${event.applicant}"]`)?.remove();
        break;
      case "epoch":
        members = event.members;
        me = event.leaf;
        element("status").textContent = `In the room · ${room.mode === "p2p" ? "peer to peer" : "through the server"}`;
        element("safety-code").textContent = event.safety_code;
        showMembers(room, members, me);
        for (const tile of element("grid").querySelectorAll<HTMLElement>(".tile[data-leaf]")) {
          const label = tile.querySelector("span");
          if (label !== null) label.textContent = `${nameOf(Number(tile.dataset.leaf))} · ${tile.dataset.slot}`;
        }
        break;
      case "chat":
        showChat(nameOf(event.leaf), event.text);
        break;
      case "server_error":
        element("status").textContent = `The server said: ${event.code}`;
        break;
      case "ended":
        element("status").textContent = `The call ended: ${event.reason.replace("_", " ")}`;
        call.close();
        break;
    }
  });

  call.onTrack((leaf, slot, track) => showTrack(leaf, slot, track, nameOf(leaf)));
  setUpControls(room, call);
  setInterval(async () => {
    const stats = await call.stats();
    element("stats").textContent = `Frames: ${stats.encrypted} encrypted, ${stats.decrypted} decrypted, ${stats.dropped} dropped`;
  }, 1000);
}

function showKnock(
  room: Room,
  applicant: string,
  name: string,
  fingerprint: string,
  amAdmin: () => boolean,
): void {
  if (!amAdmin()) return;
  const item = document.createElement("li");
  item.dataset.testid = "knock";
  item.dataset.applicant = applicant;
  const who = document.createElement("span");
  who.textContent = name;
  const print = document.createElement("code");
  print.className = "fine";
  print.textContent = fingerprint;
  const admit = document.createElement("button");
  admit.type = "button";
  admit.textContent = "Admit";
  admit.onclick = () => {
    room.admit(applicant);
    item.remove();
  };
  item.append(who, admit, print);
  element("knocks").append(item);
}

function showMembers(room: Room, members: Member[], me: number): void {
  const list = element("members");
  list.replaceChildren();
  const amAdmin = members.some((member) => member.leaf === me && member.admin);
  for (const member of members) {
    const item = document.createElement("li");
    item.dataset.testid = "member";
    item.textContent = `${member.name}${member.leaf === me ? " (you)" : ""}${member.admin ? " · admin" : ""}`;
    if (amAdmin && member.leaf !== me) {
      const remove = document.createElement("button");
      remove.type = "button";
      remove.textContent = "Remove";
      remove.onclick = () => room.remove(member.leaf);
      item.append(remove);
    }
    list.append(item);
  }
}

function showChat(from: string, text: string): void {
  const item = document.createElement("li");
  const who = document.createElement("strong");
  who.textContent = from;
  item.append(who, document.createTextNode(text));
  element("chat").append(item);
}

function showTrack(leaf: number | "me", slot: Slot, track: MediaStreamTrack | null, name: string): void {
  const grid = element("grid");
  const selector = `[data-leaf="${leaf}"][data-slot="${slot}"]`;
  grid.querySelector(selector)?.remove();
  if (track === null) return;
  const stream = new MediaStream([track]);
  if (track.kind === "audio") {
    if (leaf === "me") return;
    const audio = document.createElement("audio");
    audio.dataset.leaf = String(leaf);
    audio.dataset.slot = slot;
    audio.srcObject = stream;
    grid.append(audio);
    void play(audio);
    return;
  }
  const tile = document.createElement("div");
  tile.className = "tile";
  tile.dataset.leaf = String(leaf);
  tile.dataset.slot = slot;
  const video = document.createElement("video");
  video.autoplay = true;
  video.playsInline = true;
  video.muted = true;
  video.srcObject = stream;
  const label = document.createElement("span");
  label.textContent = `${name} · ${slot}`;
  tile.append(video, label);
  grid.append(tile);
}

/** After a reload nobody has touched the page yet, so the browser may refuse sound. */
async function play(audio: HTMLAudioElement): Promise<void> {
  try {
    await audio.play();
  } catch (error) {
    const dialog = element<HTMLDialogElement>("sound");
    if (error instanceof DOMException && error.name === "NotAllowedError" && !dialog.open) {
      dialog.showModal();
    }
  }
}

function setUpControls(room: Room, call: Call): void {
  const camera = element<HTMLButtonElement>("camera");
  const flip = element<HTMLButtonElement>("flip");
  const mic = element<HTMLButtonElement>("mic");
  const screen = element<HTMLButtonElement>("screen");
  let facing: "user" | "environment" = "user";

  const send = async (slot: Slot, track: MediaStreamTrack | null) => {
    call.localTrack(slot)?.stop();
    await call.setTrack(slot, track);
    showTrack("me", slot, track, "you");
  };
  const press = (button: HTMLButtonElement, on: boolean) => button.setAttribute("aria-pressed", String(on));
  const startCamera = async () => {
    const stream = await navigator.mediaDevices.getUserMedia({ video: { facingMode: facing } });
    await send("camera", stream.getVideoTracks()[0] ?? null);
  };

  camera.onclick = async () => {
    const on = call.localTrack("camera") === null;
    if (on) await startCamera();
    else await send("camera", null);
    press(camera, on);
    flip.hidden = !on;
  };
  flip.onclick = async () => {
    facing = facing === "user" ? "environment" : "user";
    await startCamera();
  };
  mic.onclick = async () => {
    const on = call.localTrack("mic") === null;
    const track = on
      ? ((await navigator.mediaDevices.getUserMedia({ audio: true })).getAudioTracks()[0] ?? null)
      : null;
    await send("mic", track);
    press(mic, on);
  };
  screen.onclick = async () => {
    if (call.localTrack("screen") !== null) {
      await send("screen", null);
      await send("screen_audio", null);
      press(screen, false);
      return;
    }
    const stream = await navigator.mediaDevices.getDisplayMedia({ video: true, audio: true });
    const video = stream.getVideoTracks()[0] ?? null;
    if (video !== null) {
      video.onended = () => {
        void send("screen", null);
        void send("screen_audio", null);
        press(screen, false);
      };
    }
    await send("screen", video);
    await send("screen_audio", stream.getAudioTracks()[0] ?? null);
    press(screen, true);
  };
  element("leave").onclick = () => room.leave();
  element("copy-link").onclick = () => navigator.clipboard.writeText(location.href);
  element<HTMLFormElement>("chat-form").onsubmit = (event) => {
    event.preventDefault();
    const input = element<HTMLInputElement>("chat-text");
    const text = input.value.trim();
    if (text === "") return;
    room.chat(text);
    showChat("you", text);
    input.value = "";
  };
}

element("sound").onclose = () => {
  for (const audio of document.querySelectorAll("audio")) void play(audio);
};

void main();
