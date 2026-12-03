# Muddy — Status Report

**Date:** 2026-12-03
**Current version:** `v0.5.20` (Phase 5 client features, mapper; installers)
**Toolchain verified:** rustc 1.98.1 / cargo 1.98.1 on Windows 11; CI on
Ubuntu and Windows

Progress by phase is listed newest first, followed by the original baseline
report for the starter project (`v0.1.0`). The project specification lives in
[HANDOFF.md](HANDOFF.md); design decisions in [DECISIONS.md](DECISIONS.md).

---

## Progress since baseline

### Installers, smoother side panel dividers (`v0.5.20`)

- **Installers:** `cargo deb` builds a `.deb` for Debian/Ubuntu (binary,
  desktop entry and icon, so Muddy shows in the app launcher) and
  `cargo wix` an `.msi` for Windows (Program Files, Start menu shortcut,
  Add/Remove Programs icon). The icon is egui's default for now. The
  window's app id is `muddy`, matching the desktop entry.
- **Releases:** the Packages workflow builds both on every `v*` tag and
  attaches them to the tag's GitHub release, creating it if needed.
- **Side panel dividers:** sizes are saved only when a divider is let go
  (saving every frame rebuilt every session's aliases and triggers), and
  top/bottom side panels get dividers too, dragged left and right. Widths
  are saved apart from heights; Reset all windows clears both.

### Pop-out windows recover from crashes, resizable side panel sections (`v0.5.19`)

A pop-out window that crashed or hung Muddy was reopened on every start,
so Muddy crashed again before a profile could be picked. Windows recorded
one access violation in a module outside Muddy (most likely the graphics
driver) and two hangs; the exact trigger is not known, so these guard
against any cause.

- **Side panel sections can be resized:** on a left or right side panel
  the lines between stacked sections (Status, Map, Chat, other captures)
  drag up and down; double-click a line for automatic heights. Heights
  are kept per profile as shares of the panel; sections stop at 40 px.

- **Crash-loop breaker:** a `running` marker in the configuration folder
  is written at start and removed on a clean exit. If it is still there
  at the next start (crash, hang and kill, power loss), every open pop-out
  in every profile is docked and its saved place forgotten, and a notice
  says so. Windows already docked keep their places.
- **Reset all windows** (Settings > Input & display > Windows): docks
  every pop-out and forgets every saved place and side panel section
  height, in every profile and quick connect. Reachable before connecting.
  Side tabs, hidden bars and bar colors are preferences and stay.
- **Saved places are checked before use:** NaN, infinite or far-off
  corners (beyond 20000 points, e.g. the -32000 Windows uses for minimized
  windows) let the OS place the window; sizes are clamped to 200x120 up to
  8192 points. Non-finite places are never saved.
- **Panics go to `crash.log`** in the configuration folder, with a
  backtrace, since release builds have no console to print them to. An
  access violation in a driver is not a panic and still leaves no log.
- Not done: moving from the OpenGL (glow) renderer to wgpu, the usual fix
  for multi-window driver crashes on Windows. It is a bigger change.

### Robustness against hostile servers and broken sync (`v0.5.18`)

From a security and robustness review; no features added or removed.

- **MCCP output is capped:** at most 4 MiB decompressed per network read
  and 256 MiB per compressed stream. A server going over (a decompression
  bomb) is disconnected with "the server sent too much compressed data".
- **Server output is queued with a bound:** at most 256 events of up to
  64 KiB (16 MiB). When the GUI falls behind, Muddy stops reading the
  socket until there is room; output is never dropped or reordered. Each
  frame handles up to 256 KiB of output and asks for another frame if more
  is waiting, so a flood cannot freeze the window.
- **Disconnect works when the server stops reading:** a write the server
  is not taking no longer blocks Disconnect or closing the tab; lines typed
  meanwhile are still sent; closing gives up after 2 seconds.
- **Map files:** files over 64 MiB are refused (reported, left untouched);
  coordinate arithmetic is checked, so a corrupt file can no longer crash
  or wrap positions (rooms that would land off the grid are skipped and
  reported); each write uses its own temporary file; merging many new
  rooms no longer slows down with the size of the map.
- **Map sync recovery:** a sync folder left mid-merge, mid-rebase or with
  another git running pauses sync with the exact command to finish or
  cancel; a merge conflict (e.g. two computers with one machine name) is
  explained. Muddy never resets or aborts anything itself. A folder not
  yet following its remote branch (a GitHub repo made with a README) is
  linked, and two computers that both saved before their first sync no
  longer fail with "refusing to merge unrelated histories".
- **Quitting:** closing a tab no longer waits for its map push; quitting
  waits for all pushes together, at most 20 seconds in total. Tabs
  sharing a map push it once.
- Two Muddy windows syncing the same folder are not supported (documented
  in `mapper::sync`).

### Location folders, city directions import (`v0.5.17`)

- Locations are filed in **folders** (e.g. one per city); the same name
  can be in two folders (`Black Forest` from Chester and from Geneva).
  A location's identity is its folder and name (`mapper::location_key`).
  Folders are kept while empty and sync between computers.
- Locations menu: a submenu per folder (Go, Edit, Delete; "Move the N
  unfiled here"; Delete folder when empty), unfiled routes below, and a
  New folder field. The route editor has a Folder choice.
- **Import into a folder:** the folder defaults to the page's city
  (`Keywords: geneva_dirs`); "Start each route with recall" (for your
  hometown's page); and "From recall", the walk from the city's recall to
  where the page's directions begin, read from lines like `(From West
  Gate, [Geneva Recall] 2sw (open west) w)` and put before those routes.
  `Name [City Recall]:` routes start at recall itself; `[Somewhere]`
  routes start there. Without recall, routes are noted "Starts at City
  recall".
- Moving routes between folders (or filing unfiled ones) leaves a dated
  mark for the old key, so another computer's older copy does not come
  back as a duplicate after a sync.
- **Scroll bars easier to grab:** egui's floating bars scaled 2.5x, so
  5 px at rest widening to 25 px under the pointer, with a longer minimum
  handle (as in the D365 app).
- **No more text hop on Enter:** output views follow the bottom
  themselves, setting the exact bottom offset before drawing (the row
  count is known), instead of egui's `stick_to_bottom`, which moved there
  only after drawing and showed every new line one frame late. Rows are
  laid out at the measured height of a drawn row (a label is a fraction of
  a pixel taller than the font's row height, which otherwise left the
  computed bottom a row short). Only scrolling up stops following;
  scrolling back to the bottom resumes it. Checked by the user.

Validation: tests for folders, same names in two folders, filing,
merging folders and the moved-away marks, and city pages (start walk,
recall choice, recall-start and elsewhere routes); all tests pass; clippy
and rustfmt clean. Older Muddy versions ignore folders: update every
computer before it syncs a map with folders.

### Automatic login (`v0.5.16`)

- Profiles have **characters** (Settings > Profiles > Characters): name,
  Set/Change password, Forget, Remove (which also forgets the password).
  A character picker sits next to the profile picker; picking a profile
  selects its first character, or choose "Log in by hand".
- Passwords live in the OS vault (`config::credentials`, `keyring`
  crate): Windows Credential Manager, the Secret Service on Linux, the
  macOS Keychain; filed under `Muddy` / `host:port/character`, never in
  `settings.toml`, logs, route recordings or map sync.
- On connect: the name is sent once the greeting has been quiet for
  0.6 s; the password only when the server then hides echo; Enter when
  it shows echo again (the test server's "Hit Return" after the password). The
  password is never echoed or logged. Stops on "Wrong password" or
  "Illegal name", when you type anything, on disconnect, or after 15 s
  without the next step.

Validation: vault round trip checked against Windows Credential Manager
(save, read, forget a throwaway entry); test for the vault account names;
all tests pass; clippy and rustfmt clean. Logged in to the test server by the user;
not yet built on Linux (CI will).

### Walks can be stopped (`v0.5.15`)

- Click-to-walk, Locations Go and typed speedwalks are sent **one step
  at a time**: the next step goes when the server answers the last (a
  GA/EOR prompt, or GMCP `Char.Vitals`, which the test server sends with every
  prompt), or after 1.5 s without an answer. Unsent steps stay in Muddy.
- A walk stops, dropping the steps not yet sent, on the Map tab's
  **Stop** button (shown with "Walking to X: n of m"), on **Escape**, when
  you **type any command** (e.g. `flee`), on disconnect, and by itself
  when the server says the way is blocked (`mapper::walk_blocked`: "Alas,
  you cannot go that way", "The gate is closed", "too exhausted", "still
  fighting", and the like). The reply is checked before the next step is
  sent, so nothing slips past a block.

Validation: test for the blocking messages; all tests pass; clippy and
rustfmt clean. Not yet tried in the running app. With a MUD prompt
switched off, the test server sends no vitals, so walks fall back to one step per
1.5 s.

### Map sync between computers, map legend (`v0.5.14`)

- **Map sync** (`mapper::sync`) through a git repository cloned on each
  computer (Settings > Input & display > Map sync folder; optional computer name).
  Each computer writes only its own file per server,
  `<host>_<port>.<computer>.json`, so pulls and pushes never conflict.
  Maps are still saved locally as before; sync is on top.
- Pull in the background when a tab connects (other computers' files are
  merged in as soon as they arrive); push when it disconnects, when the
  tab closes or Muddy quits (waits up to 20 s), and on the Map tab's
  **Sync** button (pull, merge, push, with messages).
- `WorldMap::merge`: rooms from another computer are added next to rooms
  both share (so two layouts line up), unconnected ones are moved clear;
  exits and learned doors are combined; empty notes are filled.
  Locations carry save times and deletes/renames leave a timestamped
  mark, so the newest edit wins and deleted routes do not come back.
- Git runs as the installed `git` with the machine's own sign-in, never
  prompting (`GIT_TERMINAL_PROMPT=0`), without console windows on
  Windows, one git command at a time.
- **Legend** on the Map tab: a swatch for every terrain this map has (as
  the server names it) and what the outline, triangles, dots and lines
  mean.

Validation: merge tests (layouts lining up, doors, notes, newest edit,
deletes, renames), sync tests including a real two-clone round trip
through a local bare repository; all tests pass; clippy and rustfmt clean.

### Speedwalks and imported directions (`v0.5.13`)

- New `mapper::speedwalk`: `2s6e3n` style routes (a count repeats the
  next of `n s e w u d`; no diagonals, so `sw` is south then west) and
  `(open south)` commands in parentheses.
- **Typed speedwalks:** a command starting with the speedwalk prefix
  (Settings > Input & display, default `.`) and then a digit, direction or `(` is
  walked: `.2s6e3n`. Aliases can produce them. Sent through the same spam
  guard as map walks. Anything else starting with `.` is sent as typed.
- **Import directions** on the Map tab: paste a directions help page
  (`(5-15) Moonlit Lake - 2s6e3n`, `Name:` then a speedwalk line, `- ...`
  continuation lines). Each route becomes a location starting with
  `recall`, or, when its speedwalk starts with `[Somewhere]`, starting
  there with a "Starts at" note. Level ranges go into the note. Preview
  before importing; routes with a name already taken are kept by default.
- Locations have a **note** (shown on hover in the list, editable in the
  route editor).

Validation: 6 new tests (speedwalk syntax and errors, typed prefix, a
whole directions page); a real directions page imported 23 of 23
routes. All tests pass; clippy and rustfmt clean.

### No console window on Windows (`v0.5.12`)

- Release builds use the Windows GUI subsystem
  (`#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`):
  no console window beside the client, and starting it from a terminal
  does not tie it to that terminal. Debug builds keep the console for
  logs. Linux unaffected. Checked: the release exe's PE header reports
  subsystem 2 (GUI).

### Side tabs (`v0.5.11`)

- Side-panel tabs are toggles: Status, Map and capture panels can show
  at once, stacked (left/right) or side by side (top/bottom), each in a
  fixed share of the panel. The last visible tab cannot be switched off.
  Right-click a tab (or the Pop out button) to pop it out.

### Game layout per profile (`v0.5.11`)

- Side-panel tabs, pop-out windows (Chat, Map: open, place, size, on top),
  hidden status bars and bar colors moved from `[appearance]` into each
  profile (`[profiles.layout]`), so connecting to another MUD starts
  clean. Sessions without a profile use `quick_connect_layout`. Font,
  palette, panel side/corner, input layout and scrollback stay global.
- Old settings migrate on load: the shared layout goes to every profile
  with a server and no layout of its own; quick connect and server-less
  profiles start clean. The old fields are dropped on the next save.
- The View menu and Settings > Input & display edit the layout of the profile of
  the tab you are on.
- Each tab has its own map view (zoom, pan, follow, route name, route
  editor) instead of one shared by every tab. Map data was already per
  server.

- **Alts share one map:** tabs connected to the same server share one map
  in memory (`SharedMap`, found through a per-thread registry of open
  maps), so both characters add rooms, doors and Locations to it and a
  save never drops the other tab's rooms. Where each character stands, and
  its pending door commands, live in a per-tab `mapper::Cursor`; the map
  view shows that tab's character. The output says when a tab joins a map
  another tab has open.

Validation: migration test built from a real v0.5.10 settings file; all
tests pass; clippy and rustfmt clean.

### Mapper, step 1: map store and saved routes (`v0.5.11`)

- New library module `src/mapper/`: every GMCP `Room.Info` is stored by
  room number with name, area, terrain (`environment` or `terrain`) and
  exits. Short directions (`n`, `se`, `u`) are normalized; numbers may
  arrive as strings (IRE/Aardwolf style as well as the test server).
- **Layout as we walk:** a new room is placed one grid step from the room
  we came from, in the exit's direction (`up`/`down` change level). If
  that exit is unknown (closed door), the new room's exit back is used;
  after recall or a portal, a known neighbour; otherwise a new island east
  of the rest. Known rooms never move.
- **Exits are merged, never dropped:** servers leave closed doors out of
  `exits`, so a door seen open once stays on the map.
- **Locations** (data only so far): a named route with the exact commands
  sent (`unlock gate`, `open south`, `south`), plus its start and end room.
  `RouteRecorder` collects commands; same-name routes replace each other.
- One JSON file per server, `<config>/maps/<host>_<port>.json` (keyed by
  server, not profile, because room numbers belong to the server). Written
  30 s after the first unsaved change, on disconnect, and when the tab
  closes or the app quits; through a temporary file. An unreadable map
  file is left untouched and that session maps in memory only.
- On connect, the output says how many rooms are already known.

Validation: 14 new unit tests (placement, merging, teleports, short
directions, routes, save/load, corrupt and newer files); all tests pass;
clippy and rustfmt clean.

### Mapper, step 3: the Map side tab (`v0.5.11`)

- A **Map** tab joins Status and the capture panels in the side panel once
  a room is known; it toggles and stacks like the others (not poppable yet).
- Draws the player's level: rooms as squares colored by terrain (all of
  The test server's terrain names have their own color; other MUDs' names match
  by word, e.g. `jungle` as forest), exit lines, stubs for exits to rooms
  not visited yet, dimmer lines for bent paths. Up/down exits show as
  small triangles, other exits (`in`, portals) as a dot, notes as a yellow
  dot. The player's room has the orange outline.
- **Follow** keeps the player in the middle; dragging pans (and stops
  following), scrolling or `-`/`+` zooms, double-click follows again.
  While not following, `Up`/`Down` change the level shown.
- Hover a room for its name, number, area, terrain, exits and note; rooms
  sharing a square are all listed.
- `examples/demo_server.rs` now has eight rooms to walk (`n`, `e`, `d`...):
  two extra levels, a bent path and several terrains, sent as ROM-style
  `Room.Info`.

- **Locations from the Map tab:** `Record route` keeps every command the
  player sends (after aliases; trigger replies are not recorded) until
  `Save` with a name (Enter works) or `Cancel`. `Locations (n)` lists
  saved routes: `Go` sends the commands (hover shows them), `...` >
  Delete removes one. `Go` refuses to start away from the route's
  starting room unless the route begins with `recall`.

- **Edit a location:** `...` > Edit opens a window with the name and the
  commands one per line. Renaming onto another location's name is refused
  (`WorldMap::update_location`), so an edit never overwrites a different
  route; start and end rooms are kept.
- **Pop the map out:** right-click the Map tab > Pop out, the `Pop out`
  button when it is the only panel showing, or View > Capture windows.
  It uses the same saved window place, size and always-on-top as capture
  windows (`appearance.capture_windows["Map"]`), and shares its view
  (zoom, follow, recording) with the docked tab.

### Mapper, step 4: click to walk, learned doors (`v0.5.11`)

- **Click a room** on the map to walk there by the shortest way over
  rooms already visited (breadth-first search, `WorldMap::path`; exits in
  name order, so a map always gives the same path). The tooltip says how
  many steps, or that there is no known way yet. Unvisited rooms are
  never walked through. Double-click no longer re-centres (it would also
  have walked); use the Follow button.
- **Doors are learned while walking:** `open`, `unlock` and `pick`
  commands (and abbreviations like `op n`, `unl gate`) sent before a move
  are stored on the exit taken, and replayed before that step on later
  walks. A door command naming another direction waits for that step, so
  a burst like `open north;north;open east;east` is split correctly.
  Recall or a portal drops pending door commands.
- When a server left a closed door out of the previous room's exits, the
  exit is learned from the new room's way back.
- Room tooltips list learned doors.
- **Spam guard:** ROM-family servers force `quit` after the same input
  line 25 times in a row (the test server exempts movement; stock ROM does not).
  Walks and Locations send a repeated direction in alternating spellings
  (`north`, `n`, `north`...), which resets the server's count, and refuse
  a route that would still repeat one line `REPEAT_LIMIT` (20) times.

Validation: 6 new mapper tests (paths, unreachable rooms, door learning,
bursts, teleports, command words); all tests pass; clippy and rustfmt
clean. Not yet tried in the running app.

Not yet: editing notes; editing or forgetting a learned door.

Validation: 2 new tests for terrain colors; all tests pass; clippy and
rustfmt clean. Not yet looked at in the running app.

### Word menu, chat capture, pop-out windows (`v0.5.10`)

- **Right-click a word** in the output (or a capture panel): `help <word>`
  into the command line, send it now, copy it, find it in scrollback, or
  **Capture lines like this...**. MXP link menus still take priority.
  Words keep inner `-`, `'`, `_`; surrounding punctuation is dropped;
  wrapped lines are handled.
- **Capture lines like this** guesses a pattern and tag from the line:
  `Gilean OOCs '...'` gives `^\S+ OOCs?\b` / `OOC` (also matches
  `You OOC '...'`); `Bob tells you` gives `tells?` / `TELL`; bracketed
  `[Gossip] ...` gives `^\[Gossip\]`. Live match check; adds a regex
  capture trigger to this profile or to every MUD.
- Triggers have a **capture tag**: captured lines read `[OOC] ...`.
- **Pop out**: any capture panel can open as its own OS window (egui
  viewport) from the tab row or View > Capture windows. Position, size and
  always-on-top are saved in `appearance.capture_windows` and kept after
  docking back, so it reopens where it was. Minimized positions are never
  saved. The title counts unread lines while unfocused.
- Fix: left/right side, bottom corner lost the tab row when a capture
  panel or the details tree filled the height; the body now gets the
  height minus the measured tab row.

Validation: 225 tests pass (word picking, pattern guessing against real
Test-server lines, tag capture, docking keeps place, title counts, settings
round-trip); clippy clean. Released after a click-around in the GUI by
the user; window placement across monitors with different scaling is the
least-tested part.

### Panel corners, hidden bars, Save button, command line options (`v0.5.9`)

- **Panel position** now picks any of 8 corners: left/right side at the top
  or bottom, top/bottom edge at the left or right. Bottom corners are built
  bottom-up so the contents hug the corner and still read top to bottom.
- **Status details** toggle hides the GMCP/MSDP/MSSP tree; when shown it is
  only as tall as it needs to be.
- A gauge's click menu can **hide** it; View > Hidden status bars (and
  Settings) bring them back. Hidden bars are global, by label.
- Settings window has a **Save** button (saves now, shows "Saved" for 2 s,
  or a warning if the write failed); auto-save still runs.
- Command line: **match the output font size** (default on) and **line up
  with the output** instead of running under the side panel (default off).
- Saved as `appearance.side_panel_align`, `show_status_details`,
  `hidden_gauges`, `input_matches_font`, `input_under_output`.

Validation: 214 tests pass (settings round-trip with every new field,
hidden bars filtered, eight distinct corner labels); clippy clean. Seen in
the GUI on a real MUD: left side bottom corner, details hidden, two bars
hidden, the Save row and the new settings rows. The line-up option was not
yet checked there.

### Status panel on any side, gauge colors (`v0.5.8`)

- **Panel position** (View menu and Settings → General): Left, Right
  (default), Top or Bottom. Top/bottom lay the gauges side by side and wrap;
  each side remembers its own size.
- Left- or right-click a gauge for its color menu: 12 mid-tone swatches
  (chosen so the light label text stays readable), a full color picker, and
  Reset to default. Settings → General has **Reset all**.
- Saved in `settings.toml` as `appearance.side_panel_position` and
  `appearance.gauge_colors` (per gauge label, `[r, g, b]`).

Validation: 212 tests pass (settings round-trip with both new fields; user
colors override defaults per gauge); clippy clean. Not yet checked in the GUI.

### TLS connections (`v0.5.7`)

- `src/network/tls.rs`: TLS via `rustls` (ring backend, no native build tools
  needed) and `tokio-rustls`; certificates checked against Mozilla's roots
  (`webpki-roots`); optional "accept any certificate" mode that still checks
  handshake signatures. Host names and IP addresses both work (SNI).
- The connection task runs the same Telnet session over plain TCP or TLS;
  MCCP, GMCP, MSDP and MXP all work inside TLS.
- Errors explain themselves: untrusted (self-signed) certificate, wrong name,
  expired, a plain Telnet port, or no TLS answer within 15 seconds.
- UI: **TLS** checkbox in the connection bar; profiles have **Use TLS** and
  **Accept any certificate**; badge `TLS` (verified) or `TLS!` (unverified);
  the output says "Encrypted: TLS 1.3 …".
- `demo_server -- <port> --tls` serves TLS with a generated self-signed
  certificate.
- Also from v0.5.6: connection failures explain likely causes (firewall or
  proxy, refused, unknown host).

Validation: 211 tests pass, including a local TLS server (accepted
self-signed, rejected in verified mode with the right hint, TLS against a
plain port). Checked in the GUI against the TLS demo server: TLS 1.3, `TLS!`
badge, all protocols and the password prompt working; and Quick connect with
TLS showing the self-signed certificate explanation. Not yet tested against a
real MUD's TLS port (non-standard ports are blocked on the test network).

### Renamed to Muddy (`v0.5.5`)

The client, crate, binary, repository, settings folder and documentation are
now named Muddy (DECISIONS D21). Settings from earlier versions must be moved
to the new folder by hand.

### Phase 5 — client features (`v0.5.0`)

Library (`src/config/`, `src/automation/`, `src/logging.rs`):

- **Settings and profiles** saved as TOML in the platform config folder
  (`%APPDATA%\Muddy`, `~/.config/muddy`; `MUDDY_CONFIG_DIR`
  overrides). Missing fields take defaults; a file that fails to parse is
  moved to `settings.toml.broken` instead of being overwritten. Saved
  automatically about a second after any change, and on exit. Passwords are
  never stored.
- **Aliases**: word aliases (`$1`…`$9`, `$*`, arguments appended when unused)
  and regex aliases (`$0`, groups); nested expansion with loop limits (10
  levels, 100 commands).
- **Command separator** (`;` by default, `\;` for a literal one).
- **History**: Up/Down in the command box, 500 entries, no blanks or repeats.
- **Triggers**: plain-text or regex, optional ignore-case; send commands with
  captures (through aliases), highlight matched text, gag lines, copy lines to
  named capture panels. Trigger sends are rate-limited (20 per 2 s) so a
  trigger loop cannot flood the server.
- **Session logs**: plain-text files in `logs/`, one per session, flushed per
  line; commands are logged as `> command`.

Terminal: gagged lines stay searchable but are not shown; character-range
restyling for highlights; finished-line tracking for triggers/logs; search.

UI (`src/ui/`): session **tabs** (each with its own connection, scrollback,
history, automation, log and panels; unread marker; status dot), profile
picker and "Save as profile" in the connection bar, **Settings window**
(profiles, aliases, triggers per profile or global, input & display),
**scrollback search** (Ctrl+F, Enter/Shift+Enter, highlights, jumps to the
match), **capture panels** in the side panel (trigger captures and GMCP
`Comm.Channel.Text` → "Channels"), Session menu (new tab, logging, find,
clear, close). `muddy host port` uses a matching saved profile.

Safety: while the server hides echo (passwords), input skips aliases and
separators and is never added to history or logs.

Validation: fmt and clippy `-D warnings` clean; **197 tests pass** (settings
round-trip and broken-file handling, alias expansion/loops, separators,
history, triggers incl. captures/highlights/rate limit, log timestamps,
restyle, search, gags). Checked live on Windows against the demo server with
an isolated config: profile from the command line with logging, `k rat` and
`go` aliases, a trigger highlighting and auto-sending `heal`, a gag hiding
odd lines of a flood, a capture panel, history recall, search jumping to and
highlighting matches, a second tab connected in parallel, the Settings window,
auto-save to `settings.toml`, and a log file that contains the commands but not
the password.

Known limitations:

- Command history is per session and not saved between runs.
- Triggers match single lines (no multi-line triggers); no timers, variables
  or scripting yet (Phase 6).
- Capture panels and search are per session; logs are plain text (no colors).

### Phase 4 — MUD protocols (`v0.4.0`)

New `src/protocols/` (payload parsing/building only) and session support:

| Protocol | Support |
|---|---|
| MCCP2 | zlib decompression (miniz_oxide); switches exactly after `IAC SB MCCP2 IAC SE`, also mid-read; stream end returns to plain Telnet; corrupt data closes the connection |
| GMCP | `Core.Hello` + `Core.Supports.Set` on enable; messages parsed to JSON; client can send GMCP (`ConnectionHandle::send_gmcp`) |
| MSDP | `LIST REPORTABLE_VARIABLES`, then `REPORT` for all of them; tables/arrays parsed |
| MSSP | parsed (server name, codebase, players) |
| CHARSET | answers REQUEST with UTF-8, else Latin-1, else rejects |
| MXP | OPEN/SECURE/LOCKED line modes and `ESC[nz` modes; B/I/U/S/C/H/FONT, SEND (clickable, `&text;`, `prompt`, multi-command right-click menu), A (web links, http/https only), BR/SBR, custom `<!ELEMENT>` and `<!ENTITY>`, entities, VERSION/SUPPORT replies; the `IAC SB MXP IAC SE` start marker |

Terminal: text encodings Auto (UTF-8 with Latin-1 fallback, default), UTF-8,
Latin-1, CP437 (View menu; a server CHARSET of Latin-1 switches automatically).

UI: status side panel (gauges for hp/maxhp-style pairs from GMCP and MSDP,
plus a tree of every GMCP package, MSDP variable and MSSP), protocol badges
(MCCP, GMCP, MSDP, MXP, charset) in the top bar, View menu for encoding and
per-protocol switches. `examples/demo_server.rs` now exercises all of the
above; `examples/probe.rs` is a headless compatibility probe.

Fixed: the MTTS value was `9` (ANSI + 256 colors); now `269` (ANSI, UTF-8,
256 colors, truecolor). The client version reported to servers is now taken
from `Cargo.toml` (bumped to 0.4.0).

Validation: fmt and clippy `-D warnings` clean; **166 tests pass**, including
MCCP split at every byte, MCCP + GMCP over real TCP, a corrupt-stream
disconnect, MSDP LIST/REPORT, CHARSET, MXP modes/elements/links. Visually
checked on Windows against the demo server (links, right-click menu, status
panel, gauges updating) and against Achaea. CI's Linux job now also checks
that MCCP, GMCP, MSDP and CHARSET were negotiated with the demo server.

#### Compatibility (headless probe, pre-login screens, 2026-12-01)

| Server | Negotiated | Notes |
|---|---|---|
| Aardwolf (aardmud.org:23) | MCCP2, GMCP, TTYPE, NAWS | ASCII-art banner clean |
| Achaea (achaea.com:23) | MCCP2, GMCP, EOR, MSSP, TTYPE | colors and prompt OK; also checked in the GUI |
| Discworld (discworld.starturtle.net:23) | MCCP2 (1.8x), GMCP, MSSP, MXP, TTYPE, NAWS | answered MXP `<SUPPORT>` |
| Materia Magica (materiamagica.com:23) | MCCP2, GMCP, MSSP, MXP, CHARSET (UTF-8), EOR, SGA, NAWS | |
| BatMUD (batmud.bat.org:23) | none offered | plain text OK |

Found and fixed by probing: the `IAC SB MXP IAC SE` start marker was reported
as unhandled. Not yet tested: MSDP against a real server (none of the probed
servers offer it), MXP links after login, anything on ports other than 23
(blocked on the network used for testing).

Known limitations:

- MCCP v1 (option 85), ATCP (200), MSP (90), NEW-ENVIRON/MNES (39) are
  refused. MCCP3 (client-to-server compression) is not implemented.
- MXP: images, sounds, frames, gauges/stat tags, `<DEST>` windows and
  element `ATT=` attributes are not supported; unknown tags are dropped.
- Settings (encoding, protocols, palette) are not saved between runs yet.

### Phase 3 — terminal engine (`v0.3.0`)

New `src/terminal/` (no GUI dependency):

- `utf8.rs` — incremental UTF-8 decoder; characters split across reads survive
- `parser.rs` — ANSI/ECMA-48 parser: SGR, plus CSI/OSC/DCS recognized and skipped
- `formatting.rs` — `Style`/`Color`: 16, 256 and truecolor (`;` and `:` forms),
  bold, dim, italic, underline, blink, inverse, hidden, strikethrough
- `palette.rs` — color resolution, bold-as-bright, presets (Muddy, xterm)
- `buffer.rs` — styled lines and a 10 000-line scrollback
- `mod.rs` — `Terminal`: line assembly across reads, blank lines kept, tabs,
  backspace, GA/EOR prompts, commands echoed after the prompt, client messages

UI (`src/ui/terminal_view.rs`): styled rendering with terminal-style hard
wrapping at the column count reported via NAWS; only visible rows are laid
out. Text is selectable. View menu: font size, palette, bold-as-bright, clear.
The command box takes keyboard focus whenever nothing else has it.
`muddy <host> [port]` connects on startup. `examples/demo_server.rs` is a
local test MUD (colors, UTF-8, prompts, masked password, a 2000-line flood).

Validation: fmt and clippy `-D warnings` clean; **101 tests pass** (87 unit,
6 Telnet fragmentation, 4 terminal fragmentation/pipeline, 4 mock-server
integration). Checked visually on Windows against the demo server (screenshots
of colors, wrapping, prompts, password masking, flood). CI runs the release
build on Linux under Xvfb connected to the demo server and checks TTYPE and
NAWS were negotiated.

Known limitations:

- Bold is shown as a brighter color only; egui's built-in monospace font has
  no bold weight. Blink is not animated.
- Characters missing from egui's fonts (some emoji) show as a fallback glyph.
- Cursor movement / screen clearing sequences are ignored (log-style display).
- Non-UTF-8 servers (Latin-1/CP437) will show U+FFFD; needs CHARSET/encoding
  selection.
- Search, logging, settings persistence: later phases.

### Phase 1 wrap-up + Phase 2 Telnet engine (`v0.2.0`)

Validation: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`
clean; **49 tests pass** (39 unit, 6 fragmentation, 4 mock-server
integration); GUI launches on Windows and under Xvfb on Linux (CI).

| Baseline item | Status |
|---|---|
| 4. Negotiation loop protection | **Fixed** — RFC 1143 Q method ([DECISIONS D4](DECISIONS.md)) |
| 5. Repeated Connect while connecting | **Fixed** — Connecting state with Cancel button |
| 6. Subnegotiation payloads discarded | **Fixed** — parsed, TTYPE handled, others passed through as events |
| 7. GA / EOR swallowed | **Fixed** — emitted as `Prompt` events, used by the terminal (v0.3.0) |
| 8. No outgoing encoder | **Fixed** — `telnet/encoder.rs`, all output IAC-escaped |
| 9. CR NUL handling | **Fixed** |
| 10. TTYPE, NAWS, ECHO, SGA | **Done** — EOR too; ECHO masks the input box |
| 12. Untyped decoder output | **Fixed** — typed `TelnetEvent`s |
| 13. Telnet inside `network/` | **Fixed** — `src/telnet/`, no I/O, library crate |
| 16. 50 ms repaint polling | **Fixed** — network task wakes the UI via a callback |
| 18. Unused `anyhow`, no `rust-version`, no CI | **Fixed** — removed, `1.88`, GitHub Actions |
| 1–3. Line splitting, UTF-8 across reads, blank lines | **Fixed** in v0.3.0 |
| 11. ANSI shown raw | **Fixed** in v0.3.0 |
| 14. Network sends `String` | **Fixed** in v0.3.0 — sends bytes |
| 17. One label per line render | **Fixed** in v0.3.0 — visible rows only |
| 10. CHARSET, MCCP, GMCP, MSDP, MXP | **Done** in v0.4.0 (BINARY still refused) |
| 15. Unbounded channels | Open — accepted for now |

Other changes: blank command lines are now sent (MUDs use them for "press
return"); the command box keeps focus after Enter; Enter in Host/Port connects;
`TCP_NODELAY` is set.

### Next

1. Play-test after login on a GMCP MUD (Achaea/Aardwolf) and an MXP MUD
   (Discworld/Materia Magica); find an MSDP server to test against.
2. Phase 6: Lua scripting (mlua) with trigger/alias/GMCP event hooks,
   timers and variables.
3. Phase 7: release builds, installers/packages for Windows and Linux
   (started in `v0.5.20`: `.deb` and `.msi` on tagged releases).

---

# Baseline report (v0.1.0)

## 1. Project structure

```text
muddy/
├── Cargo.toml            package + 5 dependencies (edition 2024)
├── Cargo.lock            generated on first build, committed (binary crate)
├── README.md
├── src/
│   ├── main.rs           (40 lines)  tracing init, Tokio runtime thread, eframe launch
│   ├── network/
│   │   ├── mod.rs        (112 lines) connect(), NetworkEvent, ConnectionHandle
│   │   └── telnet.rs     (98 lines)  TelnetDecoder state machine + 3 tests
│   └── ui/
│       └── mod.rs        (174 lines) MuddyApp: connection bar, output, input
├── docs/
│   ├── HANDOFF.md        project specification from the previous agent
│   └── STATUS.md         this file
├── LICENSE               MIT (added at import; Cargo.toml already declared MIT)
└── .gitattributes        normalizes line endings to LF across Windows/Linux
```

About 420 lines of Rust in total (after `cargo fmt`). Compared with the target layout in the
handoff spec, the `telnet/`, `protocols/`, `terminal/`, `config/`,
`scripting/` modules and the `tests/` directory do not exist yet.

### Dependencies

| Crate | Version | Used for |
|---|---|---|
| eframe | 0.33 (0.33.3 resolved) | GUI |
| tokio | 1 (1.54.1 resolved) | async TCP, channels, timeout |
| tracing / tracing-subscriber | 0.1 / 0.3 | logging (`RUST_LOG`) |
| anyhow | 1 | **declared but unused** |

Serde, TOML, regex and tokio-util from the spec are not yet added (nothing
needs them yet).

## 2. Validation results

| Check | Result |
|---|---|
| `cargo fmt --check` | **Failed** on import (9 diffs, style only). Fixed by running `cargo fmt` before the initial commit. |
| `cargo check` | Pass, no warnings |
| `cargo test` | Pass — 3/3 (`passes_plain_text`, `refuses_server_option_request`, `handles_escaped_iac`) |
| `cargo clippy --all-targets` | Pass, no warnings |
| `cargo clippy -- -W clippy::pedantic` | 3 minor warnings (2 identical match arms, 1 needless pass-by-value) |
| Run against a live MUD | Not yet done |
| Linux build | Not yet done |

## 3. What works today

- **Threading model is sound.** Tokio runs on a dedicated `muddy-runtime`
  thread; eframe owns the main thread. The UI never touches sockets — it talks
  to the network task through two `mpsc` channels. This matches the spec's
  "GUI must not perform socket operations" rule.
- **Connection lifecycle (basic).** 15 s connect timeout, read/write loop with
  `tokio::select!`, clean shutdown when the remote closes or when the UI drops
  its `ConnectionHandle` (dropping the sender ends the task, so Disconnect does
  in fact close the socket).
- **Telnet decoder is already incremental.** `TelnetDecoder` keeps its `State`
  between `process()` calls, so commands split across TCP reads are handled.
  States: `Data`, `Iac`, `Option(cmd)`, `Subnegotiation`, `SubnegotiationIac`.
- **Conservative negotiation.** Every `WILL x` gets `DONT x`, every `DO x`
  gets `WONT x`; `WONT`/`DONT` are ignored. `IAC IAC` decodes to a literal 0xFF.
- **UI.** Host/port bar, Connect/Disconnect, status label, monospace output with
  stick-to-bottom scroll, command line with Enter-to-send, 5000-line scrollback.

## 4. Defects and gaps found

Ordered roughly by how soon they will bite.

### Correctness bugs

1. **Lines broken at TCP read boundaries.** `ui::append_text` treats every
   chunk as complete lines. If the server sends `"You see a dr"` and then
   `"agon.\r\n"` in two reads, the scrollback shows two lines. Needs a
   pending-partial-line buffer (belongs in the future terminal engine, not the UI).
2. **UTF-8 split across reads becomes `�`.** `network` calls
   `String::from_utf8_lossy` on each chunk independently. A multi-byte
   character split across two reads is corrupted. Needs an incremental UTF-8
   decoder that holds back an incomplete trailing sequence.
3. **Blank lines are dropped** (`if !line.is_empty()`), which loses deliberate
   spacing in room descriptions and ASCII art.
4. **No negotiation loop protection.** The decoder replies to every
   `WILL`/`DO`, even repeats. A misbehaving server can create a reply loop.
   Needs per-option state (RFC 1143 "Q method").
5. **Repeated Connect while connecting.** `connected` stays `false` until the
   `Connected` event, so the Connect button remains active and a second click
   starts a second connection (the first is orphaned). Needs a `Connecting` state.

### Protocol gaps (expected at this stage)

6. Subnegotiation payloads are discarded; nothing parses `SB … SE`.
7. `IAC GA` / `IAC EOR` are swallowed silently — these are how MUDs mark
   prompts, so prompt detection is impossible today.
8. No outgoing encoder: `send_line` writes raw bytes without IAC escaping.
   (Harmless for valid UTF-8, which never contains 0xFF, but must go through an
   encoder once binary/charset options exist.)
9. CR NUL / bare CR handling (RFC 854) is not implemented.
10. No TTYPE, NAWS, ECHO (password masking), SGA, CHARSET, MCCP, GMCP, MSDP, MXP.
11. ANSI escape sequences are shown as raw text.

### Architecture / maintainability

12. `TelnetDecoder::process` returns `(Vec<u8>, Vec<Vec<u8>>)` — text and raw
    reply bytes. It should emit typed events (`Data`, `Command`, `Negotiate`,
    `Subnegotiation`, `GoAhead`) and let a separate negotiation layer decide
    replies. This is the main refactor for Phase 2.
13. Telnet lives under `network/`; the spec puts it in its own `telnet/` module,
    independent of Tokio so it can be unit-tested with plain byte slices.
14. Network events carry `String`, which forces decoding in the network task.
    Better: send decoded bytes/terminal events and let the terminal engine own
    text decoding.
15. Channels are unbounded in both directions — no backpressure if the UI stalls.
16. UI polls every 50 ms via `request_repaint_after`; the network task could
    instead call `ctx.request_repaint()` when an event arrives.
17. Output renders one `Label` per line for all 5000 lines every frame; use
    `ScrollArea::show_rows` to render only visible rows.
18. `anyhow` is unused; there is no `rust-version` in Cargo.toml (edition 2024
    needs ≥ 1.85); no CI.

## 5. Recommended next tasks

**Phase 1 wrap-up (small, do first)**

1. Add a `Connecting` state and disable Connect while it is set.
2. Add `rust-version = "1.85"` and remove `anyhow` (or start using it).
3. Add GitHub Actions CI: fmt, clippy, test on `windows-latest` and `ubuntu-latest`.
4. Build and run once on Linux to confirm eframe system dependencies.

**Phase 2 — Telnet engine**

5. Move the decoder to `src/telnet/` with no Tokio dependency.
6. Redesign the decoder to emit typed `TelnetEvent`s, keeping the explicit
   state machine (Data, Iac, Negotiate, Subnegotiation, SubnegotiationIac).
   Buffer SB payloads with a size cap.
7. Add `telnet/negotiation.rs` implementing RFC 1143 per-option state and a
   policy table for which options we accept.
8. Add `telnet/encoder.rs` for outgoing data (IAC doubling, CR LF) and commands.
9. Implement SGA, ECHO (mask input), TTYPE, NAWS.
10. Tests: every command, split at every byte offset, multiple commands per
    chunk, incomplete/oversized SB, invalid sequences, negotiation loops.

**Phase 3 entry point**

11. Fix bugs 1–3 by introducing `terminal/` with an incremental UTF-8 decoder
    and a line buffer that tracks the in-progress line, before adding ANSI.
