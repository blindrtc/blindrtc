// The small Firefox set: what Firefox does differently from Chromium is the
// browser's own behaviour, which only Firefox shows. Run with
// `npm run test:firefox`, and before committing a change to media code.

import { chromium, expect, test } from "@playwright/test";
import { fakeMedia } from "./playwright.config.ts";
import { admit, create, limitsWhatEachSlotSends, seesCamera, turnOn } from "./demo.ts";

test("two people in Firefox see each other peer to peer", async ({ browser }) => {
  const alice = await create(browser, "alice", "p2p");
  const bob = await admit(browser, alice, "bob");
  await turnOn(alice, "camera");
  await turnOn(bob, "camera");
  await seesCamera(bob, 0);
  await seesCamera(alice, 1);
});

test("three people in Firefox see each other through the SFU", async ({ browser }) => {
  const alice = await create(browser, "alice", "sfu");
  const bob = await admit(browser, alice, "bob");
  const carol = await admit(browser, alice, "carol");
  for (const person of [alice, bob, carol]) await turnOn(person, "camera");
  await seesCamera(carol, 0);
  await seesCamera(carol, 1);
  await seesCamera(alice, 2);
});

test("Chromium and Firefox see each other", async ({ browser: firefox }) => {
  const chrome = await chromium.launch(fakeMedia.chromium);
  try {
    const alice = await create(chrome, "alice", "p2p");
    const bob = await admit(firefox, alice, "bob");
    await turnOn(alice, "camera");
    await turnOn(bob, "camera");
    await seesCamera(bob, 0);
    await seesCamera(alice, 1);
  } finally {
    await chrome.close();
  }
});

test("nobody in Firefox sends more than each slot's limit", ({ browser }) => limitsWhatEachSlotSends(browser, "p2p"));
