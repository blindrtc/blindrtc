// Driving the demo page as a person would.

import { type Browser, type Page, expect } from "@playwright/test";

export interface Person {
  page: Page;
  name: string;
}

/** Runs in each page before its scripts, for tests that change the browser. */
export type Before = () => void;

export async function open(browser: Browser, name: string, link = "", before?: Before): Promise<Person> {
  const context = await browser.newContext();
  if (before !== undefined) await context.addInitScript(before);
  const page = await context.newPage();
  page.on("console", (message) => {
    if (message.type() === "error" || message.type() === "warning") {
      console.log(`[${name}] ${message.text()}`);
    }
  });
  page.on("pageerror", (error) => console.log(`[${name}] ${error.message}`));
  await page.goto(link === "" ? "" : `#${link}`);
  await page.locator("#name").fill(name);
  return { page, name };
}

export async function create(
  browser: Browser,
  name: string,
  mode: "p2p" | "sfu",
  before?: Before,
): Promise<Person> {
  const person = await open(browser, name, "", before);
  await person.page.locator("#mode").selectOption(mode);
  await person.page.locator("#enter").click();
  await expect(person.page.getByTestId("status")).toContainText("In the room");
  return person;
}

/** Which of the SDK's two transform paths this page takes. */
export function hasScriptTransform(person: Person): Promise<boolean> {
  return person.page.evaluate(() => "RTCRtpScriptTransform" in globalThis);
}

export function linkOf(person: Person): string {
  return new URL(person.page.url()).hash.slice(1);
}

/** `name` knocks on `admin`'s room and `admin` lets them in. */
export async function admit(browser: Browser, admin: Person, name: string, before?: Before): Promise<Person> {
  const person = await open(browser, name, linkOf(admin), before);
  await person.page.locator("#enter").click();
  const knock = admin.page.getByTestId("knock").filter({ hasText: name });
  await knock.getByRole("button", { name: "Admit" }).click();
  await expect(person.page.getByTestId("status")).toContainText("In the room");
  return person;
}

export async function turnOn(person: Person, ...controls: ("camera" | "mic")[]): Promise<void> {
  for (const control of controls) {
    const button = person.page.locator(`#${control}`);
    await button.click();
    await expect(button).toHaveAttribute("aria-pressed", "true");
  }
}

/** `viewer` sees `name`'s camera move: its video has a size and its time advances. */
export async function seesCamera(viewer: Person, leaf: number): Promise<void> {
  const video = viewer.page.locator(`.tile[data-leaf="${leaf}"][data-slot="camera"] video`);
  await expect(video).toHaveCount(1, { timeout: 20_000 });
  await expect
    .poll(() => video.evaluate((element: HTMLVideoElement) => element.videoWidth), { timeout: 20_000 })
    .toBeGreaterThan(0);
  const first = await video.evaluate((element: HTMLVideoElement) => element.currentTime);
  await expect
    .poll(() => video.evaluate((element: HTMLVideoElement) => element.currentTime), { timeout: 10_000 })
    .toBeGreaterThan(first);
}

export async function frames(person: Person): Promise<{ encrypted: number; decrypted: number; dropped: number }> {
  const text = (await person.page.getByTestId("stats").textContent()) ?? "";
  const [encrypted, decrypted, dropped] = [...text.matchAll(/(\d+) (encrypted|decrypted|dropped)/g)].map((m) =>
    Number(m[1]),
  );
  return { encrypted: encrypted ?? 0, decrypted: decrypted ?? 0, dropped: dropped ?? 0 };
}

const watchConnections: Before = () => {
  const page = globalThis as unknown as { connections: RTCPeerConnection[] } & typeof globalThis;
  page.connections = [];
  page.RTCPeerConnection = class extends RTCPeerConnection {
    constructor(configuration?: RTCConfiguration) {
      super(configuration);
      page.connections.push(this);
    }
  };
};

export async function limitsWhatEachSlotSends(browser: Browser, mode: "p2p" | "sfu"): Promise<void> {
  const alice = await create(browser, "alice", mode, watchConnections);
  const bob = await admit(browser, alice, "bob", watchConnections);
  for (const person of [alice, bob]) {
    await turnOn(person, "camera", "mic");
    const limits = () =>
      person.page.evaluate(() => {
        const [connection] = (globalThis as unknown as { connections: RTCPeerConnection[] }).connections;
        const senders = connection?.getSenders().slice(0, 4) ?? [];
        return senders.map((sender) => sender.getParameters().encodings[0]?.maxBitrate);
      });
    await expect.poll(limits, { timeout: 10_000 }).toEqual([1_000_000, 2_500_000, 32_000, 96_000]);
  }
}
