// The frame transforms. This worker holds the keys of the current and the
// previous epoch and nothing else of the group.

import init, { WasmFrames } from "../wasm/blindrtc.js";
import type { TransformOptions } from "./transform.ts";

type Message =
  | { type: "keys"; epoch: number; baseKey: Uint8Array; leaf: number }
  | { type: "receiver"; id: number; leaf: number; slot: number }
  | { type: "unmap"; id: number }
  | { type: "streams"; readable: ReadableStream; writable: WritableStream; options: TransformOptions }
  | { type: "stats"; port: MessagePort };

const frames = init().then(() => new WasmFrames());
/** What each receiver expects: a frame from another leaf or slot is dropped. */
const receivers = new Map<number, { leaf: number; slot: number }>();
const stats = { encrypted: 0, decrypted: 0, dropped: 0 };

self.onmessage = async (event: MessageEvent<Message>) => {
  const message = event.data;
  switch (message.type) {
    case "keys":
      (await frames).set_epoch(message.epoch, message.baseKey, message.leaf);
      break;
    case "receiver":
      receivers.set(message.id, { leaf: message.leaf, slot: message.slot });
      break;
    case "unmap":
      receivers.delete(message.id);
      break;
    case "streams":
      run(message.readable, message.writable, message.options);
      break;
    case "stats":
      message.port.postMessage({ ...stats });
      break;
  }
};

(self as unknown as { onrtctransform: (event: { transformer: Transformer }) => void }).onrtctransform =
  (event) => run(event.transformer.readable, event.transformer.writable, event.transformer.options);

interface Transformer {
  readable: ReadableStream;
  writable: WritableStream;
  options: TransformOptions;
}

type EncodedFrame = { data: ArrayBuffer };

async function run(readable: ReadableStream, writable: WritableStream, options: TransformOptions) {
  const ready = await frames;
  const transform = new TransformStream<EncodedFrame, EncodedFrame>({
    transform(frame, controller) {
      const data = new Uint8Array(frame.data);
      const sending = options.side === "send";
      const out = sending ? ready.encrypt(options.slot, data) : decrypt(ready, options.id, data);
      if (out === undefined) {
        stats.dropped += 1;
        return;
      }
      stats[sending ? "encrypted" : "decrypted"] += 1;
      frame.data = out.buffer as ArrayBuffer;
      controller.enqueue(frame);
    },
  });
  await readable.pipeThrough(transform).pipeTo(writable);
}

function decrypt(ready: WasmFrames, id: number, data: Uint8Array): Uint8Array | undefined {
  const expected = receivers.get(id);
  return expected === undefined ? undefined : ready.decrypt(expected.leaf, expected.slot, data);
}
