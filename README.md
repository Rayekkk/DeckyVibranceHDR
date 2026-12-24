<p><img src="docs/banner.png" alt="DeckyVibranceHDR: SDR and HDR saturation control" width="100%"></p>

<div align="center">

[![Release](https://img.shields.io/github/v/release/Rayekkk/DeckyVibranceHDR?label=release&style=flat-square&logoColor=white&logo=github&color=C2410C)](https://github.com/Rayekkk/DeckyVibranceHDR/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Rayekkk/DeckyVibranceHDR/total?label=downloads&style=flat-square&logoColor=white&color=15803D&logo=data%3Aimage%2Fsvg%2Bxml%3Bbase64%2CPHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCIgZmlsbD0iI2ZmZiI%2BPHBhdGggZD0iTTkgMmg2djhoNWwtOCA4LTgtOGg1ek0zIDIwaDE4djJIM3oiLz48L3N2Zz4%3D)](https://github.com/Rayekkk/DeckyVibranceHDR/releases)
[![Last commit](https://img.shields.io/github/last-commit/Rayekkk/DeckyVibranceHDR?label=last%20commit&style=flat-square&logoColor=white&logo=git&color=0969DA)](https://github.com/Rayekkk/DeckyVibranceHDR/commits/main)
[![License](https://img.shields.io/github/license/Rayekkk/DeckyVibranceHDR?label=license&style=flat-square&logoColor=white&logo=opensourceinitiative&color=9A6700)](LICENSE)<br>
[![Tested on](https://img.shields.io/badge/tested_on-Legion_Go_2_%7C_Legion_Go_S_%7C_Odin_3-6E40C9?style=flat-square&logoColor=white)](#requirements)
[![SteamOS and Armada](https://img.shields.io/badge/system-SteamOS_%7C_Armada-0E7490?style=flat-square&logoColor=white&logo=steam)](#requirements)

**Color saturation for the built-in screen of your handheld, in SDR and in HDR.** Set it once for Steam and all games, or separately for one game. It keeps working while the Quick Access Menu is closed.

[Features](#features) · [Requirements](#requirements) · [Compatibility](#compatibility) · [Installation](#installation) · [Quick start](#quick-start) · [Common problems](#common-problems) · [Documentation](#documentation)

<a href="docs/screenshots/main.png"><img src="docs/screenshots/main.png" alt="SDR and HDR saturation with a switch and a slider for each" width="400"></a>

</div>

## Features

| Feature | What you can do |
|---|---|
| **[SDR saturation](docs/GUIDE.md#sdr-saturation)** | Raise saturation from 100% to 300% for Steam and games that do not run in HDR |
| **[HDR saturation](docs/GUIDE.md#hdr-saturation)** | Raise saturation from 100% to 150% for games that already run in HDR |
| **[Settings for one game](docs/GUIDE.md#settings-for-one-game)** | Give a game its own SDR and HDR settings. They apply when it starts, and your everyday settings return when it ends |
| **[Fits your screen](docs/GUIDE.md#supported-screens)** | The plugin reads the screen's own color data and warns you where colors start to lose detail |
| **[External screens](docs/GUIDE.md#using-deckyvibrancehdr)** | Left alone. Your settings come back when you return to the built-in screen |
| **[Back to defaults](docs/GUIDE.md#turning-effects-off-and-resetting)** | One button turns both effects off and sets both sliders to 100% |

DeckyVibranceHDR does not turn HDR on. It only changes colors in games that already run in HDR.

**Safety:** the plugin changes only how gamescope draws colors on the built-in screen, never the panel firmware or an
external display, and it runs without root. Turning **Enabled** off restores the display setting it found. Decky can stop
the plugin before it cleans up, so turn every **Enabled** switch off before uninstalling, or the colors can stay until
gamescope restarts.

## Requirements

| Requirement | Details |
|---|---|
| **Device** | A handheld with a built-in screen. Tested on the **Legion Go 2**, **Legion Go S** and **Odin 3** |
| **System** | SteamOS, or another system with gamescope's Game Mode, such as Armada |
| **Plugin loader** | The newest stable [Decky Loader](https://decky.xyz) |
| **HDR slider** | Shown unless the plugin finds that the screen does not support HDR. The Legion Go S screen does not |

Version 2.0.0 has been tested on the Legion Go 2 with SteamOS 3.9.10 and, more briefly, on the Odin 3 with Armada 20261224; the Legion Go S was tested with 1.4.0.

Not checked by me: other devices. A user [reported](https://github.com/Rayekkk/DeckyVibranceHDR/issues/1) that SDR and HDR work on the Ally X20.

## Compatibility

| Feature | Legion Go 2 | Odin 3 (Armada) | Legion Go S | Other handhelds |
|---|:---:|:---:|:---:|:---:|
| SDR saturation | ✅ | ✅ ¹ | ✅ ¹ | ⚠️ ³ |
| HDR saturation | ✅ | ✅ | ➖ ² | ⚠️ ³ |
| Settings for one game | ✅ | ✅ | ✅ | ⚠️ |
| External screens (docking) | ✅ | ✅ | ✅ | ⚠️ |

✅ supported · ⚠️ beta, not tested there · ➖ not needed there · ❌ not supported yet

¹ Standard-gamut screen: steps above 200% use an extra color table built by the plugin.
² The screen has no HDR, so the HDR section is hidden.
³ A user [reported](https://github.com/Rayekkk/DeckyVibranceHDR/issues/1) that SDR and HDR work on the Ally X20.

Every condition, model and check: [Supported screens](docs/GUIDE.md#supported-screens) and
[What was tested](docs/GUIDE.md#what-was-tested) in the guide.

## Installation

### From Rayek's store (recommended)

1. In Gaming Mode, open **Quick Access Menu → Decky → Settings → General**.
2. Set **Store channel** to **Custom** and paste this address:

   ```
   https://decky.rayek.workers.dev
   ```

3. Open Decky's **Store** tab and install **Decky Vibrance HDR**.

Plugins from the official store stay installed, but get no update offers while this channel is selected. To go back, set **Store channel** to **Default**.

### From a ZIP file

1. Download `DeckyVibranceHDR-<version>.zip` from [Releases](https://github.com/Rayekkk/DeckyVibranceHDR/releases/latest).
2. In **Decky → Settings → General**, turn on **Developer mode**.
3. Open **Developer**, choose **Install Plugin from ZIP** and select the file.

### Updating and uninstalling

- **Update:** open **About → Check for updates** and choose **Update to &lt;version&gt;**. Nothing is installed without your confirmation. Your settings stay.
- **Uninstall:** with no game running, turn every **Enabled** switch off, then remove the plugin in **Decky Settings → Plugins**.

## Quick start

1. Open **Decky Vibrance HDR** in the Quick Access Menu.
2. Turn on **Enabled** under **SDR saturation** or **HDR saturation**.
3. Start at 100% and raise **Saturation** until you like the colors. A note under the slider says where they start to lose detail.
4. For one game only: start it and turn on **Own settings for &lt;game&gt;** first.

## Common problems

| What you see | What to do |
|---|---|
| The HDR section is missing | The built-in screen does not support HDR. This is normal on the Legion Go S |
| HDR saturation does not change a game | Turn HDR on in the game's own settings |
| **External display**, **Standing down** | The plugin waits while an external screen is used. Return to the built-in screen |
| **Preparing the colors…** | Wait a moment. The plugin is building a new color table |
| Colors keep changing by themselves | Another plugin, such as vibrantDeck, controls them too. Keep only one |

More answers are in the [full guide](docs/GUIDE.md#troubleshooting). Still stuck? [Open an issue](https://github.com/Rayekkk/DeckyVibranceHDR/issues) with your device, system, Decky and plugin versions, and the message you see.

## Documentation

- [Guide](docs/GUIDE.md): every control, [status messages](docs/GUIDE.md#status-and-recovery),
  [troubleshooting](docs/GUIDE.md#troubleshooting) and [what was tested](docs/GUIDE.md#what-was-tested)
- [Supported screens](docs/GUIDE.md#supported-screens): how the plugin reads the panel's color data, and devices with
  their own gamescope display script
- [Updates](docs/GUIDE.md#updates) and [uninstalling](docs/GUIDE.md#uninstalling): where settings are kept and what stays
- [How it works](docs/GUIDE.md#how-it-works): the gamescope properties and color tables it uses, and the
  [changelog](CHANGELOG.md)
- [Building from source](docs/GUIDE.md#development), including the release steps

## AI disclosure

Most of this code was written by AI. What I tested, and what I haven't, is listed under [Requirements](#requirements), and every release is in the [changelog](CHANGELOG.md). I'm an IT engineer, I know what this code does, and I run it on my own hardware. Bugs are on me, not the AI.

## About this project

Released under [GPL-3.0-or-later](LICENSE) with [additional terms](ADDITIONAL-TERMS.md). The logo and banner are not covered by it, see [NOTICE](NOTICE), which also lists the licenses of other code. Thanks to the [people and projects](docs/GUIDE.md#credits) it builds on. Not affiliated with Valve or Lenovo.
