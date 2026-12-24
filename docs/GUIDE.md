# DeckyVibranceHDR guide

Everything that does not fit in the [README](../README.md). New here? Start with [Installation](../README.md#installation) and [Quick start](../README.md#quick-start).

**Use it:** [Every control](#using-deckyvibrancehdr) · [Troubleshooting](#troubleshooting) · [Updates](#updates)<br>
**Go deeper:** [What was tested](#what-was-tested) · [How it works](#how-it-works) · [Development](#development) · [Credits](#credits)

## Using DeckyVibranceHDR

<a href="screenshots/main.png"><img src="screenshots/main.png" alt="SDR and HDR saturation with a switch and a slider for each" width="360"></a>

Decky Vibrance HDR changes color saturation on the built-in screen through
[gamescope](https://github.com/ValveSoftware/gamescope). SDR and HDR have separate
saved choices. Enabled settings continue working while the Quick Access Menu is closed.

| Control | What it does |
|---|---|
| **SDR saturation** | Adjusts the Steam interface and games not running in HDR, from 100–300% |
| **HDR saturation** | Adjusts games running in HDR, from 100–150%; shown when the panel is not known to lack HDR support |
| **Enabled** | Turns each effect on or off independently and releases its display adjustment when switched off |
| **Own settings for &lt;game&gt;** | Shown under **This game** while a game runs: gives it its own SDR and HDR settings, applied when it starts; your everyday settings return when it ends |
| **Games with their own settings** | Lists those games; **Forget** deletes a game's own settings |
| **Back to defaults** | Switches both effects off and returns both sliders to 100% (while a game's own settings are in use, only that game's). Other games with their own settings keep them |
| **About** | Version, author and license; its **Updates** section checks for a release and downloads its installable ZIP, and keeps progress and results when the menu is reopened |

The menu explains clipping limits and failed changes. Background checks reapply
enabled settings after detected gamescope/session recovery. Adjustments pause while
an external display is active and return when the built-in screen is active again.

### Supported screens

| Requirement | Details |
|---|---|
| Environment | SteamOS or a compatible gamescope-based Game Mode, driving the built-in screen |
| Plugin loader | The newest stable [Decky Loader](https://decky.xyz) |
| Display interfaces | gamescope's color controls and `xprop`; panel metadata determines the SDR mapping and HDR availability |
| Privileges | Runs as the normal user; no root flag is required |

The plugin chooses its display mapping from the panel's EDID rather than the device
name, the same source gamescope uses for most panels (an EDID without color data is
read as Rec.709, as gamescope does). It takes the EDID gamescope publishes, or,
when a session does not publish one, the built-in eDP/DSI/LVDS panel's EDID from the
kernel. A few devices ship a gamescope display script with its own color data
(Steam Deck LCD, Zotac Zone, OXP F1 and GPD Win 4 at the time of writing). 100%
is neutral there too, but where the script and the EDID disagree about the
gamut, steps above 100% can be stronger or weaker than on other devices. It does
not enable HDR in a game or apply its built-in-screen settings to an external
monitor.

### SDR saturation

SDR affects the Steam interface and games that are not using HDR. **100%** adds no
saturation boost from this plugin (it hands gamescope its own default value);
larger values make colors more saturated.
These percentages are adjustment levels, not a measurement of the panel's gamut.

The current build provides **100–300%**. The useful range depends on the panel:
wide-gamut screens show a clipping warning above **200%**, while standard-gamut
screens using the additional color table warn above **260%**. Beyond the warning,
saturated colors can lose detail. Use the message beside the slider as your guide.

While the additional color table is in use, **Last applied** under **Now** shows
the slider value of the last table handed to gamescope.

### HDR saturation

HDR affects only content already running in HDR. The range is **100–150%**, with a
clipping warning above **130%**. It does not turn an SDR game into an HDR game.

Above 100%, the plugin builds a color lookup table (LUT) for gamescope. **Now** is
your requested value; **Last applied** is the last value successfully handed to
gamescope. They can differ while building or retrying. This status confirms the
handoff, not a physical measurement of the game's image. Build time varies with
the device and workload.

The section is hidden when complete panel information says HDR/PQ is unsupported.
If panel information is unavailable, or only the kernel's copy of the panel's
EDID could be read (a gamescope display script may add HDR on top of it), the
control may remain visible; its presence
alone is not proof that the game or screen is displaying HDR.

### Settings for one game

While a game runs, turn on **Own settings for &lt;game&gt;** under **This game**. The game gets its own SDR and HDR
settings, starting from the ones on screen. They apply when the game starts, and your everyday settings come back when
it ends. **Games with their own settings** lists them; **Forget** deletes a game's own settings.

### Turning effects off and resetting

Turning **Enabled** off releases that effect and restores its captured display
setting. A newer color table supplied by another tool is preserved. If SDR was
already enabled at startup and its earlier baseline is unknown, it returns to
gamescope's native-gamut default. So does an SDR value that a crashed plugin left
on screen, at the next start with SDR off or on an external display.

**Back to defaults** switches both effects off and sets both sliders to 100%;
while a game's own settings are in use, only those are reset. Other games with their
own settings always keep them. It also cancels older changes that have not yet been sent. Restoration failures
stay visible and are retried while the plugin is running.

### Status and recovery

The slider shows your latest selection immediately. Applying it can take longer, especially when a color table is
being built. The menu shows **Preparing the colors…** while that work is running. Recent edits are grouped so an older
selection does not keep delaying the one you want.

**Waiting for backend** means a change has not been answered yet; it usually clears
on its own. **Backend unavailable** describes a connection problem; **Plugin not ready** shows
why startup cannot finish. **Could not load settings** keeps controls paused and
preserves the saved file while it cannot be read; a file that reads but is not
valid settings is kept as `settings.json.corrupt-<time>` and the plugin goes back
to the last good copy (**Settings restored**), or to defaults when there is none
(**Settings reset**); the notice names the kept file until you change a setting or the plugin
next loads, and the log keeps it. **Settings not saved** means the latest choices could not
be written to disk. **Could not apply the setting** reports SDR/HDR display errors
separately.

Let an operation finish before judging the image. If a request is still waiting
for Decky, reopening the panel keeps that request's place rather than sending a
second copy. While the panel is open it asks the backend again every second when
work is running or something is wrong, and every 3 seconds otherwise, so
a notice clears by itself once the backend answers.

### About

<a href="screenshots/about.png"><img src="screenshots/about.png" alt="About: version, author, Rayek's store and updates" width="360"></a>

**About** shows the version, author and license, and checks for [updates](#updates).

**Use Rayek's store** sets Decky's store channel to Rayek's store (`https://decky.rayek.workers.dev`)
after you confirm, so Decky's **Store** tab lists Rayek's plugins and offers their updates. Plugins from
the official store stay installed, but get no update offers while it is selected; switch back in
**Decky Settings → General → Store channel → Default**.

## Troubleshooting

| What you see | What to do |
|---|---|
| Waiting for backend, Backend unavailable or Plugin not ready | Read the reason, allow startup to finish and confirm Game Mode is active. The panel retries by itself every second. If it says that the plugin's backend stopped, or Decky itself no longer responds, restart Decky; that also reloads its other plugins. |
| Could not load settings | The settings file could not be opened. Resolve the reported file-access problem; the plugin retries loading instead of saving defaults over it. |
| Settings reset, or settings back at defaults after an update or crash | The old file was not valid settings. It is kept next to the new one as `settings.json.corrupt-<time>` in `~/homebrew/settings/DeckyVibranceHDR/`. |
| Settings not saved | Check the reported storage/permission error. The current selection may still be active, but it has not been confirmed saved. |
| Could not apply the setting | Read the error for SDR, SDR above 200% (its color table on standard screens) or HDR. Allow recovery to retry, then check the applied status. |
| SDR steps above 100% are much stronger or weaker than expected | Your device may use a gamescope display script with its own color data (see [Supported screens](#supported-screens)). Please report the device and its panel so the mapping can be checked. |
| Conflict or colors keep changing | Avoid overlapping color controls such as vibrantDeck. Another tool can overwrite SDR settings or an SDR/HDR color table; keep one tool controlling the same effect. |
| The HDR section is missing | Check whether the built-in panel advertises HDR/PQ. This is expected on the standard Legion Go S LCD. |
| HDR changes do not affect a game | Confirm the game is actually running in HDR and check Last applied. The plugin does not enable a game's HDR mode. |
| External display → Standing down | Adjustments are paused for the external screen. Return to the built-in display to resume the saved choices. |
| Preparing the colors… or an older Last applied value | Wait for the latest build. If it stays pending, check the error and backend connection; build time is not fixed across devices. |
| An update check or download failed | Read the error and try again, or download the attached plugin ZIP from Releases and install it through Decky. |

When reporting a problem, include the plugin version, device, SteamOS/Armada and
Decky versions, the affected control and its exact status/error.

## Updates

1. Open **About → Check for updates** (at the bottom of the plugin's menu).
2. If a newer release is available, choose **Update to &lt;version&gt;**. The ZIP is checked, saved to your Downloads
   folder and Decky's install window opens.
3. Confirm it. Decky replaces the installed version itself; there is no need to uninstall first. If you closed the
   window, **Install &lt;version&gt;** opens it again.
4. Reopen the plugin and check your saved choices.

**Nothing is installed until you confirm.** Settings are stored outside the installed
plugin folder, in `~/homebrew/settings/DeckyVibranceHDR/settings.json`, so they
survive replacing the plugin and even uninstalling it. To remove them too, delete
that folder.

Checks and downloads continue if you leave the panel. Reopening shows the pending
operation, result or error without starting another request. You can also download
and install the release ZIP manually. The updater offers published releases.

**Update channel** says which versions are offered: **Stable**, the default, only full releases; **Beta** also test
versions such as `2.1.0-pre.1` before their full release. Back on **Stable** you keep the installed version until a
newer full release is out.

**Check automatically**, on by default, looks for a new version on GitHub once a day and shows it at the top of the
plugin's main page and in Decky's plugin list. Turn it off to check only with **Check for updates**. **Hide update
banner** removes only the banner from the main page; updates stay in **About** and in Decky's plugin list.

### Uninstalling

With no game running, turn every **Enabled** switch off, then remove the plugin in **Decky Settings → Plugins**. The
sliders keep their values for a later installation; in a game with its own settings the switches would change only
that game's. Decky Loader can stop a plugin before its shutdown runs ([decky-loader#975](https://github.com/SteamDeckHomebrew/decky-loader/issues/975));
after disabling or uninstalling, the colors can then stay until gamescope restarts.

## What was tested

I tested version 1.4.0 on these consoles:

| Console | Screen |
|---|---|
| **Legion Go 2** | Wide-gamut SDR, and HDR |
| **Odin 3** | Standard-gamut SDR with its color table, and HDR; Armada, with Decky running through FEX |
| **Legion Go S** | Standard-gamut LCD without HDR, so the HDR section is hidden |

That covers SDR and HDR saturation in games, settings for one game, docking, Decky restarts, sleep and wake, and
Desktop Mode and back.

Version 2.0.0 was tested on the Legion Go 2, with SteamOS 3.9.10 and Decky 4.0.0: the update from 1.4.0 with a
game's own settings kept, both sliders, a game running in HDR with its own settings, sleep and wake with and without a
game, removing the plugin during a change, a crash of the plugin in a game with its own SDR settings, a Decky restart
and crash, Desktop Mode and back, and a restart of the console. These tests read the gamescope properties the plugin
sets. I also turned the effect off and on in one SDR game and one HDR game and judged the picture by eye: with the
effect on, the colors were more vivid and faces did not turn orange.

On the Odin 3, with Armada 20261224 and the ARM build of Decky 4.0.0, the plugin runs without emulation. Checked there with
2.0.0: the update from 1.4.0, both switches and sliders, a game's own SDR settings and the return to the usual ones after
it, and a Decky restart, also by reading the gamescope properties. Not repeated there with 2.0.0: a game in HDR, docking,
sleep and judging the picture by eye.

Some situations were only simulated on that console: docking, also at the start after a crash, by changing the
gamescope property that reports an external display; a standard-gamut panel, by pointing gamescope's EDID property at
another panel's data; another program overwriting the SDR value, also after a crash; and a damaged, empty or
unreadable settings file.

A user [reported](https://github.com/Rayekkk/DeckyVibranceHDR/issues/1)
that SDR and HDR work on the Ally X20 too. Other devices have not been tested, and the colors were not measured with a
colorimeter.

The backend's automated tests run on Linux for every change, and the panel has its own tests. They
simulate gamescope and the filesystem, so they do not replace a check on a real console. Since 2.0.0 the backend is a
native program; its answers, the gamescope properties it sets and the files it writes (every color table byte for
byte) were compared with those of 1.4.0, the last version in Python, on the same inputs.

The plugin changes how gamescope draws colors on your screen. It is calibrated only from the built-in panel's own
data, and nothing is applied to an external display. It is provided as is, without warranty (see
[LICENSE](../LICENSE)); use it at your own risk.

## How it works

The plugin reads gamescope's panel metadata and adjusts X11 properties rather than
changing panel firmware. Those properties live on the XWayland servers gamescope
runs inside its own Wayland session in Game Mode, so the switch of SteamOS's
Desktop Mode to Wayland does not affect them; in Desktop Mode the plugin waits
for gamescope.

| Path | Interface | Behavior |
|---|---|---|
| SDR on a wide-gamut panel | `GAMESCOPE_COLOR_SDR_GAMUT_WIDENESS` | The scalar control carries the 100–300% range |
| SDR on a standard-gamut panel | The same scalar plus `GAMESCOPE_COLOR_LOOK_G22` | The scalar carries 100–200%; a gamma-2.2 color table carries the rest |
| HDR | `GAMESCOPE_COLOR_LOOK_PQ` | A PQ color table adjusts HDR content |

Beside its SDR value the plugin sets a property of its own, `DECKY_VIBRANCE_HDR_SDR`,
with the same number, and removes it when it gives the value back. The property is
written first; while one value replaces another it holds both. gamescope does not
read it. After a crash it tells the plugin's own value from one that gamescope or
another program has set since. It cannot see a value set on another of gamescope's
X servers, though: after a crash that one can be lost at the next start.

Both color tables keep a **33³ grid**. HDR calculations use PQ-encoded BT.2020
and ICtCp to adjust chroma while preserving intensity and chroma direction before
clipping. SDR uses the corresponding gamma-2.2 path, source-gamut conversion and
panel white-point adaptation. See [lut.rs](../backend/src/lut.rs) for the maths.

Recent completed tables and invariant conversion work are cached. Generation runs
outside the control lock; obsolete jobs are cancelled, and files are published
atomically. Panel information is cached and refreshed when its identity changes.
Background monitoring detects session/display recovery and retries failed applies
or restorations while retaining ownership information.

The backend is a native program written in Rust (`bin/backend-x86_64` and
`bin/backend-aarch64`). Under Decky Loader, `main.py` only starts the one for the
device; `vibrance_lut.py` and `lego_updater.py` are only placeholders for the updater
of versions 1.x, which requires them. On Armada systems with x86-64 Decky under FEX,
the backend runs the system's native `xprop`. Ordinary x86-64 SteamOS keeps its
existing path.

Settings live in Decky's settings directory, outside the installed plugin folder.
Startup validates them before accepting edits; a failed read keeps the file intact.
Every save also refreshes a last good copy (`settings.json.last-good`): damaged
content is kept beside the file (`settings.json.corrupt-*`, never deleted) and the
last good copy, or the defaults without one, is used instead.
The frontend keeps one outstanding read and one write at a time, in the order you
made them; a newer slider value replaces an unsent one, and a switch or reset
replaces the unsent slider changes it makes pointless.

## Development

Requires Node.js **24** (the CI version; 22 or newer works), Rust through rustup (the
toolchain and both musl targets are pinned in `backend/rust-toolchain.toml`) and
Python **3.14**. The npm scripts call `python`; where only `python3` exists, install
the `python-is-python3` package (a shell alias is not enough for npm scripts).

```bash
git clone https://github.com/Rayekkk/DeckyVibranceHDR
cd DeckyVibranceHDR
npm ci
npm run typecheck      # frontend types
npm run test:copies    # the files copied from DeckyKit-RS are its own
npm run test:frontend  # panel regression tests
npm run test:backend   # the panel calls only methods the backend has
npm run test:rust      # backend: format, clippy, tests (Windows and WSL), cargo deny
npm run build          # the frontend and the backend (bin/backend-x86_64, bin/backend-aarch64)
npm run package        # artifacts/DeckyVibranceHDR-<version>.zip and its .sha256
npm run check          # all of the above
npm audit --audit-level=moderate
```

**The package** is `artifacts/DeckyVibranceHDR-<version>.zip` with its `.sha256`:
the same files always give the same ZIP, and it is read back the way an updater
reads it and compared byte for byte with the sources before it is kept. Install that
ZIP through Decky. It includes the bundled `@decky/api` source, license and source
map; React and `@decky/ui` come from the Decky host. See [NOTICE](../NOTICE) for
component provenance. Tests that need Linux run in WSL on Windows.

`tests/golden.py` writes the SHA-256 of 1.4.0's color tables into
`backend/src/golden.rs`, and `tests/diff/` compares the whole backend with 1.4.0
(see its README).

**Code layout.** The code shared with my other Decky plugins comes from
[DeckyKit-RS](https://github.com/Rayekkk/DeckyKit-RS) at one tag, named in `package.json`,
`backend/Cargo.toml` and `.github/workflows/`: the backend's `dk` crate, the panel parts
(`@rayek/deckykit/frontend/*`: rows, states, the About page with its updater, request
ordering) and the build and check scripts. `main.py`, `rollup.config.js` and a few files in
`backend/` and `tests/` are its copies; `npm run test:copies` checks them.

| File | Role |
|---|---|
| `backend/src/main.rs` | Entry point: answers the panel's calls and hands the work on |
| `backend/src/control.rs` | Controls, scheduling, startup, monitoring and recovery |
| `backend/src/state.rs` | What the plugin remembers while it runs, and the slider ranges |
| `backend/src/effects.rs` | The SDR atom and the looks: applying them and restoring what was there |
| `backend/src/panel.rs` | Which panel is driven: gamut, HDR support, the SDR mapping, docking |
| `backend/src/x11.rs` | gamescope's X servers and atoms, through `xprop` |
| `backend/src/edid.rs` | EDID parsing: red and white points, HDR/PQ support |
| `backend/src/lut.rs` | The color maths and `.cube` text |
| `backend/src/lutfile.rs` | Writing LUTs atomically, and `settings.json` (keys the plugin does not know survive a save) |
| `src/index.tsx` | The panel, its About row and page |

GitHub Actions runs the backend tests on Linux, then the
type check, dependency audit, panel tests, build and package with Node.js 24. On a tag build the package fails unless the tag, `plugin.json`,
`package.json`, `backend/Cargo.toml`, their lockfiles and the newest CHANGELOG release agree. It uploads the
ZIP as a build artifact; on a tag it also makes a draft release.

**Releasing.** On **Stable** the in-plugin updater looks only at the latest published GitHub
release; on **Beta** also at the pre-releases tagged `X.Y.Z-pre.N` among the last 10 releases. A release
needs exactly one asset named `DeckyVibranceHDR-<version>.zip`, whose size and SHA-256 GitHub reports. The
updaters of versions 1.1.0 to 1.4.0 also require `vibrance_lut.py` in that ZIP, and those of 1.1.0 to 1.2.0
`lego_updater.py`, so both stay in the package.

1. Run `npm version <version> --no-git-tag-version` (it updates `package.json` and
   `package-lock.json`), set the same version in `plugin.json` and `backend/Cargo.toml`, run
   `cargo update --workspace` in `backend/` (for `Cargo.lock`), date the CHANGELOG entry
   and, after a device pass, update the version named in [What was tested](#what-was-tested).
2. Commit and run `npm run check` on that commit.
3. Tag the commit `<version>` (for example `1.2.0`) and push the tag. CI fails if it differs from
   `plugin.json` or the newest CHANGELOG heading; otherwise it makes a draft release with the ZIP and
   its `.sha256`.
4. Install the draft's ZIP on a device, test it and publish the draft. Keep its pre-release mark as CI set it: on for
   `X.Y.Z-pre.N`, off for a full release; with the wrong one the updater does not offer it.

## Credits

- [vibrantDeck](https://github.com/libvibrant/vibrantDeck) by Scrumplex, LGPL-3.0 — prior art for the SDR path and resume detection; no code used. See [NOTICE](../NOTICE).
- [gamescope](https://github.com/ValveSoftware/gamescope) and [Decky Loader](https://github.com/SteamDeckHomebrew/decky-loader) — the display interfaces and plugin host.
