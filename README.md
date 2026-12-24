# noise-cancellation

> **Disclaimer:** this is a vibecoded project: an AI (Claude) wrote it for me and my friends, and I maintain it solely for us. It's public in case someone else wants it.

**Radio Voice Changer** removes background noise from your microphone (keyboard, fans, dogs, hum) with AI, can optionally make you sound like a military radio for milsim, and gives you the result as a **virtual microphone** to pick in Discord, games, OBS and so on. Turn the radio filter off and it's plain noise cancellation. Push-to-talk works either way.

It runs on the CPU with no GPU needed: about 5% of one core with DeepFilterNet3, under 1% with RNNoise. This is noise *suppression* on your mic, not headphone ANC.

## Setup
### Windows 10/11
1. Install [VB-CABLE](https://vb-audio.com/Cable/) (free/donationware) and reboot. Windows can't create virtual audio devices without a signed driver, so VB-CABLE stands in for one.
2. Download `radio-voice-changer-windows-x86_64.msi` from [Releases](../../releases) and run it. It installs for all users (one admin prompt) and adds Radio Voice Changer to the Start menu. A newer `.msi` replaces the old version in place. To uninstall, use *Settings → Apps*, and untick *Start with system* first so Windows doesn't keep trying to start it at login. If you'd rather not install anything, the plain `radio-voice-changer-windows-x86_64.exe` runs from anywhere.
3. In Discord or the game, set your **input device** to **CABLE Output (VB-Audio Virtual Cable)**.

Windows may warn that the installer or app is from an unknown publisher, because they aren't code-signed: click *More info → Run anyway*.

### Linux (PipeWire)
1. Either download `radio-voice-changer-linux-x86_64` from [Releases](../../releases), then `chmod +x` and run it, or [build and install it](#install-from-source-on-linux) so it's in your app menu. It needs PipeWire and glibc 2.39 or newer (Arch, Fedora 40+, Ubuntu 24.04+). On GNOME you also need the AppIndicator extension to see the tray icon.
2. Select **Radio Mic** as your input device. The device only exists while the app is running.

Then pick your real mic at the top of the window.

## Window and tray
Everything is in the window. The tray icon is only there so the app can keep running with the window closed:
- **Click** the icon to open the window, or to send it back to the tray.
- **Right-click** for **Open** and **Quit**.
- The icon is green normally and **red while muted**.

Closing the window keeps the app running, so your virtual mic, push-to-talk and mute keep working. Only on a Linux desktop without a tray, closing it quits the app. Only one copy runs at a time: on Linux, starting it again opens the window of the one that's running.

## Controls
| Control | What it does |
|---|---|
| Microphone | Your real mic. Use *Refresh* after plugging in a new one. If the one in use is unplugged, it starts again by itself once it's back |
| Volume | Output level, with the radio filter on or off. The output never clips past full scale. Presets and share codes include it |
| Hear myself | Plays the result on your speakers so you can check your setup |
| Start with system | Launch at login, straight into the tray |
| Push to talk | Silent unless you hold the key (global, see [Keys](#keys)). With the radio filter on you get the full radio: squelch and static. With it off it's plain push-to-talk on your denoised voice |
| Mute | Silences the virtual mic, squelch and static included. Has a global key |
| Hold to talk | On-screen push-to-talk button, for testing |
| Noise cancellation | Off passes your raw mic through |
| Engine | **DeepFilterNet3**: best quality, about 40 ms delay. **RNNoise**: lighter, about 10 ms delay, weaker on sudden noises like typing |
| Strength | Low/Medium/High/Max = 12/24/40/unlimited dB of noise removal. Lower settings sound more natural |
| Voice gate | Fully silent between words |
| Gate threshold | The bar shows how sure the AI is that you're talking, and the gate opens while it's past the marker. Drag the marker right if noise gets through, left if words get cut |
| Radio filter | Off sends your (denoised) voice clean: no radio sound, squelch or static. Push-to-talk still works |
| Preset | **Ground**: tactical handheld, bright and driven. **Aircraft**: narrow AM airband, clean. **HF**: long range, dull and full of static. Your saved presets are listed below these |
| Save preset | Saves the current sound settings under the name you type |
| Low cut / High cut | The frequency band the radio passes |
| Distortion | Overdriven transmitter |
| Lo-fi | Digital sample-rate crunch |
| Static | Noise level while you're on air (*off* at the left end) |
| Squelch sounds | A squelch click when you key up and a squelch tail when you release |
| Squelch without push-to-talk | With push-to-talk off, plays the squelch when you start talking and 300 ms after you stop |
| Voice detection | With push-to-talk off, static and squelch follow your voice: you count as talking while the level bar is past the marker (default -50 dB). Drag it right if breathing or background noise sets them off |

With push-to-talk on, the virtual mic is silent while you're not transmitting. Set Discord to **Voice Activity** instead of using Discord's own push-to-talk: the app's key already decides when you're heard, and with the radio filter on, Discord's push-to-talk would cut off the squelch tail.

## Keys
Push-to-talk (default **F8**) and Mute (toggle, default **F9**) are global keys, so they work while you're in a game. Push-to-talk uses the same key with the radio filter on or off.
- **Windows:** click **Bind…** and press any key or mouse button, side buttons included. The game still receives the key.
- **Linux Wayland (KDE Plasma 6, GNOME 48+, Hyprland):** the app registers both keys with your desktop's shortcut portal on first start. Change them in *System Settings → Shortcuts → Radio Voice Changer*. For a mouse button on KDE, map the button to the key in *System Settings → Mouse*. The portal requires a launcher entry, so the app writes `~/.local/share/applications/io.github.radio_voice_changer.desktop` (and its icon) unless `install.sh` already installed one. Without a portal, bind these commands in your desktop's shortcut settings instead: `radio-voice-changer --ptt` (toggles transmit) and `radio-voice-changer --toggle-mute`.
- **Linux X11:** type the key (e.g. `F8`, `CapsLock`, `Ctrl+Shift+T`) and press Enter. A key without modifiers also works while you hold Shift, Ctrl or Alt. Mouse buttons aren't supported.

## Sharing settings with your squad
**Copy share code** puts your sound settings on the clipboard as a few lines of text. A friend pastes it into the box and clicks **Apply pasted code**. Codes contain only the sound settings, never device names, and every value is capped to its slider range, so a bad code can't blast anyone's ears.

Saved presets are files in `~/.local/share/radio-voice-changer/presets` on Linux (`$XDG_DATA_HOME`) and `%APPDATA%\radio-voice-changer\presets` on Windows. **Open presets folder** takes you there. Each `.toml` file has the same format as a share code, so you can also send a friend the file and they drop it in. Delete a preset by deleting its file.

Settings live in `~/.config/radio-voice-changer/config.toml` on Linux and `%APPDATA%\radio-voice-changer\config.toml` on Windows.

## Upgrading from 0.3
Push to talk moved up next to Mute, since it isn't radio-only. Squelch sounds now play only with the radio filter on: with it off, push-to-talk just switches your denoised mic on and off. Volume moved to the top and still applies with the filter off. New: adjustable thresholds with live meters for the voice gate and for voice detection without push-to-talk. Both start at the old fixed values, aren't part of share codes (they depend on your mic), and your other settings carry over. Also fixed: the on-screen *Hold to talk* button no longer lets go by itself after a second, and *Start with system* now follows the copy you last ran, so moving from the downloaded file to the installer doesn't leave it starting the old one.

## Upgrading from 0.2 or older
Versions up to 0.2 shipped a separate tray-only `noise-cancellation` app. It's gone: this app does the same with the radio filter off. If you had *Start with system* on in the old app, untick it there before deleting it. Settings don't carry over.

## Building
```sh
# Linux needs: pipewire (headers), alsa-lib, clang (Arch: pacman -S clang; Debian/Ubuntu: libpipewire-0.3-dev libasound2-dev libclang-dev)
cargo build --release --workspace
cargo test --release --workspace
```
The audio engine is the `noise-cancellation` library at the repo root. The app is in `radio/`. Pushing a `v*` tag (or *Actions → build → Run workflow* with the version filled in, which works from a phone browser) builds the app for both platforms in GitHub Actions, plus the Windows installer (`packaging/windows/radio-voice-changer.wxs`, built with the WiX Toolset 3 that GitHub's Windows runners come with), and attaches them to a release. The icon is `radio/assets/icon.svg`; after editing it, run `packaging/icons.sh` to regenerate the PNG and ICO.

### Install from source on Linux
With Rust from [rustup.rs](https://rustup.rs) and the libraries above installed:
```sh
./install.sh            # for everyone, under /usr/local (asks for sudo to copy the files)
./install.sh --user     # just for you, under ~/.local, no sudo
```
This builds the app and installs it with an app-menu entry and icon, so it shows up as **Radio Voice Changer** in your launcher. Run it again after `git pull` to update. `./install.sh --uninstall` (add `--user` if you installed with it) removes it again; your settings stay.

## License
[GPL-3.0-or-later](LICENSE): you can use, share and modify the app, and if you share a modified version, you have to share its source under the same license. Bundled third-party code keeps its own (GPL-compatible) license: see Credits.

## Credits
- [DeepFilterNet](https://github.com/Rikorose/DeepFilterNet) (MIT/Apache-2.0, including the model weights)
- [nnnoiseless](https://github.com/jneem/nnnoiseless), a Rust port of Xiph's [RNNoise](https://jmvalin.ca/demo/rnnoise/)
- [egui/eframe](https://github.com/emilk/egui) (MIT/Apache-2.0) for the window
- Squelch sound: ["Radio sign-off squelch"](https://freesound.org/s/524205/) by joviansounds (CC0)
- The radio presets were tuned against recordings by [timkahn](https://freesound.org/people/timkahn/), [klankbeeld](https://freesound.org/people/klankbeeld/) and [xperseai](https://freesound.org/people/xperseai/) on freesound (CC-BY). The recordings themselves are not included
