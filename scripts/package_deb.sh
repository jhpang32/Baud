#!/usr/bin/env bash
set -euo pipefail

# Packages a compiled Linux `baud` binary into a Debian/Ubuntu/Raspberry Pi OS `.deb` package
# complete with desktop entry, hicolor icons, and declared runtime shared-library dependencies.
#
# Usage:
#   ./scripts/package_deb.sh \
#     --binary target/aarch64-unknown-linux-gnu/release/Baud \
#     --arch arm64 \
#     --version 0.3.0 \
#     --output dist/Baud-0.3.0-linux-arm64.deb

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

BINARY=""
DEB_ARCH=""
VERSION=""
OUTPUT=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --binary)
      if [[ $# -lt 2 ]]; then
        echo "Error: --binary requires a file path" >&2
        exit 1
      fi
      BINARY="$2"
      shift 2
      ;;
    --arch)
      if [[ $# -lt 2 ]]; then
        echo "Error: --arch requires amd64 or arm64" >&2
        exit 1
      fi
      DEB_ARCH="$2"
      shift 2
      ;;
    --version)
      if [[ $# -lt 2 ]]; then
        echo "Error: --version requires a version string" >&2
        exit 1
      fi
      VERSION="$2"
      shift 2
      ;;
    --output)
      if [[ $# -lt 2 ]]; then
        echo "Error: --output requires an output .deb path" >&2
        exit 1
      fi
      OUTPUT="$2"
      shift 2
      ;;
    -h|--help)
      sed -n '3,13p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

if [[ -z "${BINARY}" || -z "${DEB_ARCH}" || -z "${OUTPUT}" ]]; then
  echo "Error: --binary, --arch (amd64|arm64), and --output are required." >&2
  exit 1
fi

if [[ ! -f "${BINARY}" ]]; then
  echo "Error: binary not found at ${BINARY}" >&2
  exit 1
fi

if [[ -z "${VERSION}" ]]; then
  VERSION="$(awk -F'"' '/^version *= *"/ { print $2; exit }' "${REPO_ROOT}/Cargo.toml")"
fi
VERSION="${VERSION#v}"
# Debian dpkg sorts `~` lower than final releases (e.g., `0.2.0~rc.1 < 0.2.0`),
# whereas `-` is a Debian revision (`0.2.0-rc.1 > 0.2.0`). Strip semver `+build` metadata too.
DEB_VERSION="${VERSION%%+*}"
DEB_VERSION="${DEB_VERSION/-/\~}"

case "${DEB_ARCH}" in
  amd64|arm64) ;;
  x86_64) DEB_ARCH="amd64" ;;
  aarch64) DEB_ARCH="arm64" ;;
  *)
    echo "Error: unsupported Debian architecture '${DEB_ARCH}' (expected amd64 or arm64)." >&2
    exit 1
    ;;
esac

STAGE="$(mktemp -d)"
trap 'rm -rf "${STAGE}"' EXIT

mkdir -p \
  "${STAGE}/DEBIAN" \
  "${STAGE}/usr/bin" \
  "${STAGE}/usr/share/applications" \
  "${STAGE}/usr/share/icons/hicolor/512x512/apps" \
  "${STAGE}/usr/share/icons/hicolor/64x64/apps" \
  "${STAGE}/usr/share/doc/baud"

install -m 0755 "${BINARY}" "${STAGE}/usr/bin/baud"
install -m 0644 "${REPO_ROOT}/assets/baud.png" "${STAGE}/usr/share/icons/hicolor/512x512/apps/baud.png"
install -m 0644 "${REPO_ROOT}/assets/baud-64.png" "${STAGE}/usr/share/icons/hicolor/64x64/apps/baud.png"
install -m 0644 "${REPO_ROOT}/LICENSE" "${STAGE}/usr/share/doc/baud/copyright"

cat > "${STAGE}/usr/share/applications/baud.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Baud
GenericName=Serial Port Workbench
Comment=High-performance, low-memory multi-session serial port debugging workbench
Exec=/usr/bin/baud %F
Icon=baud
Terminal=false
Categories=Development;Utility;Electronics;
Keywords=serial;uart;terminal;hex;modem;embedded;log;
MimeType=text/plain;
StartupWMClass=baud
EOF
chmod 0644 "${STAGE}/usr/share/applications/baud.desktop"

INSTALLED_SIZE="$(du -sk "${STAGE}/usr" | awk '{ print $1 }')"

cat > "${STAGE}/DEBIAN/control" <<EOF
Package: baud
Version: ${DEB_VERSION}
Section: utils
Priority: optional
Architecture: ${DEB_ARCH}
Installed-Size: ${INSTALLED_SIZE}
Maintainer: jhpang32 <jhpang32@gmail.com>
Homepage: https://github.com/jhpang32/Baud
Depends: libc6 (>= 2.35), libudev1, libfontconfig1, libfreetype6, libx11-6, libx11-xcb1, libxcb1, libxcb-shape0, libxcb-xfixes0, libxcb-render0, libxcb-present0, libxcb-shm0, libxcb-randr0, libxcb-xkb1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libvulkan1
Recommends: mesa-vulkan-drivers
Description: High-performance multi-session serial port debugging workbench
 Baud is a lightweight, low-memory, disk-backed serial port debugging workbench
 built with Rust and GPUI. It features multi-tab split panes, flat-memory
 virtualized log streaming, pure-wire HEX receive view, an interactive
 VT100/ANSI terminal, ZMODEM/YMODEM/XMODEM file transfers, and offline .log
 viewing.
EOF
chmod 0644 "${STAGE}/DEBIAN/control"

cat > "${STAGE}/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
exit 0
EOF
chmod 0755 "${STAGE}/DEBIAN/postinst"

cat > "${STAGE}/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
exit 0
EOF
chmod 0755 "${STAGE}/DEBIAN/postrm"

mkdir -p "$(dirname "${OUTPUT}")"
dpkg-deb --root-owner-group --build "${STAGE}" "${OUTPUT}"
echo "Packaged ${OUTPUT}"
