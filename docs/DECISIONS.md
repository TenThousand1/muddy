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

**Decision:** TERMINAL-TYPE answers cycle through `MUDDY`, `ANSI`,
`MTTS 269`, repeat the last entry once to mark the end (RFC 1091), then start
over.

**Why:** Follows the MUD Terminal Type Standard, which many MUD servers use to
detect client capabilities. `MTTS 269` = ANSI (1) + UTF-8 (4) + 256 colors (8)
+ truecolor (256). (v0.2.0 and v0.3.0 sent `MTTS 9` and wrongly described it
as ANSI + UTF-8; 9 actually means ANSI + 256 colors. Fixed in v0.4.0.)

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

## D8. Terminal engine owns text decoding; the network sends bytes

**Date:** 2026-12-01

**Decision:** `NetworkEvent::Data` carries raw bytes (Telnet removed). The UI
thread feeds them to a `Terminal` (`src/terminal/`), which runs UTF-8
decoding, ANSI parsing, SGR styling and line assembly, each stage its own
module and each stateful across calls.

**Why:** Decoding per network read corrupted characters and escape sequences
split across reads. Keeping each stage separate follows the spec (Telnet,
ANSI and rendering are separate stages) and makes every stage testable with
byte slices.

---

## D9. Log-style terminal, not a screen emulator

**Date:** 2026-12-01

**Decision:** The terminal is an append-only list of styled lines. SGR is
honored; cursor movement, erase and scroll-region sequences are parsed and
ignored. CR is ignored (MUDs send CR LF or LF CR); BS deletes the previous
character; TAB expands to 8-column stops; BEL is counted.

**Why:** MUD output is a scrolling log, and a full VT100 screen model would
add complexity with little benefit. Revisit if a MUD needs full-screen modes.

---

## D10. Styles store colors as the server sent them

**Date:** 2026-12-01

**Decision:** `Style` keeps `Color::Default` / `Indexed(n)` / `Rgb(..)`.
The `Palette` maps them to RGB at render time, including bold-as-bright,
dim, inverse and hidden.

**Why:** Changing the palette (or the bold-as-bright option) recolors the
whole scrollback instantly, and stored lines stay small.

**Default palette:** "Muddy", the standard ANSI hues brightened for a
dark background (xterm's blue is hard to read on black). "xterm" is available
in the View menu.

---

## D11. Prompts and local echo

**Date:** 2026-12-01

**Decision:** GA/EOR finishes the partial line as a `Prompt` line. A command
the user sends is appended to that prompt line (in a distinct color) if no
output arrived since; otherwise it gets its own line. A partial line without
GA/EOR (e.g. `Name: `) also receives the echo. While the server echoes (ECHO
on), nothing is echoed locally.

**Why:** Matches how established MUD clients display commands, and keeps
prompts visible in the scrollback.

---

## D12. Terminal-style hard wrapping and viewport rendering

**Date:** 2026-12-01

**Decision:** Lines wrap at exactly the column count (the same number sent to
the server via NAWS), breaking mid-word like a terminal. Every visual row has
the same height, so the scroll height is computed arithmetically and only
visible rows are laid out (`ScrollArea::show_rows`).

**Why:** Word wrapping makes row heights depend on layout, which would mean
re-laying out every line on each resize; with 10 000 lines that makes
resizing slow. Most MUDs wrap to the NAWS width themselves, so hard wrapping
rarely splits words in practice.

**Cost:** Characters wider than one cell (CJK, some emoji) can make a row
slightly longer than the window.

---

## D13. Two small dependencies for MUD protocols

**Date:** 2026-12-01

**Decision:** `miniz_oxide` (pure-Rust zlib) for MCCP and `serde_json` for
GMCP. Every MUD-specific part — when compression starts and ends, GMCP
framing, MSDP/MSSP, CHARSET, MXP — is our own code.

**Why:** zlib and JSON are generic formats; writing them ourselves adds risk
without teaching anything about MUD protocols, which is the spirit of the
"implement core functionality ourselves" principle. `miniz_oxide` was already
in the dependency tree (via egui's image support), and Serde is in the spec's
stack.

---

## D14. MCCP: the decoder stops right after the compression start

**Date:** 2026-12-01

**Decision:** `TelnetDecoder::decode_until` stops right after any
`IAC SB MCCP2 … IAC SE` and reports how many bytes it consumed. The session
handles the events up to that point (which may include the `WILL MCCP2`
itself), starts an `Inflater` if MCCP2 is enabled, and decompresses the rest
of the chunk. When the zlib stream ends, the remaining bytes are plain Telnet
again. A decompression error closes the connection.

**Why:** Compressed data starts mid-read, and the decision depends on
negotiation earlier in the same read. A first version decided before handling
those events and missed the switch; the every-split-point test caught it.

---

## D15. Protocol events and data flow

**Date:** 2026-12-01

**Decision:** `TelnetSession` turns protocol traffic into typed
`SessionEvent`s (`Compression`, `Mxp`, `Charset`, `Gmcp`, `Msdp`, `Mssp`,
`Error`). The network task forwards them as `NetworkEvent::Protocol`. The UI
stores GMCP/MSDP/MSSP values in `MudData` (latest value per package/variable)
for the status panel. MXP is text-level, so the `Terminal` parses it once the
session reports it enabled.

**Policy:** GMCP asks for `Char`, `Char.Status`, `Room`, `Comm.Channel`. MSDP
asks the server to REPORT every reportable variable. MXP is accepted on either
Telnet side (servers differ). Each protocol can be switched off in the View
menu (applies to the next connection).

---

## D16. Text encoding: UTF-8 with Latin-1 fallback by default

**Date:** 2026-12-01

**Decision:** `Encoding::Auto` decodes UTF-8 and reads any byte that is not
valid UTF-8 as Latin-1. UTF-8 (strict), Latin-1 and CP437 can be chosen in the
View menu. A CHARSET agreement on Latin-1 or CP437 switches the decoder; a
UTF-8 agreement keeps Auto.

**Why:** Many older MUDs send Latin-1 without negotiating anything; Auto shows
their text correctly while handling UTF-8 servers exactly as before.

---

## D17. MXP security

**Date:** 2026-12-01

**Decision:** Follow MXP's trust model: links, definitions and VERSION/SUPPORT
only work in SECURE mode; OPEN mode allows formatting only; LOCKED mode shows
tags as text. `<A>` links open only `http://` and `https://` URLs. A `SEND`
link only sends text the user clicks; `prompt` links fill the input box
instead.

**Why:** MXP text comes from the server and could otherwise make the client
open arbitrary local files or programs.

---

## D18. Settings in one TOML file, saved automatically

**Date:** 2026-12-01

**Decision:** All settings — appearance, input, protocols, profiles, global
aliases/triggers — live in one `settings.toml` in the platform config folder.
Every struct uses `#[serde(default)]`. The app saves about a second after the
last change (and on exit) by writing a temporary file and renaming it. A file
that fails to parse is moved to `settings.toml.broken` and defaults are used.

**Why:** One readable file is easy to back up, sync between machines and
edit by hand. Defaults per field keep old files loading after upgrades;
moving a broken file aside means a typo never destroys someone's triggers.
No extra crate is used to find the config folder (`APPDATA`,
`XDG_CONFIG_HOME`/`HOME`).

**Not stored:** passwords (no auto-login yet), command history.

---

## D19. Automation is library code; the UI only applies it

**Date:** 2026-12-01

**Decision:** `src/automation/` holds aliases, triggers, history, input
splitting and the rate limiter as pure functions over strings. A session
compiles its profile's lists followed by the global lists (profile entries
win). Triggers run on each finished server line and prompt (not on the
partial line, client messages or echoed commands). Their outcome — commands,
highlights, gag, captures — is applied by the UI session: highlights restyle
the stored line, gags set `Line::hidden`, captures copy the line into a
per-session panel `Terminal`.

**Why:** Testable without a GUI or network, and ready to be driven by
scripts in Phase 6.

**Safety rules:**

- Alias expansion stops at 10 levels or 100 commands (alias loops).
- Trigger sends are limited to 20 per 2 seconds; extra ones are dropped with
  one warning (trigger loops, hostile servers).
- While the server hides echo (password prompts), input is sent exactly as
  typed: no aliases, no separator splitting, not added to history, not
  logged.

---

## D20. Sessions as tabs

**Date:** 2026-12-01

**Decision:** `ui::session::Session` owns everything per connection
(network handle, terminal, protocol data, history, automation, log, capture
panels, search). The app owns the settings and a list of sessions; every
session is polled every frame, so background tabs keep receiving, running
triggers and logging. NAWS size changes are sent to all sessions.

---

## D21. The client is called Muddy

**Date:** 2026-12-01

**Decision:** The project is named **Muddy** everywhere: crate and binary
`muddy`, window title, GitHub repository `TenThousand1/muddy`, the client name
sent to servers (terminal type `MUDDY`, GMCP `Core.Hello`, MXP `VERSION`), the
settings folder (`%APPDATA%\Muddy`, `~/.config/muddy`, override
`MUDDY_CONFIG_DIR`) and all documentation. The spec's original working name
is no longer used anywhere in the source tree.

**Consequence:** Settings saved by v0.5.4 and earlier live in the old folder
and are not read automatically; move `settings.toml` (and `logs/`) into the
new folder to keep them. Git history and the annotations of tags up to
`v0.5.4` keep the old name, since rewriting published history would break
existing clones.

---

## D22. TLS with rustls; self-signed certificates only by choice

**Date:** 2026-12-01

**Decision:** TLS uses `rustls` + `tokio-rustls` with the `ring` crypto
backend and Mozilla's root certificates (`webpki-roots`). Verification is on
by default. A profile can choose "accept any certificate" for MUDs with
self-signed certificates; that mode still verifies the handshake signatures
(so the session is encrypted to whoever holds the certificate's key) but not
the certificate chain or name. Quick connect only offers verified TLS; the
unverified mode must be chosen deliberately in a profile. The UI marks it
`TLS!`.

**Why:** Telnet sends passwords in clear text. `rustls` is pure Rust with no
OpenSSL dependency, and the `ring` backend builds on Windows and Linux
without extra tools (the default `aws-lc-rs` backend needs CMake/NASM).
Bundled roots behave the same on every machine. This is network plumbing,
not MUD protocol logic, so a library is in line with the spec.

**Not done:** client certificates, certificate pinning (remembering a
self-signed certificate after first use), STARTTLS-style upgrades, and IP
anonymity (use a VPN; a SOCKS5 proxy option could be added later).

---

## D23. The mapper builds its own grid from GMCP `Room.Info`

**Date:** 2026-12-01

**Decision:** `src/mapper/` stores rooms by the server's room number and
lays them out itself: a new room goes one grid step from the previous room
in the direction of the exit taken. Exits are only ever added. Maps are
JSON, one file per `host:port`, saved on a delay and on disconnect/close.
Saved routes ("Locations") live in the same file and store the commands
the player actually sent, not a computed path.

**Why:** Servers like HavenMUD send room numbers and exits but no
coordinates, so the client has to place rooms. Merging exits works around
servers leaving closed doors out. Recording the real commands keeps door
handling (`unlock`, `open`) exact without the mapper having to know each
MUD's door syntax. JSON via `serde_json` (already a dependency) keeps the
file readable and needs no database.

**Cost:** MUDs with overlapping or non-Euclidean areas will put two rooms
on one square; the map panel has to cope (offset or flag them). A huge map
is rewritten whole on each save; fine for thousands of rooms, revisit if
someone maps hundreds of thousands.

---

## D24. Game layout belongs to the profile, the look stays global

**Date:** 2026-12-01

**Decision:** `GameLayout` (side tabs, pop-out windows, hidden bars, bar
colors) lives in each `Profile`, with `quick_connect_layout` for sessions
without one. Font, palette, panel side/corner, input layout and scrollback
stay in `[appearance]`. Settings from v0.5.10 migrate the shared layout to
every profile with a server.

**Why:** Status bars, channels and windows are specific to one game: a
Chat window or a `BLOODPOOL` color from HavenMUD means nothing on another
MUD. How text looks is the player's taste and should not change per game.

**Cost:** Switching tabs between profiles closes one profile's pop-out
windows and opens the other's. A layout cannot be copied between profiles
yet.

---

## D25. Map sync: git as transport, one file per computer

**Date:** 2026-12-02

**Decision:** Maps sync through a git repository the user clones on each
computer, by running the installed `git`. Each computer writes only
`<host>_<port>.<computer>.json`; Muddy merges every computer's file in
memory (`WorldMap::merge`). Local saving is unchanged; sync is added on
top. Location edits and deletes are timestamped for the merge.

**Why:** Two computers editing one JSON file would leave git with merges
it cannot do; separate files make every pull and push conflict-free, and
the merge rules (rooms union, newest location edit, deletes win when
newer) live in tested Rust. The installed git already has the user's
GitHub sign-in, so Muddy stores no credentials. Keeping the local save
means playing never waits on, or breaks with, the network.

**Cost:** Needs git installed and signed in on each computer. Rooms are
never deleted across computers. Clock differences between computers
decide which location edit is newer. Each computer's file holds the whole
merged map, so the repository grows with the number of computers.

---

## D26. Auto-login: passwords in the OS vault, login driven by echo

**Date:** 2026-12-02

**Decision:** Profiles list characters; each character's password is
stored with the `keyring` crate in the operating system's vault (Windows
Credential Manager, the Secret Service on Linux, the macOS Keychain) under
`Muddy` / `host:port/character`, never in `settings.toml`. On connect
Muddy sends the name once the greeting has gone quiet, the password only
when the server then hides echo (`WILL ECHO`), and Enter when it shows
echo again (`WONT ECHO`, password accepted). This supersedes the "not
stored: passwords" note in D18.

**Why:** The settings file is plain text and easy to copy; the OS vault
is encrypted for the user's account and is what browsers and git use.
Tying the password to the server's echo change means it is never sent in
reply to an ordinary prompt, and works on any MUD that masks password
input, without per-MUD prompt patterns.

**Cost:** One more dependency (`keyring`, pure Rust on Linux through the
Secret Service, so a desktop keyring must be running there). MUDs that do
not hide echo for passwords are not logged in automatically (the login
gives up after 15 s and says so). Renaming a character orphans its old
vault entry.

---

## Deferred (decided not to do yet)

- **BINARY** is refused; CHARSET (added in v0.4.0) covers what MUDs need.
- **MCCP v1, MCCP3, ATCP, MSP, NEW-ENVIRON/MNES** are refused for now.
- **MXP media and windows** (images, sounds, frames, `<DEST>`) are not
  supported; their text is still shown.
- **Bold font weight**: egui ships no bold monospace font; bold is shown via
  bright colors. Bundling a bold font is possible later.
- **Non-UTF-8 encodings** (Latin-1, CP437) wait for CHARSET support.
