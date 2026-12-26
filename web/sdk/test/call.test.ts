// What of the WebRTC half runs without a browser. Calls themselves are tested
// in browsers.

import { readFile } from "node:fs/promises";
import { beforeAll, expect, test } from "vitest";
import { fromBase64url, toBase64url } from "../src/bytes.ts";
import { kindOf, SLOTS } from "../src/call.ts";
import { load } from "../src/index.ts";
import { WasmFrames } from "../wasm/blindrtc.js";

beforeAll(async () => {
  await load(await readFile(new URL("../wasm/blindrtc_bg.wasm", import.meta.url)));
});

test("slots are numbered as their SFrame context ids, video first", () => {
  expect(SLOTS).toEqual(["camera", "screen", "mic", "screen_audio"]);
  expect(SLOTS.map(kindOf)).toEqual(["video", "video", "audio", "audio"]);
});

test("base64url reads what the core writes, without padding", () => {
  expect([...fromBase64url("AAEABQ")]).toEqual([0, 1, 0, 5]);
  expect([...fromBase64url("-_8")]).toEqual([251, 255]);
  expect(fromBase64url("B".repeat(43)).length).toBe(32);
  expect(toBase64url(new Uint8Array([251, 255]))).toBe("-_8");
});

test("a frame encrypted for the mic opens only as the mic of the same leaf", () => {
  const key = new Uint8Array(32).fill(7);
  const alice = new WasmFrames();
  const bob = new WasmFrames();
  expect(alice.set_epoch(3, key, 0)).toBe(true);
  bob.set_epoch(3, key, 1);
  const mic = SLOTS.indexOf("mic");
  const frame = new Uint8Array([1, 2, 3, 4, 5]);
  const encrypted = alice.encrypt(mic, frame);
  if (encrypted === undefined) throw new Error("nothing encrypted");
  expect(bob.decrypt(0, mic, encrypted)).toEqual(frame);
  expect(bob.decrypt(0, SLOTS.indexOf("camera"), encrypted)).toBeUndefined();
  expect(bob.decrypt(2, mic, encrypted)).toBeUndefined();
});
