# Backend comparison with Decky Vibrance HDR 1.4.0

Each case gives the Python backend of 1.4.0 and the Rust backend the same calls in the same sandbox and compares
their answers, the files they write (bytes and modes, every colour table included), the final gamescope properties
and the `xprop` writes. Run in WSL or Linux, Python 3.14, with `tools/compare/diff.py` of a
DeckyKit-RS checkout next to this repository:

```sh
git archive 1.4.0 | tar -x -C /tmp/vibrance-1.4.0   # the version in plugin.json set to the Rust build's (2.0.0)
python3.14 ../DeckyKit-RS/tools/compare/diff.py tests/diff/main.json --python /tmp/vibrance-1.4.0 --rust bin/backend-x86_64
```

gamescope is `x11/xprop`, a stand-in that keeps the root properties of `:0` and `:1` in `~/.fake-x11.json` (from the
case's home) and logs each write. `sockets/` stands in for `/tmp/.X11-unix`, and `drm-oled/` (wide gamut, PQ) and
`drm-lcd/` (standard gamut, no HDR) for the kernel's panel EDID in `/sys/class/drm`. `main`, `saved`, `standard`
and `external` wait about 20 s first, so that both backends finish settling and putting the properties back after start.

- `main`: every method, with and without the optional arguments, refusals, SDR and HDR slider steps with their colour
  tables, a game with its own settings, the game changing, forgetting it, reset, update checks, then unload. Arguments
  of a wrong type or number are in the Rust tests: the answers differ on purpose.
- `saved`: a settings.json written by hand: `2` and `13e-1`, values out of range, missing fields, keys the plugin does
  not know, damaged games; then a slider step and three game changes.
- `standard`: a standard-gamut panel where another program set the SDR look first: the colour table above 200 %, and
  what is put back when SDR is turned off and at unload.
- `external`: an external display, where nothing is written.
- `startup`: calls before gamescope answers, damaged settings with a last good copy that has wrong values.
- `noxprop`: no `xprop` on the PATH.

`checked_at` (the time of the update check) and the name of a `.corrupt-*` copy are left out. Sleep and wake, docking
and gamescope restarts are covered by the Rust tests (`backend/src/control/scenarios.rs`) and on the device.

Differences that are not a fault:

- Beside its SDR value the plugin sets a mark of its own, `DECKY_VIBRANCE_HDR_SDR`, which 1.4.0 does not have. The
  stand-in leaves it out of the logged writes, and it is gone after unload.
- `standard` sometimes reports one SDR write more on one side, with the same value as the next: the monitor's check
  (every 4 s) came between a slider step and its own write 50 ms later. Both backends do this; run the case again.
- The slider timings differ on purpose: a colour table is built 0.2 s after the last step (1.4.0: 0.25 s), settings are
  saved 0.2 s after it (1.4.0: 0.05 s). The steps wait longer than either.
- A call with arguments of a wrong type or a wrong number of them, which the panel never sends, gets `Unexpected error.
  Details are in the Decky log.` without a state. 1.4.0 refused wrong types with the state (`enabled must be a boolean`,
  `saturation must be a finite number`), took a number as a game's name for no name, and its answer to a wrong number, as
  to every unexpected error, also named the Python exception.
- Keys the plugin does not know in a game's own settings stay in settings.json, after the known ones, until the game is
  forgotten; 1.4.0 dropped them at the first save. `saved` therefore differs in `note` of game `42`, and only there.
- The notice of damaged settings ends with the first change made in the panel; in 1.4.0 it stayed until a reload.
  `startup` therefore differs in `settings_notice` after its first change.
- The conflict warning and the errors of a colour table are in plainer words than in 1.4.0, and those errors give the
  reason. So are the reasons the plugin is not ready (`reason`, in `startup` and `noxprop`), the error of a failed SDR
  write and the refusal of a change before the settings have loaded.
- The setters and `reset` also take the settings the change is meant for (`""` or an app id) and refuse it once others
  are in use. The calls here leave that out, as 1.4.0 does not take it.
- The ASCII separators U+001C to U+001F in a game's name stay as they are; 1.4.0 took them for spaces. None was found
  among the names of a Steam library.
