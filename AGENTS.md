# AGENTS.md

blindrtc implements [SPEC.md](SPEC.md). The spec is the source of truth: a
change to behaviour changes SPEC.md in the same commit, and code that disagrees
with the spec is a bug in one of them; say which.

## Layout

- `crates/blindrtc-wire`: every message as bytes, shared by core and server.
- `crates/blindrtc-core`: MLS, SFrame, the room state machine and the media
  layer's decisions. No I/O.
- `crates/blindrtc-wasm`: the core for the browser. The SDK speaks JSON with it;
  messages and frames are bytes.
- `crates/blindrtc-server`: relay and SFU. Never depends on openmls; its tests
  may, to run the core against it.
- `web/sdk`: the TypeScript SDK. It carries out the core's outputs and holds
  no protocol rule.
- `docs/decisions.md`: why things are as they are; SPEC.md says only what they are.
- `web/demo`, `web/e2e`: a bare page over the SDK, and the browser tests of it.

BlindCall, the app over the SDK, is in
[a repository of its own](https://github.com/blindrtc/blindcall).

## Commands

- `cargo test`, `cargo clippy --all-targets`, `cargo fmt --check`
- Size table: `cargo test --test sizes -- --nocapture`
- Web, with Node and npm: in `web/`, `npm install`; in `web/sdk`,
  `npm run wasm` and `npm run server` once, then `npm test` and
  `npm run check`; in `web/demo`, `npm run dev`
- The demo uses the SDK as built: `npm run build` in `web/sdk` after changing it.
  `npm pack` there makes the package, wasm included
- Browser tests, in `web/e2e`: `npm test` (Chromium), and
  `npm run test:firefox` before committing a change to media code. Run
  `npx playwright install chromium firefox` once; on NixOS, use `nix develop`
  instead. After changing the core, `npm run wasm` first
- CI runs all of these on `main` and on pull requests, except the Firefox tests,
  which run only when it is started by hand and for a release. A tag `v*` starts
  the release, which publishes the SDK to npm and the server's image to ghcr.io

## Code

- Names carry the meaning. Avoid comments: write one only to say why, to
  point at the spec (`SPEC.md §4.7`), or to warn about a trap. Never restate
  the code.
- Protocol rules live in `blindrtc-core`, never in the SDK or the demo.
- Test names are sentences that state the behaviour, for example
  `a_member_who_reloaded_is_rejoined_by_another_member`.
- No new dependency without a reason. openmls and its providers stay pinned
  exactly (`=x.y.z`): a release can renumber the draft ciphersuite. Upgrading
  them is its own change, with the release notes read.

## Commits

- One line: `<type>: <subject>`, no body, no trailers.
- Do not push unless asked.
