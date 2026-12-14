# Backend comparison with Decky Vibrance HDR 1.4.0

Each case gives the Python backend of 1.4.0 and the Rust backend the same calls in the same sandbox and compares
their answers, the files they write (bytes and modes, every colour table included), the final gamescope properties
and the `xprop` writes. Run in WSL or Linux, Python 3.14, with DeckyReloaded's `tests/compat/diff.py`:

```sh
git archive 1.4.0 | tar -x -C /tmp/vibrance-1.4.0   # the version in plugin.json set to the Rust build's (2.0.0)
python3.14 diff.py tests/diff/main.json --python /tmp/vibrance-1.4.0 --rust bin/backend-x86_64
```

gamescope is `x11/xprop`, a stand-in that keeps the root properties of `:0` and `:1` in `~/.fake-x11.json` (from the
case's home) and logs each write. `sockets/` stands in for `/tmp/.X11-unix`, and `drm-oled/` (wide gamut, PQ) and
`drm-lcd/` (standard gamut, no HDR) for the kernel's panel EDID in `/sys/class/drm`. Each case waits about 20 s first,
so that both backends finish settling and putting the properties back after start.

- `main`: every method, default and extra arguments, wrong types, refusals, SDR and HDR slider steps with their colour
  tables, a game with its own settings, the game changing, forgetting it, reset, update checks, then unload.
- `standard`: a standard-gamut panel where another program set the SDR look first: the colour table above 200 %, and
  what is put back when SDR is turned off and at unload.
- `external`: an external display, where nothing is written.
- `startup`: calls before gamescope answers, damaged settings with a last good copy that has wrong values.
- `noxprop`: no `xprop` on the PATH.

`checked_at` (the time of the update check) and the name of a `.corrupt-*` copy are left out. Sleep and wake, docking
and gamescope restarts are covered by the Rust tests and on the device.
