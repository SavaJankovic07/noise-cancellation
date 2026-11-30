#!/bin/sh
# Builds Radio Voice Changer from this folder and installs it with a launcher entry and icon.
#
#   ./install.sh                for everyone on this computer, under /usr/local (asks for sudo)
#   ./install.sh --user         just for you, under ~/.local (no sudo)
#   ./install.sh --uninstall    removes it (add --user if you installed with --user)
#
# PREFIX=/some/dir ./install.sh installs under another prefix.
# Building needs Rust (https://rustup.rs) and the libraries listed under Building in README.md.
set -eu

APP=radio-voice-changer
ID=io.github.radio_voice_changer
MARK=X-RadioVoiceChanger-Installed=true # keep in step with INSTALLED in radio/src/main.rs

user=false
uninstall=false
for arg in "$@"; do
    case $arg in
        --user) user=true ;;
        --uninstall) uninstall=true ;;
        -h | --help)
            sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "Unknown option: $arg (see --help)" >&2
            exit 2
            ;;
    esac
done

if [ -n "${PREFIX:-}" ]; then
    bindir=$PREFIX/bin
    datadir=$PREFIX/share
elif $user; then
    bindir=$HOME/.local/bin
    datadir=${XDG_DATA_HOME:-$HOME/.local/share}
else
    bindir=/usr/local/bin
    datadir=/usr/local/share
fi
user_data=${XDG_DATA_HOME:-$HOME/.local/share}

# sudo only where we can't write ourselves.
writable() {
    d=$1
    while [ ! -e "$d" ]; do d=$(dirname "$d"); done
    [ -w "$d" ]
}
sudo=
if ! writable "$bindir" || ! writable "$datadir"; then
    command -v sudo >/dev/null || {
        echo "Need root to write to $bindir and $datadir: run as root, or use --user." >&2
        exit 1
    }
    sudo=sudo
fi

bin=$bindir/$APP
desktop=$datadir/applications/$ID.desktop
svg=$datadir/icons/hicolor/scalable/apps/$ID.svg
png=$datadir/icons/hicolor/256x256/apps/$ID.png

refresh() {
    if command -v update-desktop-database >/dev/null; then
        $sudo update-desktop-database -q "$datadir/applications" 2>/dev/null || true
    fi
    # Only system-wide: a cache in ~/.local would have to be kept up to date by hand.
    if [ "$datadir" != "$user_data" ] && command -v gtk-update-icon-cache >/dev/null; then
        $sudo gtk-update-icon-cache -q -t -f "$datadir/icons/hicolor" 2>/dev/null || true
    fi
}

if $uninstall; then
    $sudo rm -f "$bin" "$desktop" "$svg" "$png"
    refresh
    # "Start with system" pointing at the removed binary would fail at every login.
    # (The app's autostart library always uses ~/.config, whatever XDG_CONFIG_HOME says.)
    autostart=$HOME/.config/autostart/$APP.desktop
    if [ -f "$autostart" ] && grep -qF "$bin" "$autostart"; then
        rm -f "$autostart"
    fi
    echo "Removed Radio Voice Changer from $bindir. Your settings stay in ${XDG_CONFIG_HOME:-$HOME/.config}/$APP."
    exit 0
fi

if [ "$(id -u)" -eq 0 ] && [ -n "${SUDO_USER:-}" ]; then
    echo "Run ./install.sh without sudo: it builds as you and asks for sudo only to copy the files." >&2
    exit 1
fi
command -v cargo >/dev/null || {
    echo "cargo not found: install Rust from https://rustup.rs first." >&2
    exit 1
}
cd "$(dirname "$0")"
cargo build --release --locked -p $APP

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
cat >"$tmp" <<EOF
[Desktop Entry]
Type=Application
Name=Radio Voice Changer
GenericName=Voice changer
Comment=AI noise cancellation and a radio voice effect for your microphone
Exec="$bin"
Icon=$ID
Categories=AudioVideo;Audio;
Keywords=microphone;noise;radio;push-to-talk;milsim;
Terminal=false
StartupWMClass=$ID
$MARK
EOF
$sudo install -Dm755 target/release/$APP "$bin"
$sudo install -Dm644 "$tmp" "$desktop"
$sudo install -Dm644 radio/assets/icon.svg "$svg"
$sudo install -Dm644 radio/assets/icon.png "$png"
# On Wayland the app writes its own entry to ~/.local, which would hide the system-wide one.
own=$user_data/applications/$ID.desktop
if [ "$desktop" != "$own" ] && [ -f "$own" ] && ! grep -qF "$MARK" "$own"; then
    rm -f "$own"
fi
refresh

echo "Installed Radio Voice Changer to $bin."
echo "Start it from your app menu. If it's already running, quit it from the tray and start it again."
case ":$PATH:" in
    *":$bindir:"*) ;;
    *) echo "Note: $bindir isn't on your PATH, so type the full path to run it from a terminal." ;;
esac
