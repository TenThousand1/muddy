# Muddy

A cross-platform Rust Telnet/MUD client, starting with Windows and Linux.

## Current state

- eframe/egui desktop shell; Tokio networking on its own thread
- Connection lifecycle: connecting / connected / disconnected, cancel, timeout
- Telnet engine written from scratch (`src/telnet/`):
  - incremental decoder that is independent of TCP read boundaries
  - RFC 1143 option negotiation (no negotiation loops)
  - ECHO (password masking), SGA, EOR/GA prompt markers,
    TERMINAL-TYPE (MTTS cycling) and NAWS (window size follows the output area)
- Terminal engine written from scratch (`src/terminal/`):
  - incremental UTF-8 and ANSI parsing, independent of read boundaries
  - 16 / 256 / truecolor, bold-as-bright, dim, italic, underline,
    strikethrough, inverse, hidden
  - line assembly, prompts (GA/EOR) with your command echoed after them
- TLS (encrypted) connections for MUDs that offer a TLS port
- MUD protocols (`src/protocols/`): MCCP2 compression, GMCP, MSDP, MSSP,
  CHARSET, and MXP (styles, clickable `SEND`/web links, custom elements)
- Text encodings: UTF-8 with automatic Latin-1 fallback, Latin-1, CP437
- Styled output with terminal-style wrapping, 10 000-line scrollback,
  selectable text; View menu for font size, color palette, encoding and
  protocol switches
- Status panel with HP/mana-style gauges and a browser for all GMCP/MSDP/MSSP
  data, docked in any corner of the window; click a gauge to change its color
  or hide it; the data browser can be hidden; protocol badges in the top bar
- Several sessions at once in tabs; connection profiles; settings saved
  automatically
- Automatic login: characters per profile, passwords in the system's own
  password vault (Windows Credential Manager, Linux keyring), never in the
  settings file; name, password and Enter are sent as the server asks
- Aliases (word and regex), triggers (send, highlight, gag, capture to a
  panel with a `[TAG]`), `;` command separator, command history (Up/Down)
- Right-click any word in the output: `help <word>`, copy, find, or
  "Capture lines like this..." to collect a chat channel without writing
  the pattern yourself
- Capture panels (e.g. Chat) can pop out into their own window, for a
  second monitor; they remember their place, can stay on top, and count
  unread lines
- Side-panel tabs are toggles: Status, Map and capture panels can show
  stacked at once
- Automatic mapper (`src/mapper/`) from GMCP `Room.Info`: a Map tab that
  lays rooms out as you walk (terrain colors, up/down levels, your room
  outlined), pops out to its own window, and walks to any clicked room by
  the shortest known way, replaying door commands it learned. Repeated
  directions alternate spellings so servers' spam guards never trip. One
  map per server, shared by tabs on it (alts)
- Locations: record the commands of a walk (doors included), save it by
  name, edit it, and walk it again with one click; or import a whole MUD
  directions help page (`(5-15) Moonlit Lake - 2s6e3n`) as locations
- Speedwalks: type `.2s6e3n` to walk south twice, east six times, north
  three times (`(open south)` sends a command on the way)
- Map sync between your computers through a git repository (e.g. a
  private GitHub repo): set Settings > Input & display > Map sync folder to its
  clone on each computer; maps pull on connect and push on disconnect,
  quit or the Map tab's Sync button, without conflicts. A map legend shows
  what each terrain color and mark means
- Side tabs, pop-out windows and status bars are saved per profile, so
  another MUD starts clean
- Scrollback search (Ctrl+F) and per-session log files
- Command input with Enter-to-send; typing always goes to the command line
- Unit, fragmentation, pipeline and mock-server integration tests

See [docs/STATUS.md](docs/STATUS.md) for what is not done yet.

## Layout

```text
src/
├── lib.rs          library crate: everything testable without the GUI
├── main.rs         desktop app entry point
├── config/         settings and connection profiles (TOML)
├── automation/     aliases, triggers, history, input splitting
├── logging.rs      session log files
├── telnet/         protocol engine (no I/O): decoder, encoder, negotiation, session
├── protocols/      MCCP, GMCP, MSDP/MSSP, CHARSET, MXP parsing
├── terminal/       encodings, ANSI parser, MXP state, styles, palette, scrollback
├── network/        Tokio connection task, talks to the app through channels
└── ui/             egui app: tabs (session.rs), terminal_view.rs,
                    status_panel.rs, settings_window.rs
tests/
├── telnet_tests.rs       Telnet fragmentation (every split point, every chunk size)
├── terminal_tests.rs     terminal fragmentation and Telnet-to-terminal pipeline
└── integration_tests.rs  real TCP against a local mock server
examples/
├── demo_server.rs        local test MUD exercising every supported protocol
└── probe.rs              headless compatibility probe for real servers
```

## Documentation

- [docs/HANDOFF.md](docs/HANDOFF.md) — project vision, requirements, architecture and roadmap
- [docs/STATUS.md](docs/STATUS.md) — current status, known defects and next tasks
- [docs/DECISIONS.md](docs/DECISIONS.md) — architectural decision log
- [docs/PLAYTEST.md](docs/PLAYTEST.md) — checklist for testing on real MUDs

## Build

Requires Rust 1.88 or newer.

```sh
cargo run --release                    # start the client
cargo run --release -- aardmud.org 23  # start and connect (port defaults to 23)
cargo test
```

Set `RUST_LOG=debug` to see Telnet negotiation in the log.

To install it as a command (`muddy`), build once with
`cargo install --path . --locked`; run the same line again after pulling
to update. On Windows, release builds are a GUI app: no console window,
and `muddy` returns the terminal at once. Debug builds (`cargo run`) keep a
console for log messages; release builds on Windows do not show logs.

### Installers

- **Debian/Ubuntu (.deb):** `cargo install cargo-deb`, then `cargo deb`
  builds `target/debian/muddy_<version>-1_amd64.deb`. Install it with
  `sudo apt install ./target/debian/muddy_<version>-1_amd64.deb`; Muddy
  then shows in the app launcher.
- **Windows (.msi):** needs WiX Toolset 3 and `cargo install cargo-wix`;
  `cargo wix` builds `target\wix\muddy-<version>-x86_64.msi`, which adds a
  Start menu entry. The installer is defined in `wix/main.wxs`.

The Packages workflow builds both on every `v*` tag (or by hand from the
Actions tab) and attaches them to the run. On a tag it also attaches them
to that tag's GitHub release, creating the release (notes from the tagged
commit's message) if there is none yet. Packaging files (desktop entry,
icons) are in `packaging/`; the icon is egui's default for now.

### Settings, profiles, aliases and triggers

Open **Settings** in the menu bar. Settings are saved automatically to
`%APPDATA%\Muddy\settings.toml` on Windows or
`~/.config/muddy/settings.toml` on Linux (set `MUDDY_CONFIG_DIR` to use
another folder). The file is plain TOML and can be edited by hand. Session
logs go to the `logs` folder next to it.

| Example | Kind | Effect |
|---|---|---|
| `k` → `kill $*` | word alias | `k rat` sends `kill rat` |
| `^tt (\w+) (.*)$` → `tell $1 $2` | regex alias | `tt bob hi` sends `tell bob hi` |
| `go` → `north;east;look` | word alias | sends three commands |
| `You are hungry` → send `eat bread` | trigger | eats automatically |
| `^(\w+) tells you` → capture `Tells`, highlight `gold` | regex trigger | copies tells to a side panel |

Keys: **Enter** send, **Up/Down** history, **Ctrl+F** find in scrollback
(Enter: older match, Shift+Enter: newer, Esc: close).

### Encrypted connections (TLS)

Plain Telnet sends everything, including your password, as readable text.
If a MUD offers a TLS port (check its website; it is usually a different port
number), tick **TLS** next to the port, or **Use TLS** in the profile.

- Certificates are checked against the same trusted authorities browsers use.
- Many MUDs use self-signed certificates. For those, tick **Accept any
  certificate** in the profile: still encrypted, but the server's identity is
  not verified. The top bar then shows `TLS!` instead of `TLS`.
- To hide your IP address from a game, use a VPN; the client itself cannot.

Try it locally: `cargo run --example demo_server -- 4443 --tls`, then a
profile for `localhost:4443` with TLS and "Accept any certificate" ticked.

### Try it without a real MUD

```sh
cargo run --example demo_server        # terminal 1: test MUD on 127.0.0.1:4000
cargo run --release -- localhost 4000  # terminal 2
```

It negotiates every supported protocol (MCCP, GMCP, MSDP, MSSP, CHARSET,
MXP), shows a color/UTF-8 test card, a masked password prompt, clickable MXP
exits and items, and live HP gauges. Commands: `look`, `mxp`, `latin1`,
`hit`, `heal`, `colors`, `long`, `spam`, `quit`.

### Check a server's compatibility

```sh
cargo run --example probe -- discworld.starturtle.net 23
```

Connects without logging in, then prints the negotiated protocols, GMCP
packages, MSSP info and the first screen of text.

On Linux, eframe needs the X11/Wayland development packages. On Debian/Ubuntu:

```sh
sudo apt-get install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxkbcommon-dev libwayland-dev libgl1-mesa-dev
```

CI (GitHub Actions) runs rustfmt, clippy and the tests on Windows and Linux,
and runs the release build on Linux under Xvfb connected to the demo server.

## Current limitations

Bold text is shown as a brighter color (no bold font weight yet); cursor
movement sequences are ignored; MXP images/sounds/frames are not supported;
command history is not kept between runs. Scripting (Lua) is planned for
Phase 6.
