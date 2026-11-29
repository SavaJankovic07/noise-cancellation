# noise-cancellation

A tray app that removes background noise from your microphone (keyboard, fans, dogs, hum) and gives you a cleaned-up **virtual microphone** to select in Discord, games, OBS and so on. It runs on the CPU with no GPU needed: about 5% of one core with DeepFilterNet3, under 1% with RNNoise.

This is noise *suppression* on your mic, not headphone ANC.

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

## Building
```sh
# Linux needs: pipewire (headers), alsa-lib, clang (Arch: pacman -S clang; Debian/Ubuntu: libpipewire-0.3-dev libasound2-dev libclang-dev)
cargo build --release
cargo test --release
```
Pushing a `v*` tag builds both binaries in GitHub Actions and attaches them to a release.

## Credits
- [DeepFilterNet](https://github.com/Rikorose/DeepFilterNet) (MIT/Apache-2.0, including the model weights)
- [nnnoiseless](https://github.com/jneem/nnnoiseless), a Rust port of Xiph's [RNNoise](https://jmvalin.ca/demo/rnnoise/)
