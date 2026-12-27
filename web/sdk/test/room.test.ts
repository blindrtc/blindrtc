// The SDK's rooms against the real server, over real WebSockets. Needs
// `npm run server` and `npm run wasm` first.

import { type ChildProcess, spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import { setTimeout as sleep } from "node:timers/promises";
import { afterAll, beforeAll, expect, test } from "vitest";
import { load, Room, type RoomEvent } from "../src/index.ts";

const root = new URL("../../../", import.meta.url).pathname;
const servers: ChildProcess[] = [];
let url: string;

beforeAll(async () => {
  await load(await readFile(new URL("../wasm/blindrtc_bg.wasm", import.meta.url)));
  url = await startServer({});
});

afterAll(() => {
  for (const server of servers) server.kill();
});

/** Starts a server with these settings, and gives its URL. */
function startServer(settings: Record<string, string>): Promise<string> {
  const server = spawn(`${root}target/debug/blindrtc-server`, {
    env: { BLINDRTC_LISTEN: "127.0.0.1:0", BLINDRTC_MEDIA_ADDRESS: "127.0.0.1:0", ...settings },
    stdio: ["ignore", "ignore", "pipe"],
  });
  servers.push(server);
  return new Promise<string>((resolve, reject) => {
    let text = "";
    server.stderr?.on("data", (chunk: Buffer) => {
      text += chunk.toString();
      const found = text.match(/ws:\/\/[^,\s]+/);
      if (found) resolve(`${found[0]}/`);
    });
    server.on("exit", () => reject(new Error(`the server did not start: ${text}`)));
  });
}

class MemoryStorage {
  private readonly items = new Map<string, string>();
  getItem(key: string) {
    return this.items.get(key) ?? null;
  }
  setItem(key: string, value: string) {
    this.items.set(key, value);
  }
  removeItem(key: string) {
    this.items.delete(key);
  }
  get size() {
    return this.items.size;
  }
}

/** A room and every event it gave. */
function watch(room: Room): RoomEvent[] {
  const events: RoomEvent[] = [];
  room.onEvent((event) => events.push(event));
  return events;
}

async function until(done: () => boolean, what: string): Promise<void> {
  const end = Date.now() + 10_000;
  while (!done()) {
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await sleep(10);
  }
}

function safetyCode(events: RoomEvent[]): string | undefined {
  return events.filter((event) => event.type === "epoch").at(-1)?.safety_code;
}

function members(events: RoomEvent[]): string[] {
  const epoch = events.findLast((event) => event.type === "epoch");
  return epoch?.type === "epoch" ? epoch.members.map((member) => member.name) : [];
}

function heard(events: RoomEvent[], text: string): boolean {
  return events.some((event) => event.type === "chat" && event.text === text);
}

async function aliceAdmitsBob() {
  const aliceStorage = new MemoryStorage();
  const bobStorage = new MemoryStorage();
  const alice = await Room.create({ server: url, name: "alice", mode: "p2p", storage: aliceStorage });
  const aliceEvents = watch(alice);
  await until(() => members(aliceEvents).length === 1, "alice's room");

  const bob = await Room.join({ server: url, link: alice.link, name: "bob", storage: bobStorage });
  const bobEvents = watch(bob);
  await until(() => aliceEvents.some((event) => event.type === "knock"), "bob's knock");
  const knock = aliceEvents.find((event) => event.type === "knock");
  if (knock?.type !== "knock") throw new Error("no knock");
  expect(knock.name).toBe("bob");
  expect(knock.fingerprint).toBe(bob.fingerprint);
  alice.admit(knock.applicant);
  await until(() => members(bobEvents).length === 2, "bob inside");
  return { alice, aliceEvents, bob, bobEvents, bobStorage };
}

test("alice admits bob and they chat", async () => {
  const { alice, aliceEvents, bob, bobEvents } = await aliceAdmitsBob();
  alice.chat("hello bob");
  bob.chat("hello alice");
  await until(() => heard(bobEvents, "hello bob") && heard(aliceEvents, "hello alice"), "the chat");
  const data = new Uint8Array([0, 255]);
  alice.sendApp("emoji", data);
  expect(() => alice.sendApp("emoji", new Uint8Array(1 << 16))).toThrow("too large");
  await until(() => bobEvents.some((event) => event.type === "app"), "the app's message");
  expect(bobEvents.at(-1)).toEqual({ type: "app", leaf: 0, app_type: "emoji", data });
  alice.close();
  bob.close();
});

test("bob reloads and comes back from what his tab kept", async () => {
  const { alice, aliceEvents, bob, bobStorage } = await aliceAdmitsBob();
  expect(bobStorage.size).toBe(1);
  bob.close();

  const back = await Room.restore({ server: url, link: alice.link, storage: bobStorage });
  if (back === undefined) throw new Error("nothing was kept");
  const backEvents = watch(back);
  await until(() => members(backEvents).length === 2, "bob back");
  back.chat("back");
  await until(() => heard(aliceEvents, "back"), "the chat after the reload");
  alice.close();
  back.close();
});

test("bob's connection drops and the SDK brings him back", async () => {
  const { alice, aliceEvents, bob, bobEvents } = await aliceAdmitsBob();
  const epochs = () => bobEvents.filter((event) => event.type === "epoch").length;
  const before = epochs();
  (bob as unknown as { socket: WebSocket }).socket.close();
  await until(() => epochs() > before && members(bobEvents).length === 2, "bob reconnected");
  // Bob is in once his own commit is ordered; Alice may read it later.
  await until(() => safetyCode(aliceEvents) === safetyCode(bobEvents), "one epoch");
  alice.chat("welcome back");
  await until(() => heard(bobEvents, "welcome back"), "the chat after the drop");
  alice.close();
  bob.close();
});

test("a room tells when it loses the server and when it has it back", async () => {
  const alice = await Room.create({ server: url, name: "alice", mode: "p2p", storage: new MemoryStorage() });
  const told: boolean[] = [];
  alice.onConnection((connected) => told.push(connected));
  expect(alice.connected).toBe(false);
  await until(() => alice.connected, "the connection");
  (alice as unknown as { socket: WebSocket }).socket.close();
  await until(() => told.length === 3, "the connection back");
  expect(told).toEqual([true, false, true]);
  alice.close();
  await until(() => !alice.connected, "the end of it");
});

test("bob's connection hangs, and what he says before another one opens is not lost", async () => {
  const { alice, aliceEvents, bob, bobEvents } = await aliceAdmitsBob();
  const inside = bob as unknown as { socket: WebSocket; now: () => number; connect: () => void };
  const hung = inside.socket;
  hung.onmessage = null;
  hung.send = () => {};
  const connect = inside.connect.bind(bob);
  const said = new Promise<void>((resolve, reject) => {
    inside.connect = () => {
      connect();
      try {
        expect(inside.socket.readyState).toBe(WebSocket.CONNECTING);
        bob.chat("while it opens");
        resolve();
      } catch (error) {
        reject(error);
      }
    };
  });
  const now = inside.now.bind(bob);
  inside.now = () => now() + 30_000;
  bob.chat("into the void");
  await said;
  await until(() => heard(aliceEvents, "into the void") && heard(aliceEvents, "while it opens"), "both");
  alice.chat("welcome back");
  await until(() => heard(bobEvents, "welcome back"), "the chat after the drop");
  alice.close();
  bob.close();
});

test("leaving forgets what the tab kept", async () => {
  const { alice, aliceEvents, bob, bobEvents, bobStorage } = await aliceAdmitsBob();
  bob.leave();
  await until(() => bobEvents.some((event) => event.type === "ended"), "bob ended");
  expect(bobStorage.size).toBe(0);
  await until(() => members(aliceEvents).length === 1, "alice alone");
  alice.close();
});

test("a link too short is not valid, and one of another version is not supported", async () => {
  await expect(Room.join({ server: url, link: "AQ", name: "eve" })).rejects.toThrow("not valid");
  await expect(Room.join({ server: url, link: "Ag", name: "eve" })).rejects.toThrow("version 2");
});

test("a server with a password lets only who knows it open a room, and anyone join", async () => {
  const password = "long enough to be one";
  const closed = await startServer({ BLINDRTC_CREATE_PASSWORD: password });
  const open = (password?: string) =>
    Room.create({ server: closed, name: "alice", mode: "p2p", storage: new MemoryStorage(), password });

  for (const wrong of [undefined, "a wrong password"]) {
    const events = watch(await open(wrong));
    await until(() => events.some((event) => event.type === "ended"), "the refusal");
    expect(events.at(-1)).toEqual({ type: "ended", reason: "denied" });
  }

  const alice = await open(password);
  const events = watch(alice);
  await until(() => members(events).length === 1, "alice's room");
  const bob = await Room.join({ server: closed, link: alice.link, name: "bob", storage: new MemoryStorage() });
  await until(() => events.some((event) => event.type === "knock"), "bob's knock");
  alice.close();
  bob.close();
});

test("a room has one id, by which the server knows whether it is open", async () => {
  const { alice, bob } = await aliceAdmitsBob();
  expect(alice.id).toMatch(/^[0-9a-f]{32}$/);
  expect(bob.id).toBe(alice.id);
  const isOpen = async (id: string) =>
    (await fetch(url.replace("ws", "http") + "room", { headers: { "Room-Id": id } })).status === 204;
  expect(await isOpen(alice.id)).toBe(true);
  expect(await isOpen("0".repeat(32))).toBe(false);
});
