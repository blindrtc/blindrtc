# Decisions

Why blindrtc is the way it is. [`SPEC.md`](../SPEC.md) says what the rules are;
this file says what else was considered. Numbers were measured with
`cargo bench -p blindrtc-server`, server and clients on one 16-core machine, in
a room of 100 people unless noted.

## Protocol

### A member who comes back commits its own rejoin

- **Problem.** If another member removes and adds the one who returns, that
  takes a commit and a Welcome from someone who may be lost between the two.
  Everyone also has to agree on who does it, when, and whether the old
  connection is really gone.
- **Decision.** The member makes an external commit from a GroupInfo that any
  member can give it (SPEC.md §4.7).
- **Why.** An answer changes nothing, so it can be lost, repeated or replayed.
  Only the holder of the signature key can make the commit.
- **Rejected.** Saving the MLS state in the tab: it weakens forward secrecy and
  risks using an SFrame counter twice.

### The server keeps recent ciphertext for a short time

- **Problem.** Short drops are common, and each rejoin is a new epoch with a
  commit to everyone. If 100 people who lose their connection for a moment all
  rejoin, that is 600 MB and 22 s.
- **Decision.** The server holds a lost connection's place for 60 s and the
  latest messages for up to 2 minutes, in memory (SPEC.md §4.3).
- **Why.** Going on where they were takes the same 100 people 0.1 MB and 0.6 s.
  The threat model already assumes that the server records everything, so
  nothing new is trusted to it.
- **Rejected.** Longer or on disk: that is message history, which ephemeral
  rooms do not have.

### Some messages go to one connection

- **Problem.** A Welcome is large and of use to one person only. Sent to all 100
  members, it and the answers to it make one join cost 30 times the traffic.
- **Decision.** `send` can name one connection in `to`.
- **Why.** The price is small: the server sees who such a message is for, which
  it could mostly tell from the timing.

### A binary format, not JSON

- **Problem.** Nearly everything sent is ciphertext. JSON would not make it
  readable, but would carry it as base64, twice where one message holds another:
  1.8 times the size.
- **Decision.** One binary format for every message, the presentation language
  MLS itself uses (SPEC.md §1.5).
- **Why.** Joins and rejoins take 36 to 52 % less traffic than with JSON, and
  there is one format to specify.
- **Rejected.** JSON for control messages and binary for the rest: two formats
  to implement. Protobuf or CBOR: one more dependency than MLS already needs.

### A member asks for a `here` that never came

- **Problem.** Messages and commits cross. A `here` that arrives after two
  commits cannot be read any more, and its sender would look gone and be removed
  although it is connected.
- **Decision.** `here` lists whose is `missing`, and those answer (SPEC.md §3.4).
- **Rejected.** Keeping more past epochs: it weakens forward secrecy and only
  makes the loss rarer.

### Members take turns to refresh the keys

- **Problem.** MLS makes new keys when someone commits, and in a call where
  nobody comes or goes nobody does. Keys taken from a device at its end would
  open all of what was recorded.
- **Decision.** After 10 minutes without a commit, the member whose turn it is
  makes one (SPEC.md §4.6).
- **Why.** A refresh is 134 KB at 100 members (`tests/sizes.rs`); one camera
  sends each of them 75 MB in the same time. Taking turns also makes a member
  whose keys were taken safe again.
- **Rejected.** Always the same member: only its own keys would heal. Every
  member every 10 minutes: a new epoch every 6 s at 100 members.

### Admins sign for one another

- **Problem.** That the admin a link names is in a group proves nothing. Whoever
  has the link sees that admin's KeyPackage when it knocks, and can add it to a
  group of their own. A link should also go on working after that admin leaves.
- **Decision.** An admin signs a grant for each new one, and an applicant checks
  that whoever let it in is an admin by grants that lead to the link (SPEC.md
  §4.5, §4.6).
- **Why.** A grant is 3.8 KB, once per admin, and the link never changes. With as
  many as are allowed, a Welcome at 100 members is 625 KB of the 1 MiB there is.
- **Rejected.** A new link when the admin it names leaves: links that were handed
  out die. Trusting only the admin the link names to admit: nobody could while
  they are away.

### The safety code has 30 digits

- **Problem.** An attacker who bridges two groups can try commits in both until
  their codes match. With 12 digits that takes about a million commits in each,
  minutes on one computer.
- **Decision.** Six groups of five digits, about 100 bits (SPEC.md §2.4).
- **Why.** A match then takes about 10^15 commits in each group: thousands of
  years at the speed measured here, and the code lasts ten minutes at most.
- **Rejected.** Hex, as fingerprints are shown: digits are easier to read aloud,
  and two alike formats would be mixed up.

### One password to open rooms

- **Problem.** A room costs its server traffic, and whoever finds the address of
  a server could open rooms on it.
- **Decision.** A server can ask for a password in `create`. Joining takes only
  the link (SPEC.md §4.3).
- **Why.** Guests need nothing, and a server has one setting instead of accounts.
  The price is that an admin who does not have the password cannot open a room
  again that everyone left, and waits for one who does.
- **Rejected.** Accounts with a login and a cookie: the page and the server can
  be at different addresses, and accounts are one more thing to keep. A password
  at the proxy in front: it would stop guests too.

### One version

There is no negotiation and no list of supported versions. One byte in the link,
in `hello` and in the group is enough to refuse what is not version 1.

## Implementation

These are not in the specification: another client or server can choose
otherwise and still work with this one.

- **The binary format is written by hand**, about 200 lines in `blindrtc-wire`. The
  TLS codec that openmls brings panics in debug builds on input that ends early.
- **The SFU sends without waiting.** Yielding after every datagram lets the
  receive buffer overflow. With 1 camera and 5 microphones 12 to 14 % of frames
  are then lost or late, and at most 0.07 % without it.
- **The SDK limits each slot's bitrate:** camera 1 Mbps, screen 2.5 Mbps,
  microphone 32 kbps, screen audio 96 kbps. An application can change them.
- **The server's replay memory** is 4 MiB per room and 256 MiB in all, set with
  `BLINDRTC_REPLAY_MIB`.

## Not done

- **Silence suppression (Opus DTX) and forwarding only the loudest.** Both tell
  the server who speaks when.
- **An SFU on several cores, and forwarding only the cameras in view.** One core
  carries 100 people with 1 camera and 5 microphones, or 10 with everything on.
  With 5 cameras and 5 microphones among 100 people it loses 35 to 51 % of
  frames. This waits until such rooms are needed.
