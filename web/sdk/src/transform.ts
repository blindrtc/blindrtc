// Frame transforms on senders and receivers (SPEC.md §3.3). Browsers with
// RTCRtpScriptTransform run them in the worker directly; Chrome's older
// encoded streams are handed to the worker instead.

export type TransformOptions = { side: "send"; slot: number } | { side: "receive"; id: number };

export const scriptTransform = "RTCRtpScriptTransform" in globalThis;

/** Older Chrome needs this set on every connection that uses encoded streams. */
export const connectionConfig: Partial<RTCConfiguration> = scriptTransform
  ? {}
  : ({ encodedInsertableStreams: true } as Partial<RTCConfiguration>);

/** Attach before the negotiation that starts the media: browsers ignore a transform attached later. */
export function attach(
  worker: Worker,
  target: RTCRtpSender | RTCRtpReceiver,
  options: TransformOptions,
): void {
  if (scriptTransform) {
    target.transform = new RTCRtpScriptTransform(worker, options);
    return;
  }
  const encoded = target as unknown as {
    createEncodedStreams(): { readable: ReadableStream; writable: WritableStream };
  };
  const { readable, writable } = encoded.createEncodedStreams();
  worker.postMessage({ type: "streams", readable, writable, options }, [readable, writable]);
}
