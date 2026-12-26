# blindrtc

End-to-end encrypted calls and chat in the browser, for up to 100 people. The
server orders and forwards; it never holds a key.

- **Encrypted with open standards:** MLS (RFC 9420) for the group, post-quantum
  for both encryption and signatures, and SFrame (RFC 9605) for media.
- **Two kinds of room:** peer to peer for up to 4 people, or through the server
  for up to 100.
- **Camera, microphone, screen and text chat.** An app adds its own messages,
  such as reactions or polls.
- **Nothing is kept.** A room lives while someone is in it, and nothing is
  written to disk. The server holds at most the last two minutes of ciphertext in
  memory, for people whose connection drops.

To hold calls, use [BlindCall](https://github.com/blindrtc/blindcall), an app you
can host yourself. This repository is for building your own.

## Status

Version 0.1, for trying out. **Nothing has been audited: do not rely on it for
anything people's safety depends on.** Tested in Chromium and Firefox; Safari and
phones are not tested yet. The specification can still change.

## Use it in your app

```
npm install @blindrtc/sdk
```

The [SDK's README](web/sdk/README.md) shows a first call. It needs a server:

## Run a server

```
docker run -d --name blindrtc --restart unless-stopped --read-only --cap-drop ALL \
  --network host \
  -e BLINDRTC_LISTEN=127.0.0.1:8080 \
  -e BLINDRTC_MEDIA_ADDRESS=media.example.org:8081 \
  ghcr.io/blindrtc/blindrtc-server:0.1.0
```

- **WebSocket, 8080/tcp:** put it behind a proxy that adds TLS.
- **Media, 8081/udp:** open this port. It does not go through the proxy, so on
  Cloudflare the name's record must be DNS only. The name is looked up once, when
  the server starts.

| Setting | What it does |
|---|---|
| `BLINDRTC_CREATE_PASSWORD` | Asks for a password to open a room, never to join one. Without it, anyone who finds the server can open rooms. `openssl rand -base64 24` makes a good one. |
| `BLINDRTC_ICE_SERVERS` | Adds TURN servers. The server is a STUN server but no TURN server: without one, two people who cannot connect directly need a room through the server. |
| `BLINDRTC_REPLAY_MIB` | How much ciphertext it holds for people whose connection drops, 256 MiB in all by default. With 0 they rejoin instead. |

`--help` lists them all. Serve your web page from somewhere else, or at least from
a container of its own with read-only files: whoever can change the page can read
the calls.

On a Docker network instead of the host's, publish both ports. The server must
still see each person's own address, which in a swarm means publishing the UDP
port with `mode: host`.

## What is here

| Path | What it is |
|---|---|
| [`SPEC.md`](SPEC.md) | The protocol, its [scope](SPEC.md#13-scope) and its limits. |
| [`docs/decisions.md`](docs/decisions.md) | Why it is this way, and what was measured. |
| `crates/blindrtc-core` | The protocol in Rust, without I/O. |
| `crates/blindrtc-server` | One program: the WebSocket relay, the SFU and STUN. |
| `web/sdk` | The TypeScript SDK, over the core compiled to WebAssembly. |
| `web/demo` | A bare page over the SDK, to try it and for the browser tests. |

## Work on it

Needs Rust, a C compiler, wasm-pack and Node.

```
cargo run -p blindrtc-server          # ws://127.0.0.1:8080, media on udp 8081
cd web && npm install
npm run wasm -w @blindrtc/sdk         # the core for the browser
npm run build -w @blindrtc/sdk        # the SDK, which the demo uses as built
npm run dev -w blindrtc-demo          # http://127.0.0.1:5173
```

Open a room, then open its link in another tab. In Firefox, a room through the
server needs `BLINDRTC_MEDIA_ADDRESS` set to this machine's network address, such
as `192.168.1.20:8081`, because Firefox does not reach `127.0.0.1`.

[`AGENTS.md`](AGENTS.md) has the tests and the rules for changes.

## License

[Apache-2.0](LICENSE)
