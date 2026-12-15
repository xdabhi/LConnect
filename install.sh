#!/usr/bin/env bash
# LConnect installer for non-NixOS distributions (Arch, Fedora, Debian/Ubuntu, openSUSE...).
#   curl -fsSL https://raw.githubusercontent.com/xdabhi/LConnect/main/install.sh | bash
# Options: --no-gui (skip PySide6), --uninstall, --ref <git ref>
set -euo pipefail

REPO="https://github.com/xdabhi/LConnect"
REF="main"
GUI=1
PREFIX="${XDG_DATA_HOME:-$HOME/.local/share}/lconnect"
BIN="$HOME/.local/bin"
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"

while [ $# -gt 0 ]; do
  case "$1" in
    --no-gui) GUI=0 ;;
    --ref) REF="$2"; shift ;;
    --uninstall)
      systemctl --user disable --now lconnect.service 2>/dev/null || true
      rm -rf "$PREFIX" "$BIN/lconnect" "$BIN/lconnect-gui" "$UNIT_DIR/lconnect.service" \
        "$HOME/.local/share/applications/lconnect.desktop" "$HOME/.local/share/icons/hicolor/scalable/apps/lconnect.svg"
      sudo rm -f /etc/udev/rules.d/60-lconnect.rules && sudo udevadm control --reload-rules || true
      echo "LConnect removed (your config in ~/.config/lconnect was kept)."
      exit 0 ;;
    *) echo "unknown option $1"; exit 1 ;;
  esac
  shift
done

if [ -e /etc/NIXOS ]; then
  echo "On NixOS use the flake instead: see the README (services.lconnect)."; exit 1
fi

need() { command -v "$1" >/dev/null 2>&1 || { echo "Missing '$1'. Install it with your package manager and re-run."; exit 1; }; }
need python3
need git
python3 - <<'PY' || { echo "Python 3.10 or newer is required."; exit 1; }
import sys; sys.exit(0 if sys.version_info >= (3, 10) else 1)
PY
python3 -c "import venv, ensurepip" 2>/dev/null || { echo "python3 venv support is missing (Debian/Ubuntu: sudo apt install python3-venv)."; exit 1; }
if ! ldconfig -p 2>/dev/null | grep -q libusb-1.0; then
  echo "warning: libusb-1.0 not found; install it (apt: libusb-1.0-0, dnf/pacman: libusb)."
fi
command -v ffmpeg >/dev/null 2>&1 || echo "note: ffmpeg not found; video playback on the LCDs needs it."

echo "==> Installing LConnect ($REF) into $PREFIX"
python3 -m venv --clear "$PREFIX/venv"
"$PREFIX/venv/bin/pip" install --quiet --upgrade pip
EXTRA=""; [ "$GUI" = 1 ] && EXTRA="[gui]"
"$PREFIX/venv/bin/pip" install --quiet "lconnect${EXTRA} @ git+${REPO}@${REF}"

mkdir -p "$BIN" "$UNIT_DIR" "$HOME/.local/share/applications" "$HOME/.local/share/icons/hicolor/scalable/apps"
ln -sf "$PREFIX/venv/bin/lconnect" "$BIN/lconnect"
[ "$GUI" = 1 ] && ln -sf "$PREFIX/venv/bin/lconnect-gui" "$BIN/lconnect-gui"

SRC="$(mktemp -d)"; trap 'rm -rf "$SRC"' EXIT
git clone --quiet --depth 1 --branch "$REF" "$REPO" "$SRC" 2>/dev/null || git clone --quiet "$REPO" "$SRC"
sed "s#@BIN@#$PREFIX/venv/bin/lconnect#" "$SRC/packaging/systemd/lconnect.service" > "$UNIT_DIR/lconnect.service"
if [ "$GUI" = 1 ]; then
  sed "s#^Exec=.*#Exec=$PREFIX/venv/bin/lconnect-gui#" "$SRC/packaging/lconnect.desktop" > "$HOME/.local/share/applications/lconnect.desktop"
  cp "$SRC/packaging/lconnect.svg" "$HOME/.local/share/icons/hicolor/scalable/apps/lconnect.svg"
fi

echo "==> Installing udev rules (needs sudo)"
sudo install -Dm644 "$SRC/packaging/udev/60-lconnect.rules" /etc/udev/rules.d/60-lconnect.rules
getent group lconnect >/dev/null || sudo groupadd --system lconnect
sudo usermod -aG lconnect "$USER"
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=usb

echo "==> Enabling the user service"
systemctl --user daemon-reload
systemctl --user enable --now lconnect.service
if command -v loginctl >/dev/null; then
  read -r -p "Start LConnect at boot, before you log in (enables lingering)? [y/N] " yn </dev/tty || yn=n
  case "$yn" in [Yy]*) sudo loginctl enable-linger "$USER" ;; esac
fi

cat <<MSG

LConnect is installed.
  GUI:     lconnect-gui   (also in your application menu)
  Status:  lconnect status
  Logs:    journalctl --user -u lconnect -f
If devices show permission errors, log out and back in once (new 'lconnect' group).
Make sure ~/.local/bin is on your PATH.
MSG
