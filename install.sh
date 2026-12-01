#!/bin/bash
set -e

REPO="gnarus-g/vype"
INSTALL_DIR="${INSTALL_DIR:-$HOME/.local/bin}"

check_runtime_deps() {
  local missing=()

  if ! ldconfig -p 2>/dev/null | grep -q "libxdo.so" && ! pacman -Qi libxdo &>/dev/null; then
    missing+=("libxdo")
  fi

  if ! ldconfig -p 2>/dev/null | grep -q "libasound.so" && ! pacman -Qi alsa-lib &>/dev/null; then
    missing+=("alsa-lib")
  fi

  if [ ${#missing[@]} -gt 0 ]; then
    echo "Error: Missing runtime dependencies:" >&2
    for dep in "${missing[@]}"; do
      echo "  - $dep" >&2
    done
    echo "" >&2
    echo "Install with:" >&2
    if [ -f /etc/arch-release ]; then
      echo "  sudo pacman -S xdotool alsa-lib" >&2
    else
      echo "  sudo apt install libxdo-dev libasound2-dev" >&2
    fi
    exit 1
  fi
}

detect_distro() {
  if [ -f /etc/arch-release ]; then
    echo "arch"
  elif [ -f /etc/debian_version ] || [ -f /etc/ubuntu-version ]; then
    echo "ubuntu"
  else
    echo "ubuntu"
  fi
}

get_latest_release() {
  curl -s "https://api.github.com/repos/$REPO/releases/latest" | grep '"tag_name":' | sed -E 's/.*"([^"]+)".*/\1/'
}

detect_gpu() {
  if command -v nvidia-smi &>/dev/null; then
    echo "cuda"
  elif command -v vulkaninfo &>/dev/null || [ -d /usr/share/vulkan ]; then
    echo "vulkan"
  else
    echo "cpu"
  fi
}

VERSION="${1:-$(get_latest_release)}"
GPU_BACKEND=$(detect_gpu)
# turbo needs a GPU to be fast; medium is the better CPU default.
MODEL_SIZE=$([ "$GPU_BACKEND" = cpu ] && echo medium || echo turbo)
DISTRO="${VYPE_DISTRO:-$(detect_distro)}"
ARCH="x86_64"

check_runtime_deps

echo "Installing vype $VERSION ($GPU_BACKEND backend, $DISTRO)..."

TEMP_DIR=$(mktemp -d)
trap "rm -rf $TEMP_DIR" EXIT

TARBALL="vype-$VERSION-$ARCH-$DISTRO-$GPU_BACKEND.tar.gz"
URL="https://github.com/$REPO/releases/download/$VERSION/$TARBALL"

echo "Downloading $URL..."
curl -fsSL "$URL" -o "$TEMP_DIR/$TARBALL"

mkdir -p "$INSTALL_DIR"
tar -xzf "$TEMP_DIR/$TARBALL" -C "$INSTALL_DIR"
chmod +x "$INSTALL_DIR/vyped"

if [ -f "$INSTALL_DIR/vypec" ]; then
  chmod +x "$INSTALL_DIR/vypec"
fi

SYSTEMD_DIR="$HOME/.config/systemd/user"
mkdir -p "$SYSTEMD_DIR"

INSTALL_DIR_ABS=$(realpath "$INSTALL_DIR")

cat >"$SYSTEMD_DIR/vype.service" <<EOF
[Unit]
Description=Vype speech-to-text keyboard
After=graphical-session.target default.target sound.target
Wants=graphical-session.target
StartLimitBurst=3
StartLimitIntervalSec=60

[Service]
Type=simple
ExecStart=/bin/sh -c 'export DISPLAY="\${DISPLAY:-:0}"; if [ -z "\$XAUTHORITY" ] || [ ! -r "\$XAUTHORITY" ]; then for c in /tmp/xauth_* "\$HOME/.Xauthority" "\$XDG_RUNTIME_DIR/Xauthority"; do [ -r "\$c" ] && export XAUTHORITY="\$c" && break; done; fi; exec $INSTALL_DIR_ABS/vyped -s $MODEL_SIZE -k F9'
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
EOF

echo ""
echo "Installed vyped to $INSTALL_DIR/vyped"
if [ -f "$INSTALL_DIR/vypec" ]; then
  echo "Installed vypec to $INSTALL_DIR/vypec"
fi
echo "Systemd service installed to $SYSTEMD_DIR/vype.service"
echo ""
echo "To enable and start the service:"
echo "  systemctl --user enable vype"
echo "  systemctl --user start vype"
echo ""
echo "Make sure $INSTALL_DIR is in your PATH."
echo "Add to PATH: export PATH=\"\$PATH:$INSTALL_DIR\""
