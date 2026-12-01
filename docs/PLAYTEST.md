# Play-test checklist (v0.5.0)

A checklist for testing MUDforge on real MUDs after logging in. Tick what
works and note what doesn't. For anything odd, a session log (Session →
Start logging) and a debug run help a lot:

```powershell
$env:RUST_LOG="debug"; cargo run --release -- achaea.com 23
```

Suggested servers (all on port 23): **Achaea** `achaea.com` (GMCP, MCCP,
EOR prompts), **Aardwolf** `aardmud.org` (GMCP, MCCP, lots of color),
**Discworld** `discworld.starturtle.net` (MXP, GMCP), **Materia Magica**
`materiamagica.com` (MXP, CHARSET). Each lets you create a free character.

## 1. Connecting and profiles

- [ ] Save a server with **Save as profile**; it appears in the profile picker
- [ ] Restart the app; the profile is still there (settings were saved)
- [ ] `cargo run --release -- <host> 23` opens the tab under the profile name
- [ ] Disconnect / reconnect works; the protocol badges (MCCP, GMCP, MXP…) show
- [ ] Password prompt hides your typing (🔒) and the password is not in
      Up-arrow history or the log file

## 2. Reading the game

- [ ] Colors look right (compare with the game's own color test, if any)
- [ ] Room descriptions wrap sensibly when you resize the window
      (the server is told the new width)
- [ ] Prompts appear on their own line and your command shows after them
- [ ] Accented letters / box drawing look right (try View → Text encoding)
- [ ] Fast output (combat, `who` lists) stays smooth; scrolling up holds
      position, scrolling to the bottom follows new text again

## 3. Status panel (GMCP / MSDP)

- [ ] HP / mana / moves gauges appear and update in combat
- [ ] The Status tab tree shows room info, character data
- [ ] Channel messages appear in the **Channels** side tab (Achaea sends
      these over GMCP)

## 4. MXP (Discworld, Materia Magica)

- [ ] Underlined links: left click sends the command, right click shows a menu
- [ ] No stray `<tags>` or `&entities;` in the text

## 5. Aliases (Settings → Aliases)

- [ ] Word alias, e.g. `k` → `kill $*`; `k rat` sends `kill rat`
- [ ] Multi-command alias, e.g. `gg` → `get all from corpse;sacrifice corpse`
- [ ] Profile-only alias works on that server and not on others
- [ ] `;` in the command box sends several commands; `\;` sends a literal `;`

## 6. Triggers (Settings → Triggers)

- [ ] Highlight: pattern = your character name, text color `gold`
- [ ] Capture: regex `^(\w+) tells you` → copy to panel `Tells`; tells
      appear in a **Tells** side tab
- [ ] Auto-send: e.g. `You are hungry` → send `eat bread` (pick something
      harmless and allowed by the game's rules on automation)
- [ ] Gag: hide a spammy line; it disappears from the output (still in the log)
- [ ] A trigger that would loop is stopped with a "Trigger flood" message

## 7. Everything else

- [ ] Two tabs on two different MUDs at once; the inactive tab's title turns
      bold when it gets output
- [ ] Ctrl+F finds text, Enter / Shift+Enter move between matches, Esc closes
- [ ] Up/Down history; history is per tab
- [ ] Session log file appears in the `logs` folder next to `settings.toml`
- [ ] Same checks on Linux (same `settings.toml` format; copy it over if you
      want your profiles there)

## Notes

Write findings here or in an issue: what you did, what you expected, what
happened, and the server.
