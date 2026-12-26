#!/usr/bin/env bash
# Build Klangbild and install or update it for the current user. No sudo.
#   scripts/install.sh              install to ~/.local
#   scripts/install.sh --uninstall  remove it; settings are kept
set -euo pipefail
cd "$(dirname "$0")/.."

prefix="${PREFIX:-$HOME/.local}"
bin="$prefix/bin/klangbild"
apps="$prefix/share/applications"
icons="$prefix/share/icons/hicolor"
entry="$apps/klangbild.desktop"
icon="$icons/scalable/apps/klangbild.svg"
stamp="$prefix/share/klangbild/commit"

refresh() {
    update-desktop-database "$apps" 2>/dev/null || true
    gtk-update-icon-cache -q -f -t "$icons" 2>/dev/null || true
}

if [[ ${1:-} == --uninstall ]]; then
    rm -f "$bin" "$entry" "$icon" "$stamp"
    refresh
    echo "Removed Klangbild. Settings are kept in ~/.config/klangbild."
    exit
fi

cargo build --release --locked -p klangbild
install -Dm755 target/release/klangbild "$bin"
install -Dm644 assets/klangbild.svg "$icon"
install -Dm644 /dev/stdin "$entry" <<EOF
[Desktop Entry]
Type=Application
Name=Klangbild
GenericName=Audio Analyzer
Comment=See, inspect and audit audio signals
Exec="$bin"
Icon=klangbild
Terminal=false
Categories=AudioVideo;Audio;
Keywords=spectrogram;oscilloscope;loudness;stereo;analyzer;audit;
StartupWMClass=klangbild
Actions=demo;

[Desktop Action demo]
Name=Open with Demo Signal
Exec="$bin" --demo
EOF
commit="$(git describe --always --dirty)"
install -Dm644 /dev/stdin "$stamp" <<<"$commit"
refresh
echo "Installed $("$bin" --version) ($commit) to $bin"
