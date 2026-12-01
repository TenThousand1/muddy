# Architectural Decisions

Short records of decisions that shape the code. Newest last. Each entry says
what was decided, why, and what it costs.

---

## D1. Library crate plus binary crate

**Date:** 2026-12-01

**Decision:** `src/lib.rs` exposes `telnet` and `network`; `src/main.rs` and
`src/ui/` form the desktop binary and use the library like any other crate.

**Why:** Integration tests in `tests/` can only use a library crate. It also
enforces the layering rule from the spec: the protocol and network code cannot
reach into the GUI because the GUI isn't part of the library.

---

## D2. The Telnet engine does no I/O

**Date:** 2026-12-01

**Decision:** `src/telnet/` is pure logic. Bytes go in through
`TelnetSession::receive`; replies come out of `TelnetSession::take_output`.
The Tokio task in `src/network/` does all reading and writing.

**Why:** Protocol behavior can be tested with byte slices, deterministically,
without sockets or an async runtime. It also lets the same engine be reused
later (for example for logging/replay of captured sessions).

---

## D3. Decoder, negotiator and session are separate layers

**Date:** 2026-12-01

**Decision:**

- `TelnetDecoder` only parses and emits typed `TelnetEvent`s (`Data`,
  `Command`, `Negotiate`, `Subnegotiation`). It never decides replies.
- `Negotiator` holds per-option state and decides replies.
- `TelnetSession` combines them and implements the option-specific
  behavior (TTYPE, NAWS, ECHO…).

**Why:** The starter decoder mixed parsing with "refuse everything" replies.
Splitting them means future MUD protocols (GMCP, MSDP, MCCP, MXP) only add a
policy entry and a subnegotiation handler; the parser does not change.

**State machine states:** `Data`, `Iac`, `Negotiate(verb)` (awaiting the
option byte), `SubnegotiationOption`, `Subnegotiation`, `SubnegotiationIac` —
matching the states asked for in the handoff spec.

**Malformed input:** `IAC <x>` inside a subnegotiation (other than `IAC SE` /
`IAC IAC`) abandons the subnegotiation and processes `<x>` as a new command,
so a following negotiation is not lost. Subnegotiations over 256 KiB are
discarded. Unknown `IAC <x>` commands are reported and ignored.

---

## D4. RFC 1143 "Q method" for option negotiation

**Date:** 2026-12-01

**Decision:** Each option has independent local and remote states with the six
Q-method states (`No`, `Yes`, `WantNo`, `WantNoOpposite`, `WantYes`,
`WantYesOpposite`). A static policy table says which options we accept.

**Why:** This is the standard way to avoid negotiation loops: we never answer
an acknowledgement, and never repeat a request that is already pending.

**Current policy:**

| Option | We perform (local) | Server performs (remote) |
|---|---|---|
| ECHO | no | yes |
| SGA | yes | yes |
| EOR | no | yes |
| TTYPE | yes | no |
| NAWS | yes | no |
| everything else | no | no |

The client does not start any negotiation itself; it waits for the server,
which is what most MUD servers expect.

---

## D5. MTTS terminal types

**Date:** 2026-12-01

**Decision:** TERMINAL-TYPE answers cycle through `MUDFORGE`, `ANSI`,
`MTTS 9`, repeat the last entry once to mark the end (RFC 1091), then start
over.

**Why:** Follows the MUD Terminal Type Standard, which many MUD servers use to
detect client capabilities. `MTTS 9` = ANSI (1) + UTF-8 (8). Advertise 256
colors / truecolor only once the terminal engine renders them.

---

## D6. Connection task API: commands in, events out, notify callback

**Date:** 2026-12-01

**Decision:** `network::connect` returns a `ConnectionHandle` (sends
`ClientCommand`s: `SendLine`, `WindowSize`, `Disconnect`) and a receiver of
`NetworkEvent`s. It takes a `Notify` callback (`Arc<dyn Fn()>`) that is called
after each event; the GUI passes `ctx.request_repaint()`.

**Why:** Replaces the starter's 50 ms repaint polling without making the
network layer depend on egui. Explicit `Disconnect` closes the socket cleanly
(and also works while still connecting); dropping the handle still closes it
too.

**Known cost:** Channels are still unbounded. Fine for now; revisit if a
flood of server output can outrun the UI.

---

## D7. Minimum Rust version 1.88

**Date:** 2026-12-01

**Decision:** `rust-version = "1.88"`.

**Why:** eframe/egui 0.33 require 1.88, so nothing older can build the app
anyway.

---

## Deferred (decided not to do yet)

- **BINARY and CHARSET** are refused for now. UTF-8 is assumed. CHARSET belongs
  with the encoding work in Phase 3.
- **MCCP** needs the decoder to stop exactly after `IAC SB MCCP2 IAC SE` so the
  rest of the read can be decompressed. The decoder currently consumes whole
  chunks; it will need a "stop after this event" hook when MCCP is added.
- **Line assembly and UTF-8 decoding across reads** belong to the terminal
  engine (Phase 3), not to the Telnet layer.
