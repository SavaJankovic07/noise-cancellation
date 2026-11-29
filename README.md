# noise-cancellation

A tray app that removes background noise from your microphone (keyboard, fans, dogs, hum) and gives you a cleaned-up **virtual microphone** to select in Discord, games, OBS and so on. It runs on the CPU with no GPU needed: about 5% of one core with DeepFilterNet3, under 1% with RNNoise.

This is noise *suppression* on your mic, not headphone ANC.

The repo also contains **[radio-voice-changer](#radio-voice-changer)**: the same noise cancellation followed by a radio effect with push-to-talk squelch, made for milsim.

## Setup

### Windows 10/11
1. Install [VB-CABLE](https://vb-audio.com/Cable/) (free/donationware) and reboot. Windows can't create virtual audio devices without a signed driver, so VB-CABLE stands in for one.
2. Download `noise-cancellation-windows-x86_64.exe` from [Releases](../../releases) and run it. A coloured dot appears in the tray.
3. In Discord or a game, set your **input device** to **CABLE Output (VB-Audio Virtual Cable)**.

### Linux (PipeWire)
1. Download `noise-cancellation-linux-x86_64` from [Releases](../../releases), then `chmod +x` and run it. It needs PipeWire and glibc 2.39 or newer (Arch, Fedora 40+, Ubuntu 24.04+). On GNOME you also need the AppIndicator extension to see the tray icon.
2. Select **Noise Cancelled Mic** as your input device. The device only exists while the app is running.

Then right-click the tray icon and choose your real mic under **Input device**.

## Tray menu
| Item | What it does |
|---|---|
| Noise cancellation | Off passes your raw mic through, so the virtual mic keeps working |
| Mute | Silences the virtual mic. Has a global hotkey (see below) |
| Input device | Your real microphone. Use *Refresh list* after plugging one in |
| Engine | **DeepFilterNet3**: best quality, about 40 ms delay. **RNNoise**: lighter, about 10 ms delay, weaker on sudden noises like typing |
| Strength | Low/Medium/High/Max = 12/24/40/unlimited dB of noise removal. Lower settings sound more natural |
| Voice gate | Fully silent when you're not talking |
| Hear myself | Plays the cleaned audio on your speakers so you can test settings |
| Start with system | Launch at login |
| Open config file | Edit settings, e.g. the hotkey |

Icon colours: 🟢 on, ⚪ off (raw mic), 🔴 muted.

## Mute hotkey
- **Windows / Linux X11:** `Ctrl+Alt+M` by default. Change `hotkey` in the config file (e.g. `"Ctrl+Shift+F9"`) and restart the app.
- **Linux Wayland:** apps can't grab global keys, so bind this command to a key in your desktop's shortcut settings (KDE: System Settings → Shortcuts → Add New → Command):
  ```
  /path/to/noise-cancellation --toggle-mute
  ```

The config lives at `%APPDATA%\noise-cancellation\config.toml` on Windows and `~/.config/noise-cancellation/config.toml` on Linux.

## Radio voice changer
Makes your mic sound like a military radio and outputs it as a virtual microphone. Noise cancellation runs first, so the radio effect doesn't amplify your keyboard or fan.

### Setup
- **Windows 10/11:** install [VB-CABLE](https://vb-audio.com/Cable/), run `radio-voice-changer-windows-x86_64.exe` from [Releases](../../releases), and pick **CABLE Output (VB-Audio Virtual Cable)** as your input device in Discord or the game. Quit the noise-cancellation tray app first: there's only one VB-CABLE, and the radio app already includes noise cancellation. A second copy of either app refuses to start.
- **Linux (PipeWire):** `chmod +x radio-voice-changer-linux-x86_64`, run it, and pick **Radio Mic** as your input device. It can run alongside the tray app.

Closing the window keeps the app running in the tray, so your virtual mic and push-to-talk keep working. Click the tray icon to open the window or send it back to the tray, or right-click it for **Show window** and **Quit**.

### Controls
| Control | What it does |
|---|---|
| Microphone | Your real mic |
| Hear myself | Plays the result on your speakers so you can check your setup |
| Start with system | Launch at login, straight into the tray |
| Noise cancellation | Same engines and strength as the tray app. Off passes your raw mic into the radio filter |
| Radio filter | Off sends your (denoised) voice clean. Push-to-talk still works |
| Preset | **Ground**: tactical handheld, bright and driven. **Aircraft**: narrow AM airband, clean. **HF**: long range, dull and full of static. Your saved presets are listed below these |
| Save preset | Saves the current sound settings under the name you type |
| Low cut / High cut | The frequency band the radio passes |
| Distortion | Overdriven transmitter |
| Lo-fi | Digital sample-rate crunch |
| Static | Noise level while you're on air (*off* at the left end) |
| Volume | Output level. The output never clips past full scale |
| Push to talk | Silent unless you hold the key. Plays a squelch click when you key up and a squelch tail when you release |
| Hold to talk | On-screen push-to-talk button, for testing |
| Squelch without push-to-talk | With push-to-talk off, plays the squelch when you start talking and 300 ms after you stop |

With push-to-talk on, the virtual mic is silent while you're not transmitting. Set Discord to **Voice Activity** instead of using Discord's own push-to-talk, or the squelch tail gets cut off.

### Push-to-talk key
- **Windows:** click **Bind…** and press any key or mouse button, side buttons included. The game still receives the key.
- **Linux Wayland (KDE Plasma 6, GNOME 48+, Hyprland):** the app registers **F8** with your desktop's shortcut portal on first start. Change it in *System Settings → Shortcuts*. For a mouse button on KDE, map the button to that key in *System Settings → Mouse*. The portal requires a launcher entry, so the app writes `~/.local/share/applications/io.github.radio_voice_changer.desktop`. Without a portal, bind `radio-voice-changer --ptt` (toggles transmit) in your desktop's shortcut settings.
- **Linux X11:** type the key (e.g. `F8`, `CapsLock`, `Ctrl+Shift+T`) and press Enter. Mouse buttons aren't supported.

### Sharing settings with your squad
**Copy share code** puts your sound settings on the clipboard as a few lines of text. A friend pastes it into the box and clicks **Apply pasted code**. Codes contain only the sound settings, never device names, and every value is capped to its slider range, so a bad code can't blast anyone's ears.

### Presets folder
Saved presets are files in `~/.local/share/radio-voice-changer/presets` on Linux (`$XDG_DATA_HOME`) and `%APPDATA%\radio-voice-changer\presets` on Windows. **Open presets folder** takes you there. Each `.toml` file has the same format as a share code, so you can also send a friend the file and they drop it in. Delete a preset by deleting its file.

Settings live in `radio-voice-changer/config.toml` next to the tray app's config.

## Building
```sh
# Linux needs: pipewire (headers), alsa-lib, clang (Arch: pacman -S clang; Debian/Ubuntu: libpipewire-0.3-dev libasound2-dev libclang-dev)
cargo build --release --workspace
cargo test --release --workspace
```
Pushing a `v*` tag builds both apps for both platforms in GitHub Actions and attaches them to a release.

## License
[GPL-3.0-or-later](LICENSE): you can use, share and modify both apps, and if you share a modified version, you have to share its source under the same license. Bundled third-party code keeps its own (GPL-compatible) license: see Credits.

## Credits
- [DeepFilterNet](https://github.com/Rikorose/DeepFilterNet) (MIT/Apache-2.0, including the model weights)
- [nnnoiseless](https://github.com/jneem/nnnoiseless), a Rust port of Xiph's [RNNoise](https://jmvalin.ca/demo/rnnoise/)
- [egui/eframe](https://github.com/emilk/egui) (MIT/Apache-2.0) for the radio app's window
- Squelch sound: ["Radio sign-off squelch"](https://freesound.org/s/524205/) by joviansounds (CC0)
- The radio presets were tuned against recordings by [timkahn](https://freesound.org/people/timkahn/), [klankbeeld](https://freesound.org/people/klankbeeld/) and [xperseai](https://freesound.org/people/xperseai/) on freesound (CC-BY). The recordings themselves are not included
