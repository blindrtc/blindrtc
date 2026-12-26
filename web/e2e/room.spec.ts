import { expect, test } from "@playwright/test";
import { type Person, admit, create, seesCamera, turnOn } from "./demo.ts";

interface Watched {
  sockets: WebSocket[];
  /** How many RTCPeerConnections the page opened. */
  connections: number;
  /** How often the server let it go on where it was. */
  resumed: number;
}

function watch(): void {
  const page = globalThis as unknown as Watched & typeof globalThis;
  Object.assign(page, { sockets: [], connections: 0, resumed: 0 });
  page.WebSocket = class extends WebSocket {
    constructor(url: string | URL) {
      super(url);
      page.sockets.push(this);
      this.addEventListener("message", ({ data }) => {
        // `entered`: type, peer, token, the length of `peers`, `peers`, and
        // whether `missed` follows.
        const bytes = new Uint8Array(data as ArrayBuffer);
        if (bytes[0] === 0x82 && bytes[26 + (bytes[25] ?? 0)] === 1) page.resumed += 1;
      });
    }
  };
  page.RTCPeerConnection = class extends RTCPeerConnection {
    constructor(configuration?: RTCConfiguration) {
      super(configuration);
      page.connections += 1;
    }
  };
}

interface Blocked {
  failures: number;
}

/** Until one has failed for it, connections look for the other end where it is not. */
function blockUntilFailed(): void {
  const page = globalThis as unknown as Blocked & typeof globalThis;
  page.failures = 0;
  page.RTCPeerConnection = class extends RTCPeerConnection {
    constructor(configuration?: RTCConfiguration) {
      super(configuration);
      this.addEventListener("connectionstatechange", () => {
        if (this.connectionState === "failed") page.failures += 1;
      });
    }
    override async addIceCandidate(candidate?: RTCIceCandidateInit | null): Promise<void> {
      const wrong = candidate?.candidate?.replace(/^(candidate:\S+ \d+ \S+ \d+ \S+) \d+/, "$1 59999");
      await super.addIceCandidate(page.failures > 0 || !candidate ? candidate : { ...candidate, candidate: wrong });
    }
    override async setRemoteDescription(description: RTCSessionDescriptionInit): Promise<void> {
      const sdp = description.sdp?.replace(/^(a=candidate:\S+ \d+ \S+ \d+ \S+) \d+/gm, "$1 59999");
      await super.setRemoteDescription(page.failures > 0 ? description : { ...description, sdp });
    }
  };
}

for (const mode of ["p2p", "sfu"] as const) {
  test(`someone who reloads comes back, and media with them, ${mode}`, async ({ browser }) => {
    const alice = await create(browser, "alice", mode);
    const bob = await admit(browser, alice, "bob");
    await turnOn(alice, "camera");
    await turnOn(bob, "camera");
    await seesCamera(bob, 0);
    await seesCamera(alice, 1);

    await bob.page.reload();
    await expect(bob.page.getByTestId("status")).toContainText("In the room");
    await expect(alice.page.getByTestId("knock")).toHaveCount(0);
    await seesCamera(bob, 0);
    await turnOn(bob, "camera");
    await seesCamera(alice, 1);
  });

  test(`someone whose connection drops goes on, and media with them, ${mode}`, async ({ browser }) => {
    const alice = await create(browser, "alice", mode, watch);
    const bob = await admit(browser, alice, "bob", watch);
    await turnOn(alice, "camera");
    await turnOn(bob, "camera");
    await seesCamera(bob, 0);
    await seesCamera(alice, 1);
    const opened = (person: Person) =>
      person.page.evaluate(() => (globalThis as unknown as Watched).connections);
    const before = [await opened(alice), await opened(bob)] as const;

    await bob.page.evaluate(() => {
      const { sockets } = globalThis as unknown as Watched;
      sockets.at(-1)?.onclose?.(new CloseEvent("close"));
    });

    await expect.poll(() => opened(bob)).toBeGreaterThan(before[1]);
    if (mode === "p2p") await expect.poll(() => opened(alice)).toBeGreaterThan(before[0]);
    expect(await bob.page.evaluate(() => (globalThis as unknown as Watched).resumed)).toBe(1);
    await seesCamera(bob, 0);
    await seesCamera(alice, 1);
  });

  test(`media finds another way when a connection fails, ${mode}`, async ({ browser }) => {
    test.setTimeout(120_000);
    const alice = await create(browser, "alice", mode, blockUntilFailed);
    const bob = await admit(browser, alice, "bob", blockUntilFailed);
    await turnOn(alice, "camera");
    await turnOn(bob, "camera");
    const failed = () => alice.page.evaluate(() => (globalThis as unknown as Blocked).failures);
    await expect.poll(failed, { timeout: 60_000 }).toBeGreaterThan(0);
    await seesCamera(bob, 0);
    await seesCamera(alice, 1);
  });

  test(`changing camera does not renegotiate, ${mode}`, async ({ browser }) => {
    const count = () => {
      const page = globalThis as unknown as { negotiations: number };
      page.negotiations = 0;
      const connection = RTCPeerConnection.prototype as {
        setLocalDescription(description?: RTCLocalSessionDescriptionInit): Promise<void>;
      };
      const original = connection.setLocalDescription;
      connection.setLocalDescription = function (description) {
        page.negotiations += 1;
        return original.call(this, description);
      };
    };
    const alice = await create(browser, "alice", mode, count);
    const bob = await admit(browser, alice, "bob");
    await turnOn(alice, "camera");
    await seesCamera(bob, 0);
    const negotiations = () =>
      alice.page.evaluate(() => (globalThis as unknown as { negotiations: number }).negotiations);
    const before = await negotiations();
    expect(before).toBeGreaterThan(0);

    const preview = alice.page.locator('.tile[data-leaf="me"][data-slot="camera"] video');
    const track = () =>
      preview.evaluate((video: HTMLVideoElement) => (video.srcObject as MediaStream).getTracks()[0]?.id);
    const first = await track();
    await alice.page.locator("#flip").click();
    await expect.poll(track).not.toBe(first);
    await seesCamera(bob, 0);
    expect(await negotiations()).toBe(before);
  });
}
