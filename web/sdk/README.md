# @blindrtc/sdk

End-to-end encrypted WebRTC rooms in the browser, with MLS and SFrame. It needs a
running [blindrtc-server](https://github.com/blindrtc/blindrtc). How it works is
in the [specification](https://github.com/blindrtc/blindrtc/blob/main/SPEC.md).

Nothing has been audited. Do not rely on this for anything people's safety
depends on.

```
npm install @blindrtc/sdk
```

```ts
import { Call, Room } from "@blindrtc/sdk";

const room = await Room.create({ server: "wss://example.org/", name: "Alice", mode: "sfu" });
const call = new Call(room);

room.onEvent((event) => {
  if (event.type === "knock") room.admit(event.applicant);
});
call.onTrack((leaf, slot, track) => show(leaf, slot, track));

const media = await navigator.mediaDevices.getUserMedia({ video: true });
await call.setTrack("camera", media.getVideoTracks()[0] ?? null);
```

`call.close()` ends the media but does not turn the camera off: the tracks are
yours, so call `stop()` on them. `room.leave()` leaves the room.

Others join with `Room.join({ server, name, link: room.link })`. Show the person
the applicant's name and fingerprint before you admit them.

`room.id` is the room's name on the server, the same for every member. Whoever
knows it can knock, so keep it out of logs.

A server can ask for a password to open rooms: pass it to `Room.create` as
`password`. Without the right one the room ends with the reason `denied`. Joining
never takes one.

When the connection to the server drops, the room comes back by itself.
`room.onConnection((connected) => ...)` tells you when to say so.

The package loads its WebAssembly and starts a worker from its own files, by
`new URL(..., import.meta.url)`. Vite 8 handles both without configuration.
