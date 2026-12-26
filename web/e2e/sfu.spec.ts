import { expect, test } from "@playwright/test";
import { admit, create, frames, seesCamera, turnOn } from "./demo.ts";

test("three people through the SFU each see the other two", async ({ browser }) => {
  const alice = await create(browser, "alice", "sfu");
  const bob = await admit(browser, alice, "bob");
  const carol = await admit(browser, alice, "carol");
  for (const person of [alice, bob, carol]) await turnOn(person, "camera", "mic");

  await seesCamera(alice, 1);
  await seesCamera(alice, 2);
  await seesCamera(bob, 0);
  await seesCamera(bob, 2);
  await seesCamera(carol, 0);
  await seesCamera(carol, 1);
  await expect.poll(async () => (await frames(carol)).decrypted, { timeout: 10_000 }).toBeGreaterThan(50);
});
