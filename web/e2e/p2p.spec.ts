import { expect, test } from "@playwright/test";
import { admit, create, frames, hasScriptTransform, seesCamera, turnOn } from "./demo.ts";

test("two people see each other's camera, encrypted from end to end", async ({ browser }) => {
  const alice = await create(browser, "alice", "p2p");
  expect(await hasScriptTransform(alice)).toBe(true);
  const bob = await admit(browser, alice, "bob");
  await turnOn(alice, "camera", "mic");
  await turnOn(bob, "camera", "mic");

  await seesCamera(bob, 0);
  await seesCamera(alice, 1);
  await expect.poll(async () => (await frames(bob)).decrypted, { timeout: 10_000 }).toBeGreaterThan(50);
  await expect.poll(async () => (await frames(alice)).encrypted, { timeout: 10_000 }).toBeGreaterThan(50);
});
