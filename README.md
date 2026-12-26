# blindrtc

End-to-end encrypted video, audio, screen sharing and text for small groups,
over WebRTC and one WebSocket. The server orders and forwards; it never holds a
key.

- **MLS** (RFC 9420) for the group, post-quantum for both encryption and
  signatures.
- **SFrame** (RFC 9605) for media, keyed from MLS.
- **Peer to peer** for up to four members, or through **blindrtc-server**'s
  SFU for more. A room chooses one when it is created.
- **Ephemeral rooms.** Nothing is written to disk. A room lives while someone is
  in it. The server keeps at most the last two minutes of ciphertext, in memory,
  so that whoever loses the connection for a moment can go on where they were.

## Status

Being written. [`SPEC.md`](SPEC.md) is a draft. The core, the server and the
SDK work, and are tested up to calls between real browsers: Chromium and
Firefox. Safari is not tested automatically. Nothing has been audited. Do not
rely on this for anything people's safety depends on.

## Parts

| Part | What it is |
|---|---|
| `SPEC.md` | The specification: a profile of MLS and SFrame over WebRTC, in two layers (media and room). |
| `docs/decisions.md` | Why it is this way, and what was measured. |
| `blindrtc-core` | The protocol in Rust, without I/O: MLS, SFrame, the room and the media layer's decisions. |
| `web/sdk` | The TypeScript SDK, independent of any interface, over the core compiled to WebAssembly. |
| `blindrtc-server` | One binary: a WebSocket relay that orders room messages, and an SFU and STUN on one UDP port. Run it with `cargo run -p blindrtc-server`; it lists its settings with `--help`. Building it needs a C compiler, for the certificate code of its WebRTC library. |
| `web/demo` | A bare conference page that uses only the SDK, to try it and for the browser tests. |

[BlindCall](https://github.com/blindrtc/blindcall) is an app built on the SDK.

## Running it

Needs Rust, wasm-pack, Node and a C compiler.

```
cargo run -p blindrtc-server          # ws://127.0.0.1:8080, media on udp 8081
cd web && npm install
npm run wasm -w @blindrtc/sdk         # the core for the browser
npm run build -w @blindrtc/sdk        # the SDK, which the demo uses as built
npm run dev -w blindrtc-demo          # http://127.0.0.1:5173
```

Open the page, open a room, and open its link in another tab or browser.
Firefox does not reach an SFU on `127.0.0.1`: to try a room through the server
there, start it with `BLINDRTC_MEDIA_ADDRESS` set to this machine's own network
address, such as `192.168.1.20:8081`.

The browser tests need the wasm built once: `npm test -w blindrtc-e2e` runs
them in Chromium and `npm run test:firefox -w blindrtc-e2e` runs a small set in
Firefox and between the two. On NixOS, run them inside `nix develop`; elsewhere,
run `npx playwright install chromium firefox` in `web/e2e` first.

## On a server

- The WebSocket goes behind a TLS proxy, on a name such as `call.example.org`.
- Media is UDP and goes past the proxy. Set
  `BLINDRTC_MEDIA_ADDRESS=media.example.org:8081` and open that UDP port. The
  name is looked up once, when the server starts, and members are given its IP
  address. On Cloudflare, its record must be DNS only.
- The server tells members to use it as their STUN server. It is no TURN server:
  two people who cannot connect directly need a room through the server, or a
  TURN server listed in `BLINDRTC_ICE_SERVERS`.
- `BLINDRTC_CREATE_PASSWORD` keeps strangers from opening rooms on it. Without
  it, anyone who finds the server can. Whoever has a room's link joins without
  the password. `openssl rand -base64 24` makes a good one.
- `BLINDRTC_REPLAY_MIB` is how much ciphertext it keeps for people whose
  connection was lost, 256 MiB in all by default. With 0 it keeps none, and they
  rejoin instead.
- Serve the web client from somewhere else, or at least from a container of its
  own with read-only files: whoever can change the client can read the calls.

### The server's image

```
docker run -d --name blindrtc --restart unless-stopped --read-only --cap-drop ALL \
  --network host -e BLINDRTC_LISTEN=127.0.0.1:8080 \
  -e BLINDRTC_MEDIA_ADDRESS=media.example.org:8081 \
  ghcr.io/blindrtc/blindrtc-server:0.1.0
```

The image holds the statically linked server and nothing else, and runs without
root. To build it yourself, run `docker build .`, which downloads one image, the
official Rust one, pinned by digest. On a Docker network instead of the host's,
publish 8080/tcp and 8081/udp; the server must then still see each member's own
address, or its STUN answers are wrong. In a swarm that means publishing the UDP
port with `mode: host`.

## Scope of version 1

- **Platforms:** current Chrome and Edge, Firefox and Safari, on desktop and on
  phones. Native applications are not part of this repository.
- **In a call:** camera, microphone, screen and its audio, switching between a
  phone's cameras, and text chat. An application adds its own messages, such as
  reactions or polls, with `room.sendApp`.
- **Rooms:** up to 4 members peer to peer, up to 100 through the SFU.
- **Not in version 1:** see [`SPEC.md` §1.3](SPEC.md#13-scope).

## License

Apache-2.0. See [`LICENSE`](LICENSE).
