// The same call over Chrome's older encoded streams, the path a browser
// without RTCRtpScriptTransform takes (SPEC.md §3.3).

import { expect, test } from "@playwright/test";
import { admit, create, frames, hasScriptTransform, seesCamera, turnOn } from "./demo.ts";

test("two people see each other over encoded streams", async ({ browser }) => {
  const hide = () => delete (globalThis as { RTCRtpScriptTransform?: unknown }).RTCRtpScriptTransform;
  const alice = await create(browser, "alice", "p2p", hide);
  expect(await hasScriptTransform(alice)).toBe(false);
  const bob = await admit(browser, alice, "bob", hide);
  await turnOn(alice, "camera");
  await turnOn(bob, "camera");
  await seesCamera(bob, 0);
  await seesCamera(alice, 1);
  await expect.poll(async () => (await frames(bob)).decrypted, { timeout: 10_000 }).toBeGreaterThan(50);
});
