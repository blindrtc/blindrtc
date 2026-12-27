# blindrtc specification

Version 1 · Draft.

1. [Introduction](#1-introduction)
2. [Security](#2-security)
3. [Media layer](#3-media-layer)
4. [Room layer](#4-room-layer)

[Appendix A. Constants](#appendix-a-constants) ·
[Appendix B. Examples](#appendix-b-examples) ·
[References](#references)

## 1. Introduction

blindrtc is end-to-end encrypted video, audio, screen sharing and text for
small groups, over WebRTC. This document defines no new cryptography. It is a
profile of MLS [RFC9420] and SFrame [RFC9605] over WebRTC, and adds only the
glue those standards leave to applications. Where it and a standard disagree,
the standard wins and this document has a bug.

The key words MUST, MUST NOT, SHOULD and MAY are used as in [RFC2119].

### 1.1 Two layers

- **Media layer (§3).** Given an MLS group, it makes an encrypted call among its
  members: keys, slots, peer-to-peer or SFU. It does not create the group or
  decide who is in it. An application that already has MLS groups, such as a
  chat application, uses this layer alone to add calls to them.
- **Room layer (§4).** Ephemeral rooms built on the media layer: the link,
  knocking, admins, `blindrtc-server` and reconnecting.

### 1.2 Principles

1. **The server is a pipe.** It orders and forwards. It never holds a key,
   never reads content and never decides who is in a room.
2. **Only what cryptography enforces is a rule.** Admitting, removing,
   refreshing keys and changing admins are MLS commits that every member
   checks. Anything a modified client could ignore, such as muting someone, is
   not part of the protocol.
3. **Rooms are ephemeral.** Nothing is written to disk. A room exists while
   someone is connected to it or about to come back, and a member who arrives
   later cannot read what was said before.
4. **One room, one version, one mode.** A room's protocol version and its
   media mode are fixed when it is created. Clients never negotiate either.
5. **Unknown is ignored.** A reader ignores a message whose type it does not
   know and bytes that follow a message it does know, so features can be added
   without a new version.

### 1.3 Scope

Version 1 covers camera, microphone, screen and screen audio, and text chat, in
rooms of up to 4 members peer to peer or up to 100 through an SFU, on current
browsers on desktop and on phones.

It does not cover codecs other than VP8 and Opus, simulcast or bandwidth
adaptation, file attachments, recording or message history, moderation beyond
removal, long-term identities, accounts or certificates, or rooms of more than
100 members. A later version may.

### 1.4 Versions

This document defines version 1.

- The version covers all of this document, its algorithms included; there is
  no per-room choice of ciphersuite. It changes only for breaking changes.
- It is the first byte of the room link (§4.1), the field `v` of `hello` (§4.3)
  and the field `v` of the room extension (§4.2).
- Whoever meets a version it does not support stops. A server answers such a
  `hello` with the error `unsupported`.

### 1.5 Encoding

Every message is bytes, written in the presentation language of MLS ([RFC9420]
§2.1). The tables of this document list each message's fields in the order they
are written, with these types:

| Type | Bytes |
|---|---|
| `u8`, `u16`, `u32`, `u64` | An unsigned integer of 1, 2, 4 or 8 bytes, most significant first. |
| `[n]` | Exactly `n` bytes, with no length before them. |
| `<V>` | A length in bytes, then the content. The length is a variable-size integer ([RFC9420] §2.1.2) in as few bytes as it needs: 1 up to 63, 2 up to 16383, 4 beyond. |
| `text` | A `<V>` that holds UTF-8. |
| `T<V>` | A list: a `<V>` that holds values of type `T` one after another. |
| `?T` | Optional: `00` if absent, `01` and then `T` if present. |

A message starts with its type in one byte, given in hex in the tables. A
message that ends early, or holds a length written in more bytes than it needs,
invalid UTF-8 or a value this document does not define, is ignored as a whole.

Three values appear in several messages:

| Value | Type | Meaning |
|---|---|---|
| `mode` | `u8` | `1` peer to peer, `2` through an SFU. |
| `slot` | `u8` | `0` camera, `1` screen, `2` mic, `3` screen audio (§3.3). |
| `slots` | `u8` | A set of slots: bit `n`, counted from the least significant, is slot `n`. The other bits are 0. |

## 2. Security

### 2.1 Adversaries

- **The server operator**, honest or not. It sees every byte it forwards and
  can drop, delay, reorder, replay or inject messages.
- **Anyone holding the room link.** They can connect and knock.
- **Anyone on the network** between clients and the server.

### 2.2 What is protected

Against all three:

- the content of media, chat and every other group message, now and when
  recorded for later: MLS keys are agreed with a post-quantum KEM (§4.2);
- the names of members, and from a server without the link, the names of
  applicants;
- admission: nobody becomes a member without an admin's commit, and an
  applicant can check that it entered the room its link points to (§2.4).

### 2.3 What is not

- **Metadata the server sees:** IP addresses, room ids, how many connections a
  room has and when they come and go, the size and timing of messages, and which
  connection a message for one member alone is for. From each MLS message's
  clear header it sees the group id, the epoch and whether it is a commit, a
  proposal or an application message. In SFU rooms it also sees which
  connection sends media and when.
- **Availability.** The server can refuse service or cut a room off, and a
  server that orders messages differently for different members splits the
  room (§4.3). Anyone with the link can flood admins with knocks.
- **Late or missing frames.** The server can delay or drop frames, but not
  repeat, change or relabel them (§3.3).
- **The link** is a bearer secret: whoever has it can knock and read the names
  of those who knock.
- **Recent ciphertext on the server.** The server may hold a room's last
  messages in memory for up to 2 minutes (§4.3), so whoever takes it over also
  gets those. They are as unreadable as the ones it could have recorded.
- **Someone who was an admin.** A grant (§4.6) cannot be called back. Whoever
  made the link or was once an admin can answer a knock with a group of its own,
  even after the room took that away, and a member who comes back can be answered
  so by anyone who was a member when it left. Only the safety code shows it.
- **Messages sent while a member is away** for longer than the server holds
  them, or while it reloads, never reach it (§4.7).
- **The latest epochs.** Keys change with every commit, and at least every 10
  minutes while a member is connected (§4.6). Whoever takes a member's keys from
  its device can read what was recorded of the current epoch and the one before
  it.
- **The saved signature key.** Whoever reads a member's tab storage can rejoin
  as that member while its leaf is in the group, as with any compromised
  device. It reveals nothing said before.
- **Names** are self-asserted. Admission relies on a person checking the
  fingerprint (§4.5).
- **Media between members.** Every member can derive every sender's SFrame
  keys, so a member can send frames that look like another member's. Group
  messages do not have this problem: MLS authenticates their sender.
- **A member's device**, if compromised, and a member who records the call.
- **The served client.** A browser runs whatever code it is served, and whoever
  serves the web client can serve one that leaks keys.
- **Young algorithms.** ML-KEM and ML-DSA are new, and so are their
  implementations. Key exchange is hybrid, so X25519 still protects it if ML-KEM
  fails. Signatures are ML-DSA alone.
- **A draft ciphersuite.** [MLS-PQ] may still change before it is published.

What an attacker gains depends on what it takes over:

| Taken over | Gained |
|---|---|
| `blindrtc-server` | The metadata above, and the power to deny service. No content. |
| Whatever serves the web client | Everything: it can serve a client that leaks keys. |
| A member's device | What that member can read. |

The first two are separate parts and SHOULD be kept apart: a web client served
from another host, or at least from another container with read-only files, is
not lost with the server.

### 2.4 Authentication

MLS proves which key sent a message, and that every member sees the same
members and the same keys. It does not prove who holds a key: [RFC9750] §4
treats that as an abstract authentication service left to applications. Version 1
uses Basic credentials, so a display name is only a claim.

There is no invisible man in the middle in MLS: whoever reads a room's content
is a member and appears in its member list. What is left to check is who gets
in, and three checks cover it:

| Check | Who checks whom | Defined in |
|---|---|---|
| The pin and the grants | The applicant checks who let it in. | §4.1, §4.5, §4.6 |
| The fingerprint | An admin checks an applicant before admitting it. | §4.5 |
| The safety code | Members check each other during the call. | below |

Each attacker is kept out by a different part:

| Attacker | Kept out by |
|---|---|
| Someone on the network | TLS |
| A server without the link | the secret in the link: it cannot read knocks or seal a Welcome |
| Another holder of the link, answering knocks with a group of its own | the pin and the grants: it cannot sign as an admin, even in a group where it lists the real one |
| Whoever hands the applicant a modified link | nothing in the link: only the safety code |

**Fingerprint.** SHA-256 of a signature public key. It is shown to people as its
first 16 bytes in eight groups of four hex digits, never shorter.

**Safety code.** The first 30 bytes of the current epoch's
`epoch_authenticator` ([RFC9420] §8.7), five bytes at a time: each five as a
big-endian integer, modulo 100000, written as five digits with leading zeros.
The six groups are separated by spaces, such as
`48219 93011 75620 11846 30957 72204`. All members of one group see the same
code, and it changes with each epoch. People in a call can read it to each
other: if a server or an attacker bridges two separate groups, the codes
differ, and with the member list beside it, an extra or impersonated member is
visible too. They compare it by voice or outside the room, never in the room's
chat, which whoever bridges two groups could change.

The safety code needs nothing but MLS, so any host of the media layer can show
it. Room layer clients MUST show it and the member list with names, and SHOULD
show a member's fingerprint on request. Other hosts SHOULD do the same.

## 3. Media layer

### 3.1 What the host provides

The media layer runs inside a host: the room layer (§4), or any application
with MLS groups. The host provides:

- for the current epoch: its number, the MLS exporter and the local leaf index;
- the current members' leaf indices, updated at every epoch, and the leaves the
  epoch's commit removed, which a new member may take again in the same commit;
- a way to send media messages (§3.4) to the group, or to one connection of it,
  and receive them with the sender's leaf index, inside its MLS application
  messages. The host MUST NOT pass the media layer anything that did not come
  from a member;
- word when this member's connection, or another's, goes on after it was lost;
- in SFU mode, a channel to an SFU that carries the messages of §3.6.

It gives back the members' decrypted media, by leaf and slot.

The host chooses the mode, p2p or SFU, and all members of a group MUST use the
same one.

### 3.2 Keys

- **SFrame:** [RFC9605], ciphersuite `AES_256_GCM_SHA512_128`.
- **Derivation:** as [RFC9605] §5.2: one base key per epoch from the MLS
  exporter, and each sender's keys from that base key and the key id. The key id
  carries the context id naming the slot (§3.3), the sender's leaf index in
  `S` = 8 bits, and the low 8 bits of the epoch: `E` = 8. So
  `KID = (slot << 16) + (leaf << 8) + (epoch % 256)`, and a member whose leaf
  index is 256 or more cannot send; a room never grows that large (§4.3).
- **Epochs:** each epoch gives new keys. A receiver keeps the keys of the current
  and the previous epoch, and drops frames whose key id it does not know.

### 3.3 Slots and frames

Every member sends exactly four streams, in this order:

| Slot | Kind | SFrame context id |
|---|---|---|
| `camera` | video | 0 |
| `screen` | video | 1 |
| `mic` | audio | 2 |
| `screen_audio` | audio | 3 |

- A slot without media sends nothing. Turning a slot on or off, or switching
  between a phone's front and back cameras, replaces the slot's track and never
  renegotiates. The `here` message tells the others.
- **Codecs:** VP8 for video and Opus for audio.
- **Clear bytes:** a VP8 frame keeps its header unencrypted, 10 bytes on key
  frames and 1 on delta frames, so the browser can packetize it; bit 0 of the
  first byte, clear on key frames, tells which. Audio keeps none. [RFC9605] §4.1
  leaves this to the integration; the numbers are this profile's. A frame on the
  wire is its clear bytes followed by the SFrame ciphertext, and the clear bytes
  are SFrame's metadata, so they are still authenticated.
- **Replays:** a receiver takes each frame once. For each key it remembers which
  counters came, and drops a frame whose counter came before or is 1024 or more
  behind the highest. It remembers a counter only once its frame decrypts, as
  anyone can write a header ([RFC9605] §9.3).
- **Transforms:** the SFrame transform is attached to each sender and receiver
  before the negotiation that starts it. Browsers ignore a transform attached
  later.

### 3.4 Messages

These are group messages, as are those of §4.4, and share their numbering. A
message never names its own author: it is the leaf it came from.

| Type | Message | Fields | Meaning |
|---|---|---|---|
| `01` | `here` | `peer` `[8]`, `slots` `u8`, `missing` `u32<V>` | The sender's connection, which of its slots carry media, and the leaves whose `here` it has not received. |
| `02` | `offer` | `to` `u32`, `sdp` `text` | P2P negotiation with leaf `to`. |
| `03` | `answer` | `to` `u32`, `sdp` `text` | P2P negotiation with leaf `to`. |
| `04` | `ice` | `to` `u32`, `candidates` `candidate<V>` | P2P ICE candidates for leaf `to`. |

`peer` is the id of the sender's connection to the SFU, or in the room layer to
the server (§4.3).

A `candidate` has the fields of WebRTC's `RTCIceCandidateInit`: `candidate`
`text`, `sdpMid` `?text`, `sdpMLineIndex` `?u16`, `usernameFragment` `?text`. A
client SHOULD send the candidates it gathers in a short time as one message,
since each message carries a signature of 2.4 KB.

**When to send `here`:**

- to the group, when a member enters it and whenever its slots change;
- to one connection alone, in answer to a member's first `here` since it was
  added, or to a `here` whose `missing` lists the receiver's leaf. The connection
  is the one that `here` named.

A `here` can be lost: a member that is two commits ahead cannot read it. A
member that has not received one from another member for 5 s after that member,
or it, was added sends a `here` that lists it in `missing`. It asks again ever
less often, and stops when the host takes the other for gone.

### 3.5 P2P mode

- One `RTCPeerConnection` per pair of members, with four send-and-receive
  transceivers in slot order.
- The member with the lower leaf index offers.
- A pair connects once both are members, and closes when either leaves the
  group. A commit that removes a leaf closes its pair even if someone takes the
  leaf again in that commit, as a rejoin does (§4.7); the pair then connects
  anew.
- `offer`, `answer` and `ice` are taken only from the other end of a pair and
  only when `to` names the receiver.
- When a pair's connection fails (`connectionState` is `failed`), the member that
  offers restarts ICE with a new `offer` on the same lines, and the other
  answers it. The keys, transceivers and transforms stay.
- When a member goes on after its connection to the server was lost (§4.7), both
  ends of each of its pairs close the pair and connect anew. The member ignores
  the `offer`, `answer` and `ice` among the messages it missed: they were for
  the old pair.
- At most four members.

### 3.6 SFU mode

| Type | From | Message | Fields |
|---|---|---|---|
| `05` | member | `sfu_offer` | `sdp` `text` |
| `86` | SFU | `sfu_answer` | `sdp` `text`, `tracks` `track<V>` |
| `87` | SFU | `sfu_renegotiate` | `video` `u16`, `audio` `u16` |

A `track` is `mid` `text`, `peer` `[8]`, `slot` `u8`. The types belong to the
server protocol (§4.3).

- One `RTCPeerConnection` per member, to the SFU.
- The member always offers, starting with four send transceivers in slot order.
  Since only members offer, offers never collide.
- The SFU learns that a stream is on when its first packet arrives; it cannot
  read `here`. It then gives the stream a receiving line of its kind at every
  other member of the room.
- An answer cannot add lines to an offer, and only an answer can tell a member
  what a line carries. So whenever a member needs more lines, or a line of its
  gets a new stream, the SFU sends `sfu_renegotiate` with `video` and `audio`,
  the number of receiving lines of each kind the member needs. The member adds
  receive-only transceivers of each kind until it has that many and offers
  again; the SFU makes its changes in that answer. Lines are never removed: the
  SFU gives a line whose stream is gone to the next stream of its kind.
- When a line gets a new stream, the SFU asks the stream's sender for a key
  frame, so the receiver does not wait for the next one.
- The SFU is ICE-lite and lists its candidates in its answer; members do not
  send it candidates.
- A member gives this connection no STUN server. The SFU's address is known, so
  STUN adds nothing, and where the SFU's port also answers STUN, Chromium drops
  the media that comes from it.
- The SFU forwards each member's streams to every other member, and describes
  each receiving line that carries one in `tracks`: the line's `mid`, and the
  `peer` and `slot` the stream comes from.
- The SFU never decrypts. It forwards RTP and handles RTCP: keyframe requests
  and bandwidth.
- A receiver maps `peer` to a leaf through `here`, and checks that the SFrame key
  id of the frames names that same leaf, so the SFU cannot relabel media.
- When a member's connection to the SFU fails, it restarts ICE with a new offer
  on the same lines, as in §3.5. The SFU answers with new ICE credentials.
- The SFU forgets a member's media when its connection is lost. A member that
  goes on (§4.7) opens a new connection to the SFU and offers.

## 4. Room layer

### 4.1 The link

```
https://<host>/<path>#<token>
```

The fragment, after `#`, is 34 bytes as 46 characters of base64url [RFC4648]
without padding. A reader refuses padding and non-canonical encodings, so a link
has one spelling. Browsers never send the fragment to a server.

| Bytes | Field | Meaning |
|---|---|---|
| 0 | `version` | `1` |
| 1 | `mode` | As in §1.5. |
| 2–17 | `secret` | Random. |
| 18–33 | `pin` | The first 16 bytes of the fingerprint of whoever made the room. |

A client derives two values from `secret`, never from the whole token, with
HKDF-SHA256 [RFC5869], salt empty:

| Value | `info` | Length | Use |
|---|---|---|---|
| room id | `blindrtc v1 room` | 16 bytes | Names the room on the server. |
| lobby key | `blindrtc v1 lobby` | 32 bytes | Seals lobby messages (§4.4). |

The room id is a bearer capability: whoever knows it can connect. Servers MUST
NOT log it. An application MAY use it to name the room to other services of the
server's operator.

Neither part of the token protects the content of a call: MLS does, with keys
that never come from the link. `secret` guards admission and hides applicants'
names from a server, and 128 bits of it is enough even against a quantum
search, which would still take 2^64 steps one after another. The same holds for
`pin`: making an ML-DSA key whose fingerprint matches it would take a quantum
search of 2^64 sequential steps, finished while the link is still in use.

A room has one link, which every member can share. It works as long as the room
does, whoever leaves: every admin can show that its place leads back to the
`pin` (§4.6).

The part before `#` is the application's address. Where the client finds
`blindrtc-server` is the application's configuration.

### 4.2 The group

- **Ciphersuite:** `MLS_128_MLKEM768X25519_CHACHA20POLY1305_SHA384_MLDSA44`
  from [MLS-PQ]: ML-KEM-768 combined with X25519 for key exchange,
  ChaCha20-Poly1305, SHA-384 and ML-DSA-44 for signatures. Both confidentiality
  and authentication are post-quantum. IANA has not assigned it a codepoint
  yet, and drafts have renumbered it, so version 1 fixes the one OpenMLS 0.9
  uses, `0x0052`. Clients that disagree on it cannot read each other.
- **Credentials:** Basic credentials holding a display name. A name is valid
  UTF-8 of 1 to 64 bytes and not only white space. It has no control characters
  (Unicode category Cc) and none that change the direction of the text around
  them (U+061C, U+200E, U+200F, U+202A–U+202E, U+2066–U+2069): an admin decides
  by it whom to let in, and it must not pass for more than a name.
- **Signature keys:** a new ML-DSA-44 key pair per client per room.
- **Group id:** 16 random bytes, chosen by the client that makes the group. A
  room that is made again (§4.7) gets a new group and so a new group id. The
  server sees it in every group message, so it is unrelated to the room id and
  the secret.
- **Lifetime:** a KeyPackage is valid from 1 hour before it was made until 84
  days after, by its maker's clock. Members and applicants refuse one that is not
  valid by their own ([RFC9420] §7.3), so a device whose clock is more than an
  hour ahead of the others' cannot be admitted.
- **Wire format:** every group message is a PrivateMessage, commits included, so
  the server cannot see which member sent it. The one exception is the external
  commit of a rejoin (§4.7), which MLS only allows as a PublicMessage. It is
  sealed as a lobby message instead (§4.4).
- **Ratchet tree:** carried in the Welcome and in the GroupInfo, since no server
  stores it.
- **Past epochs:** a member keeps the previous epoch's secrets, so an
  application message sent just before a commit still decrypts after it.
- **Room extension:** a group context extension of type `0xFB01`, from the
  private-use range `0xF000`–`0xFFFF` ([RFC9420] §17.3), listed in the group's
  required capabilities. It holds `v` `u8`, `mode` `u8`, `admins` `[32]<V>`, the
  full fingerprints of the admins, and `grants` `<V>`, how they became that
  (§4.6).

### 4.3 The server protocol

**Transport.**

- One WebSocket per client per room, over TLS (`wss`) except on localhost.
- Each binary WebSocket message is one message of this protocol. Text messages
  are ignored.
- A message is at most 1 MiB, and one with an MLS message in it that is not a
  commit at most 72 KiB (§4.4). A larger one closes the connection with close
  code 1009. Post-quantum keys and signatures are large: a Welcome grows by
  about 5 KB per member and is 503 KB for the hundredth. This is why an SFU room
  holds at most 100 members. Every MLS message carries a 2420-byte signature,
  so even a short chat message is about 2.6 KB.
- The server sends every connection a WebSocket ping and an `alive` every 10 s,
  and takes one it hears nothing from for 60 s for lost.
- A client that hears nothing from the server for 25 s gives the connection up
  and opens another at once (§4.7). It does not close the old one, which would
  give up its place; the server does when the client comes back. A browser does
  not tell a page of pings, or that the network under a WebSocket is gone, which
  is what `alive` is for.

**Client to server.**

| Type | Message | Fields | Answer |
|---|---|---|---|
| `01` | `hello` | `v` `u8` | `ready`, or the error `unsupported` |
| `02` | `create` | `room` `[16]`, `mode` `u8`, `password` `text` | `entered`, or the error `denied` or `exists` |
| `03` | `join` | `room` `[16]`, `mode` `u8`, `replaces` `?[16]`, `after` `?u64` | `entered`, or the error `no_room`, `mismatch` or `full` |
| `04` | `send` | `to` `?[8]`, `data` `<V>` | none; it is delivered as a `message` |
| `05` | `sfu_offer` | as in §3.6 | `sfu_answer` |

A connection sends `hello` first and then enters exactly one room. Anything out
of that order fails with the error `order`. A `create` or `join` that fails
leaves the connection ready for another, without a second `hello`. `join` fails
with `mismatch` when the room's mode differs. `sfu_offer` is valid only in SFU
rooms; elsewhere it fails with `order`.

A server MAY ask for a password to open a room. `password` in `create` is that
password, or empty, and `join` never needs one: the link is the invitation. It
has at most 1024 bytes, and guards the server's resources, not what is said in a
room.

**Server to client.**

| Type | Message | Fields | When |
|---|---|---|---|
| `81` | `ready` | `ice_servers` `server<V>` | after `hello` |
| `82` | `entered` | `peer` `[8]`, `token` `[16]`, `peers` `[8]<V>`, `missed` `?u64` | after `create` or `join`: this connection's id, its token and the others' ids |
| `83` | `arrived` | `peer` `[8]` | another connection entered the room |
| `84` | `departed` | `peer` `[8]` | a connection left or was lost |
| `85` | `message` | `seq` `u64`, `from` `[8]`, `data` `<V>` | a connection sent `data` |
| `86` | `sfu_answer` | as in §3.6 | SFU rooms |
| `87` | `sfu_renegotiate` | as in §3.6 | SFU rooms |
| `88` | `error` | `code` `u8` | a client message failed |
| `89` | `alive` | none | every 10 s, to every connection |

A `server` has the fields of WebRTC's `RTCIceServer`: `urls` `text<V>`,
`username` `text`, `credential` `text`, the last two empty for STUN.

| Error code | Name | Meaning |
|---|---|---|
| `1` | `unsupported` | The server does not support the version. |
| `2` | `exists` | The room is already there. |
| `3` | `no_room` | There is no such room. |
| `4` | `mismatch` | The room has the other mode. |
| `5` | `full` | The room has no place left. |
| `6` | `order` | The message is not valid now. |
| `7` | `denied` | Opening a room takes a password, and `create` did not have it. |

A server MAY also tell over HTTP whether a room is open: `GET /room`, with the
room id as 32 hex digits in the header `Room-Id`, answers 204 if it is and 404 if
not. This says no more than `join` does.

A `peer` id is 8 random bytes chosen by the server, and every connection in the
room sees it. The server's SFU uses the same id, so one `here` serves both. A
`token` is 16 random bytes that only that connection learns.

**`data`** starts with one tag byte: `01` for a sealed lobby message (§4.4),
`02` for an MLS PrivateMessage. The server hands it on without a look, but for
one: of `data` over 72 KiB that starts with `02` it reads the clear start of the
PrivateMessage ([RFC9420] §6.3), and refuses it if its `content_type` is not
`commit`.

**Ordering.** The protocol needs one guarantee from the server:

> Every `send` in a room gets one place in one order, numbered by `seq`. One
> without `to` reaches every connection in the room at that place, its sender
> included. One with `to` reaches only that connection.

Without `to` this is the strongly consistent delivery service of [RFC9750]
§5.2.1. Clients process group messages in this order, which settles concurrent
commits (§4.6), and the server does it without knowing what `data` says. A
connection that does not get a message for another sees a gap in `seq`.

A client uses `to` only for what one client alone needs: a `welcome`, a
`group_info`, and a `here` in answer to another. A commit MUST go to everyone,
and so must anything else that the sender does not know to be of use to one
connection alone.

A malicious server can deliver different orders to different members. Their
groups then fork, members on different branches can no longer read each other,
and their safety codes differ: a denial of service, not a break of
confidentiality.

**Coming back.** A connection that is lost, that is, one that ends without a
WebSocket close from the client, falls silent or cannot keep up, is shown to the
others as `departed`. The server holds its place, its `peer` id and `token`, for
60 s. A connection that its client closes, or that the server closes for a
message over its limit, has no place to come back to.

A client comes back with a `join` whose `replaces` is the token. If the
connection it names is still open, the server first takes it for lost and closes
it. Then:

- with `after`, the `seq` of the last message the client received, and if the
  server still has every later message for it, the client goes on as the same
  connection. `entered` carries the same `peer` and `token`, and `missed`, the
  number of messages the client missed, which follow in order as `message`.
- otherwise the place is given up, and the client enters as a new connection:
  `entered` has a new `peer` and `token`, and no `missed`.

Either way the others see `arrived`. A client that enters as a new connection
never receives what was sent before it.

**What the server keeps**, all of it in memory:

| What | For how long |
|---|---|
| A room's id, mode and next `seq` | while it has a connection or holds a place |
| Its connections, and in SFU rooms their media state | while they are open |
| The places of lost connections: `peer` and `token` | 60 s |
| The latest `data`, with its `seq`, `from` and `to` | at most 2 minutes |

The server MUST NOT write any of it to disk or to a log. It SHOULD bound the
bytes of `data` it keeps, per room and in all, and drops the oldest first. It
MAY keep none: a client that comes back then always enters as a new connection.

**Limits.** A room accepts four connections more than it holds members, for
applicants and for members who come back: 8 in a p2p room, 104 in an SFU room. A
held place counts as a connection. A server MAY hold fewer than 100 members in
an SFU room, and then accepts that number plus four. A server MAY also limit how
fast a connection sends and how many rooms one address opens.

### 4.4 Messages

**Group messages** are MLS application messages. The room layer adds these to
the media messages of §3.4:

| Type | Message | Fields | Meaning |
|---|---|---|---|
| `05` | `leaving` | none | The sender is leaving on purpose. |
| `06` | `chat` | `id` `[8]`, `text` `text` | A text message. `id` is random. |
| `07` | `app` | `type` `text`, `data` `<V>` | The application's own message. |

**Limits.** Whoever can see that a message is over its limit refuses it, since a
modified client does not hold itself to any. The server closes the connection;
a client ignores the message.

| What | Limit | Who checks |
|---|---|---|
| Any message to the server | 1 MiB | server |
| `data` with a group message, as encrypted | 72 KiB | server |
| A group message (§3.4 and above), decrypted | 64 KiB | members |
| The `text` of a `chat` | 4000 characters (Unicode code points) | members |
| The `key_package` of a `knock` | 16 KiB | members |
| A display name | as in §4.2 | members |
| Grants in a room | 32 | members |

A client SHOULD tell the person when a text is too long instead of dropping it.

`app` is for whatever an application adds, such as reactions or polls. `type`
tells its messages apart, and the application defines what `data` holds. They
inform and never enforce anything (§4.6). One that keeps state, such as a poll,
MUST give the same result in whatever order its messages arrive.

**Lobby messages** are for those who are not in the group. They are sealed with
ChaCha20-Poly1305 [RFC8439] under the lobby key: 12 random bytes of nonce
followed by the ciphertext, with the room id as associated data.

| Type | Message | Fields | Meaning |
|---|---|---|---|
| `01` | `knock` | `key_package` `<V>` | A client asks to enter. |
| `02` | `welcome` | `to` `<V>`, `welcome` `<V>` | An admission: the MLS Welcome. |
| `03` | `group_info` | `to` `<V>`, `group_info` `<V>` | What a member who comes back needs to rejoin (§4.7). |
| `04` | `rejoin` | `commit` `<V>` | A member puts itself back in the group (§4.7). |

`key_package`, `welcome` and `commit` are whole MLSMessages ([RFC9420] §6), so
each says what it holds. A knock is ignored unless it holds a KeyPackage with a
valid signature. `to` is the applicant id: the reference of the applicant's
KeyPackage ([RFC9420] §5.2).

A GroupInfo names every member, which the link alone must not reveal. It is
therefore encrypted to the applicant: `group_info` is an `HPKECiphertext`
([RFC9420] §7.6) made with HPKE [RFC9180] in base mode, under the init key of the
KeyPackage that `to` names, with `blindrtc 1 group_info` as `info` and `to` as
associated data. Its plaintext is the MLSMessage with the GroupInfo.

There is no refusal message. Anyone with the link can seal a lobby message, so
a refusal could be forged to turn away every applicant. An admin refuses by not
admitting.

### 4.5 Lifecycle

**Create.**

1. The client generates `secret` and its signature key.
2. It creates the MLS group at epoch 0, with the room extension listing itself
   as the only admin.
3. It connects and sends `hello` and `create`.
4. It shares the link, with its own `pin`.

**Knock and admit.** The applicant:

1. Reads the link and stops if it does not support the version.
2. Connects and sends `hello` and `join`.
3. Makes a KeyPackage with its signature key and sends `knock`. It repeats the
   same knock every 15 s, so admins who connect later see it too.

Each admin:

4. Shows the applicant's name and fingerprint. Repeated knocks with the same
   KeyPackage are shown once, and a knock with a name that breaks the rules of
   §4.2 not at all. A connection has one applicant: another KeyPackage takes the
   place of the one before, and an applicant whose connection leaves the room no
   longer waits. A member that becomes an admin shows those who still wait.
5. To admit, commits an Add, sends it and waits for it to come back in order. If
   it won (§4.6), merges it and sends `welcome` to the connection the knock came
   from. If it lost, discards it and may admit again in the new epoch. To
   refuse, does nothing.

On a `welcome` addressed to it, the applicant:

6. Joins the group and checks that:
   - the room extension's `v` and `mode` equal the link's;
   - every grant holds, and every admin has one or is the `pin`'s (§4.6);
   - the member that signed the Welcome's GroupInfo is in `admins`.

   That an admin is a member proves nothing: anyone with the link has seen
   KeyPackages in knocks and can add them to a group of its own. If a check
   fails, the applicant ignores that Welcome and keeps waiting. If no Welcome
   passes within 5 minutes, it gives up with `no_answer`.
7. Processes, in order, the group messages and the `rejoin` messages it received
   before the Welcome, and ignores those it cannot read. Members send in the new
   epoch as soon as they see the commit, so the server may order their messages,
   further commits included, before the Welcome. While it waits, an applicant
   therefore keeps these messages, at least the latest 256.
8. Sends `here`.

If the admin is lost between the commit and the Welcome, the applicant is a
member that cannot read the group. Its next knock is then one of a member who
comes back, and §4.7 lets it in once an admin answers: it knows no other member.

**Leave.** A member sends `leaving` and closes its connection. The remover
commits its removal. An admin that would leave the group without admins first
commits making another member an admin: the one with the lowest leaf index. If
that commit has not come back after 3 s, as when the server is out of reach, it
leaves without it.

An applicant, or a member that is coming back, leaves by closing its connection.

**Gone.** A member has a connection if its latest `here` names a peer that is in
the room. One that has had none for 60 s, or that has sent no `here` for 60 s
after it was added, is gone, and the remover commits its removal.

**The remover** is the connected admin with the lowest leaf index that is itself
neither leaving nor gone. If its commit loses, it tries again in the new epoch.

**Removal.** A member that processes a commit removing it ends its session with
`removed`, or with `replaced` if the commit is a rejoin.

**No admin connected.** The call goes on and members can still come back (§4.7),
but nobody new can be admitted and nobody can be removed until an admin is
back. A room with one admin depends on that admin; the creator SHOULD make
others admins.

**End.** When the last connection leaves and no place is held, the server
forgets the room, and the group exists only in the members' memory, if at all.

### 4.6 Admins

The admin list is the room extension's `admins` (§4.2). It is part of the MLS
group state, so every member sees the same list in the same epoch, and only a
commit can change it. It lists fingerprints, so an admin who rejoins with the
same signature key is still an admin.

**Grants.** Whoever made the room is an admin by the link's `pin`. Everyone else
is one by a grant, which an admin signs in the commit that adds them to
`admins`:

| Field | Type | Meaning |
|---|---|---|
| `granter_key` | `<V>` | The signature public key of the admin who signs. |
| `admin` | `[32]` | The fingerprint of the new admin. |
| `signature` | `<V>` | ML-DSA-44 by `granter_key` over the 17 bytes `blindrtc v1 admin`, the room id (§4.1) and `admin`, one after the other. |

A grant holds if its signature does and the fingerprint of `granter_key` either
starts with the `pin` or is the `admin` of a grant before it in the list. An
admin is vouched for if its fingerprint starts with the `pin` or if a grant that
holds names it. There are at most 32 grants. A commit that changes `admins`
drops those that no admin's place rests on any more; the grant of someone who
left stays as long as another's rests on it.

| Action | MLS operation | Who |
|---|---|---|
| Admit | commit with Add | admin |
| Remove | commit with Remove | admin |
| Change admins | commit with GroupContextExtensions | admin |
| Rejoin (§4.7) | external commit that removes one's own old leaf | the member itself |
| Refresh one's own keys | commit with a path and no proposals | any member |
| Send group messages | application message | any member |

Before merging a member's commit, every member checks that:

- it holds no proposals other than Add, Remove and GroupContextExtensions;
- a committer that is not in `admins` for the commit's epoch commits only a
  refresh of its own keys;
- the room extension is there after the commit, and its `v` and `mode` are
  unchanged;
- every member it adds has a valid name (§4.2);
- a removed admin is also dropped from `admins` in the same commit;
- `admins` is not empty after the commit;
- if the room extension changed, all its grants hold and every admin is vouched
  for;
- in a p2p room, the group has at most four members after the commit.

Before merging an external commit, which reaches members only as a `rejoin`,
every member checks that:

- besides its ExternalInit it holds exactly one proposal, a Remove;
- the leaf it removes has the signature key and the credential of the leaf it
  adds.

An external commit that removes nobody would make a member that no admin
admitted, and one with another credential would let a member change its name.

These checks use only the group's state and the commit, which every member
has. A check on something only some members saw, such as messages from before
one of them joined, would let members disagree and split the group.

A commit that fails a check is ignored. Every member applies the same checks to
the same messages in the same order, so they all reach the same verdict. A
committer applies them before it sends, and does not send a commit that fails.

**Concurrent commits.** Several members may commit in the same epoch, and the
server puts their commits in one order (§4.3). Every member, committers
included, applies the first valid commit for its current epoch and ignores the
others, which belong to an epoch that no longer exists. A committer does not
merge its own commit until it comes back in order, and if it lost, it may try
again in the new epoch. This keeps every member on one branch, and the server
never reads a commit.

**Refreshing keys.** An epoch in which nobody commits for 10 minutes ends with a
refresh: a commit with a path and no proposals. Members take turns. Of the *n*
connected members (§4.5), in the order of their leaf indexes and counted from 0,
it is the turn of number `epoch mod n`. Each member after that one, going round,
waits 10 s longer than the one before it, and refreshes if no commit has come by
then. The time runs from when a member entered the epoch.

A refresh replaces the keys of the member that makes it, so one whose keys were
taken is safe again after its own turn, unless the attacker is still on its
device. Members may disagree for a moment on who is connected; two of them then
refresh at once, and only the first commit holds.

There is no mute, no ban on speaking and no other control that a modified
client could ignore (principle 2). Removal is the only enforcement.

### 4.7 Sessions

A member whose connection is lost comes back in one of two ways:

| What happened | How it comes back | Does the group change |
|---|---|---|
| The connection was lost and the client still has the group | It goes on where it was. | no |
| The page was reloaded, or the server no longer has what the client missed | It rejoins. | yes, a new epoch |

Rejoining always works while another member is connected, so going on where it
was may fail at any time without harm.

**What a client keeps.** The MLS group state lives in memory only. A client
saves these in storage that lasts as long as the tab (`sessionStorage` in a
browser), updated at every epoch: the link, its name, its signature key, its
connection's `token`, the room extension, the members' fingerprints and the
password it opened the room with, if it did and there was one. A reload
keeps the member's identity; closing the tab ends it, which is what leaving an
ephemeral room means. No epoch secret is ever written down, so saved data reveals
nothing said in the room.

**Going on.** The client:

1. Connects and sends `hello` and `join`, with `replaces` set to its token and
   `after` to the `seq` of the last message it received. It keeps the group.
2. If `entered` has no `missed`, drops the group and rejoins. If it has:
3. Processes the messages it missed, in order, and sends nothing to the group
   until it has them all, as it may be epochs behind.
4. Sends again, newly encrypted, each group message of its own that has not come
   back by then, since the server never received it. It leaves out `offer`,
   `answer` and `ice`, which were for connections that are gone. A commit that
   has not come back is discarded, and made anew if it is still wanted.
5. Connects its media anew (§3.5, §3.6).

**Rejoining.** The member puts itself back with an external commit ([RFC9420]
§12.4.3.2):

1. It connects and sends `hello` and `join`, with `replaces` set to its old
   token if it has it.
2. It makes a new KeyPackage with the same signature key and credential and sends
   `knock`, as an applicant does. It repeats the first knocks every 3 s and later
   ones every 15 s.
3. Members see that the KeyPackage's signature key belongs to a leaf in the
   group. One of them answers with `group_info`, sent to the connection the knock
   came from. The connected members take turns, the returning one aside: admins
   first, then the others, each in the order of their leaf indexes. The first
   knock with a KeyPackage in an epoch is for the first of them, each repeat for
   the next.
4. The member checks the room extension as an applicant does (§4.5, step 6), and
   that whoever signed the GroupInfo is in `admins` or was a member in the last
   epoch it saved. It then makes an external commit that removes its old leaf,
   and sends it to everyone as `rejoin`.
5. Every member checks the commit (§4.6) and applies it. When the `rejoin` comes
   back to the member itself before any other commit of that epoch, it is in the
   group, and sends `here`.
6. If another commit comes first, the rejoin is void. The member starts again
   from step 2 after a random wait of up to 1 s, with a new KeyPackage.

Answering a knock changes nothing in the group, so an answer that is lost, comes
twice or goes to a replayed knock does no harm: only the holder of the signature
key can make the commit. Because of two rejoins in one epoch only one holds, a
member that answers several who came back SHOULD answer them one at a time, the
next when the group enters a new epoch or after 3 s.

A rejoin gives nobody new access, since its key is already a member's. A member
that was removed in the meantime has no leaf to replace: its knock is an
ordinary one and needs an admin. If a member comes back while its old session is
still open, such as in a second tab, the old one ends with `replaced`.

This is the recovery [RFC9750] §6.6 describes. The external joins that §5.3 of
the same document warns about are held in check by §4.6: a GroupInfo comes from
a member and not from the server, and an external commit can only replace its
author's own leaf.

**When the room is gone.** If `join` fails with `no_room`, because everyone left
or the server restarted, a client that was an admin in the last epoch it saved
creates the room again with a new group. It lists itself as the only admin, with
the grants its place rests on, so the link keeps working. Others try `join` again
every 15 s for up to 5 minutes, and then knock; the admin MAY admit without
asking the person anyone whose fingerprint it knows was a member. A client whose
`create` fails with `exists` joins instead, and one whose `create` fails with
`denied` waits as the others do.

If every member loses its memory while the room goes on, for example because a
knocking applicant keeps it open, nobody can answer and the room is lost: those
who come back end with `no_answer`.

**How a session ends.**

| Code | Meaning |
|---|---|
| `left` | The person left. |
| `removed` | An admin removed this member. |
| `replaced` | The same person came back on another connection. |
| `no_answer` | Nobody let this client in within 5 minutes. |
| `unsupported` | The client or the server does not support the version. |
| `full` | The room has no space. |
| `denied` | The server did not let this client open a room (§4.3). |

## Appendix A. Constants

| Constant | Value |
|---|---|
| Largest messages | as in §4.4 |
| Members in a p2p room | at most 4 |
| Members in an SFU room | at most 100, or fewer if the server says so |
| Connections in a room | members plus 4: 8 p2p, 104 SFU |
| Server ping and `alive` | every 10 s |
| A silent connection is lost | after 60 s for the server, 25 s for the client |
| A lost connection's place is held | 60 s |
| The server keeps messages | at most 2 min |
| Knock repeat | every 15 s; the first ones of a member who comes back, every 3 s |
| Applicant gives up | after 5 min |
| Retry of a rejoin that lost | after a random wait of up to 1 s |
| Next answer to a member who comes back | in the next epoch, or after 3 s |
| Asking for a missing `here` | first after 5 s |
| Removal of a member who is gone | after 60 s |
| A frame may come late by | 1023 frames |
| Whoever leaves waits for its handover | at most 3 s |
| Refresh of the keys | after 10 min without a commit; each next member 10 s later |

## Appendix B. Examples

### B.1 A call from start to end

Alice opens a p2p room, Bob knocks and is admitted, they talk and chat, and
Bob leaves. The server sends every `message` without `to` to every connection,
senders included; the diagrams show only the deliveries that matter.

```mermaid
sequenceDiagram
    participant A as Alice (admin, leaf 0)
    participant S as blindrtc-server
    participant B as Bob

    Note over A: makes secret and signature key,<br/>creates the MLS group at epoch 0
    A->>S: hello {v: 1}
    S-->>A: ready
    A->>S: create {room, mode: p2p}
    S-->>A: entered {peer: pA, peers: []}
    Note over A,B: Alice sends Bob the link through a channel Bob trusts

    B->>S: hello {v: 1}
    S-->>B: ready
    B->>S: join {room, mode: p2p}
    S-->>B: entered {peer: pB, peers: [pA]}
    S-->>A: arrived {peer: pB}
    B->>S: send [lobby: knock]
    S-->>A: message seq 1 [lobby: knock]
    Note over A: shows "bob" and his fingerprint,<br/>Alice clicks admit

    A->>S: send [commit: Add bob]
    S-->>A: message seq 2 [commit]
    Note over A: her commit won: merges, epoch 1
    A->>S: send to pB [lobby: welcome to bob]
    S-->>B: message seq 3 [lobby: welcome]
    Note over B: joins at epoch 1, checks v, mode, grants and signer

    B->>S: send [here {peer: pB, slots}]
    S-->>A: message seq 4
    A->>S: send to pB [here {peer: pA, slots}]
    S-->>B: message seq 5

    Note over A,B: Alice has the lower leaf, so she offers
    A->>S: send [offer {to: 1, sdp}]
    S-->>B: message seq 6
    B->>S: send [answer {to: 0, sdp}]
    S-->>A: message seq 7
    A-->B: media over WebRTC, SFrame keys from epoch 1

    B->>S: send [chat {text: "Hello"}]
    S-->>A: message seq 8

    B->>S: send [leaving], then closes
    S-->>A: message seq 9, then departed {peer: pB}
    A->>S: send [commit: Remove bob]
    S-->>A: message seq 10
    Note over A: merges, epoch 2: Bob's keys are gone
```

`[lobby: …]` is a sealed lobby message, tag `01`. `[commit: …]` and the others
are MLS PrivateMessages, tag `02`. The server can read neither.

### B.2 Concurrent commits

Alice and Carol, both admins, commit in the same epoch. The server's order
decides for everyone.

```mermaid
sequenceDiagram
    participant A as Alice (admin)
    participant S as blindrtc-server
    participant C as Carol (admin)
    participant B as Bob

    Note over A,B: everyone is at epoch 4
    A->>S: send [commit X, epoch 4]
    C->>S: send [commit Y, epoch 4]
    S-->>A: message seq 20: X
    S-->>C: message seq 20: X
    S-->>B: message seq 20: X
    Note over A,B: everyone applies X: epoch 5
    S-->>A: message seq 21: Y
    S-->>C: message seq 21: Y
    S-->>B: message seq 21: Y
    Note over A,B: Y belongs to epoch 4, everyone ignores it.<br/>Carol discards Y and may try again in epoch 5.
```

### B.3 A lost connection

Bob's network drops for a few seconds. The page stays open, so he still has the
group, and he goes on where he was.

```mermaid
sequenceDiagram
    participant B as Bob (peer pB)
    participant S as blindrtc-server
    participant C as Carol

    S-->>B: message seq 30
    Note over B,S: the connection is lost
    S-->>C: departed {peer: pB}
    Note over S: holds Bob's place for 60 s
    C->>S: send [chat]
    S-->>C: message seq 31
    C->>S: send [commit: Add dave]
    S-->>C: message seq 32

    B->>S: hello, join {room, mode, replaces: token, after: 30}
    S-->>B: entered {peer: pB, token, peers, missed: 2}
    S-->>C: arrived {peer: pB}
    S-->>B: message seq 31, 32
    Note over B: reads the chat, applies the commit,<br/>then sends what never reached the server
    Note over B,C: media connects anew
```

### B.4 A reload

Bob reloads the page. His signature key survives in the tab; his group state
does not. Carol, the connected member with the lowest leaf index, answers him.

```mermaid
sequenceDiagram
    participant B as Bob (leaf 2)
    participant S as blindrtc-server
    participant C as Carol (leaf 0)

    Note over B: page unloads: connection closes,<br/>group state in memory is gone
    S-->>C: departed {peer: pB}
    Note over B: page loads: reads link and<br/>signature key from tab storage
    B->>S: hello, join {room, mode, replaces: token}
    S-->>B: entered {peer: pB2, token, peers}
    S-->>C: arrived {peer: pB2}
    B->>S: send [lobby: knock, same signature key]
    S-->>C: message seq 40 [lobby: knock]
    Note over C: leaf 2 has that key
    C->>S: send to pB2 [lobby: group_info]
    S-->>B: message seq 41 [lobby: group_info]
    Note over B: checks v, mode and a saved admin,<br/>makes an external commit
    B->>S: send [lobby: rejoin, Remove leaf 2]
    S-->>C: message seq 42 [lobby: rejoin]
    Note over C: same key and name: applies it, new epoch
    S-->>B: message seq 42 [lobby: rejoin]
    Note over B: his own, and first: he is in
    B->>S: send [here {peer: pB2, slots}]
    S-->>C: message seq 43
    C->>S: send to pB2 [here {peer: pC, slots}]
    S-->>B: message seq 44
    Note over B,C: media connects under the new epoch's keys
```

### B.5 SFU negotiation

Alice is in an SFU room and Bob arrives. An answer cannot add lines to an
offer, so the SFU asks for the receiving lines it needs, and the member offers
again.

```mermaid
sequenceDiagram
    participant A as Alice
    participant S as blindrtc-server (SFU)
    participant B as Bob

    A->>S: sfu_offer {sdp: 4 send lines}
    S-->>A: sfu_answer {sdp, tracks: []}
    B->>S: sfu_offer {sdp: 4 send lines}
    S-->>B: sfu_answer {sdp, tracks: []}
    Note over A,B: both turn on all four slots
    S-->>A: sfu_renegotiate {video: 2, audio: 2}
    S-->>B: sfu_renegotiate {video: 2, audio: 2}
    A->>S: sfu_offer {sdp: 4 send + 4 receive lines}
    S-->>A: sfu_answer {sdp, tracks: Bob's 4 streams}
    B->>S: sfu_offer {sdp: 4 send + 4 receive lines}
    S-->>B: sfu_answer {sdp, tracks: Alice's 4 streams}
    Note over A,B: each maps peer to leaf through here,<br/>and checks it against the SFrame key ids
```

### B.6 Bytes

Values are made up, and short where real ones are long: `v=0` stands for a whole
SDP. Spaces separate the fields.

**A link.**

```
https://call.example.org/#AQH_S1UnZQ52QmwPal57wNiDuIa8BKZImmWF_fJcVdgdcQ
```

It decodes to version `01`, mode `01` (p2p), then the secret and the pin. From
the secret come:

```
room id    7bc1a67c75f02f7fe263092d0a022a98
lobby key  67ca7d86800e6dd2c906e1d463c939387a44511976c1a7b1db1fae7d71731af7
```

**Client to server.**

```
hello      01 01
create     02 33333333333333333333333333333333 02 00
create, with the password "pw"
           02 33333333333333333333333333333333 01 02 7077
join       03 33333333333333333333333333333333 01 00 00
join, coming back after seq 258
           03 33333333333333333333333333333333 01
              01 44444444444444444444444444444444 01 0000000000000102
send       04 00 03 020210
send to one connection
           04 01 a1b2c3d4e5f60718 01 01
sfu_offer  05 03 763d30
```

**Server to client.** `ready` names one server: `s:a`, `u`, `pw`.

```
ready      81 0a 04 03 733a61 01 75 02 7077
entered    82 a1b2c3d4e5f60718 44444444444444444444444444444444
              08 2222222222222222 00
entered, having missed 3 messages
           82 a1b2c3d4e5f60718 44444444444444444444444444444444
              00 01 0000000000000003
arrived    83 a1b2c3d4e5f60718
departed   84 a1b2c3d4e5f60718
message    85 0000000000000007 a1b2c3d4e5f60718 01 01
sfu_answer 86 03 763d30 0b 01 34 a1b2c3d4e5f60718 03
sfu_renegotiate
           87 0002 0001
error      88 05
alive      89
```

**Lobby messages**, after unsealing. An MLSMessage starts with its protocol
version and its type, `0001 0005` for a KeyPackage and `0001 0003` for a Welcome.

```
knock      01 04 00010005
welcome    02 02 aabb 01 09
group_info 03 02 aabb 01 09
rejoin     04 01 09
```

**Sealing.** Under the lobby key above, with the nonce `00 01 … 0b` and the room
id as associated data, that `knock` becomes these 34 bytes, nonce first:

```
000102030405060708090a0b
49fc8ee5fd2e68cc24434a8a96af238a8902db87e8af
```

**Group messages**, after MLS decrypts them. The `here` has its camera and
microphone on and misses leaves 2 and 7; the `ice` has two candidates, the
second with nothing set; the `chat` says `merhaba`; the `app` has type `emoji`.

```
here       01 a1b2c3d4e5f60718 05 08 00000002 00000007
offer      02 00000002 03 763d30
answer     03 00000002 03 763d30
ice        04 00000000 10
              01 63 01 01 30 01 0001 01 02 7566
              00 00 00 00
leaving    05
chat       06 1122334455667788 07 6d657268616261
app        07 05 656d6f6a69 02 0102
```

**The safety code** of an `epoch_authenticator` that starts with the 30 bytes
`00 01 02 … 1d`:

```
09060 60585 12110 63635 15160 66685
```

**SFrame frames** of the member with leaf index 2 in epoch 5, with the base key
`00 01 … 1f`. The microphone's key id is `020205`, and the camera's `000205`. What
is encrypted is short text in place of real media: `opus` twice on the
microphone, then a delta frame of `31` and `vp8` on the camera, whose first byte
stays clear. Each is the clear bytes, the SFrame header, the ciphertext and the
16-byte tag:

```
mic        a0 020205 274d38fc c0cb80e1bf95ad762ec554eb4e73ee94
mic        a1 020205 7324420d 69390102b2037277e32697d33eb06a18
camera  31 90 0205 1bd26d 15fb1f34821741854994eb5955abd040
```

The keys and salts they use, as [RFC9605] §4.4.2 derives them:

```
mic        1559ae3c3ee5ed631201f61b8c5d1d372935ec9a729176846ce3cc712ed15170
           e095dd2f02108e1501e932ee
camera     8804f2c4167295521da6718ad7ba74a3df84b22fb0754363041532b599b97d12
           f7c2e093737b1a910a1085cd
```

**The room extension** of an SFU room with one admin, who has a grant from the
owner of the key `aabb`:

```
01 02 20 5555555555555555555555555555555555555555555555555555555555555555
   25 02 aabb
      5555555555555555555555555555555555555555555555555555555555555555 01 09
```

## References

- [RFC2119] Key words for use in RFCs to indicate requirement levels.
- [RFC4648] The Base16, Base32 and Base64 data encodings.
- [RFC5869] HMAC-based extract-and-expand key derivation function (HKDF).
- [RFC8439] ChaCha20 and Poly1305 for IETF protocols.
- [RFC9180] Hybrid public key encryption (HPKE).
- [RFC9420] The Messaging Layer Security (MLS) protocol.
- [RFC9605] Secure Frame (SFrame): lightweight authenticated encryption for
  real-time media.
- [RFC9750] The Messaging Layer Security (MLS) architecture.
- [MLS-PQ] draft-ietf-mls-pq-ciphersuites: ML-KEM and hybrid cipher suites for
  MLS.
- [WebRTC] W3C WebRTC 1.0, and WebRTC Encoded Transform.
