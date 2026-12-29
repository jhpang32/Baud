#!/usr/bin/env bash
set -euo pipefail

# Build a native macOS `.app` bundle (`target/release/Baud.app`) so launching Baud from
# Finder, Spotlight, or `/Applications` opens the GUI directly without spawning Terminal.app.
#
# Usage:
#   ./scripts/bundle_macos.sh                                   # builds release binary + Baud.app
#   ./scripts/bundle_macos.sh --skip-build                      # packages existing target/release/baud
#   ./scripts/bundle_macos.sh --target x86_64-apple-darwin      # cross-compiles & packages target/<triple>/release/Baud.app
#   ./scripts/bundle_macos.sh --version 0.3.0 --dmg dist/Baud.dmg

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "error: bundle_macos.sh must be run on macOS" >&2
    exit 1
fi

CALLER_PWD="$PWD"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

SKIP_BUILD=0
TARGET=""
VERSION_OVERRIDE=""
DMG_OUT=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --skip-build)
            SKIP_BUILD=1
            shift
            ;;
        --target)
            if [[ $# -lt 2 ]]; then
                echo "error: --target requires a Rust target triple" >&2
                exit 1
            fi
            TARGET="$2"
            shift 2
            ;;
        --version)
            if [[ $# -lt 2 ]]; then
                echo "error: --version requires a version string" >&2
                exit 1
            fi
            VERSION_OVERRIDE="${2#v}"
            shift 2
            ;;
        --dmg)
            if [[ $# -lt 2 ]]; then
                echo "error: --dmg requires an output .dmg path" >&2
                exit 1
            fi
            DMG_OUT="$2"
            shift 2
            ;;
        -h|--help)
            echo "Usage: $0 [--skip-build] [--target <triple>] [--version <ver>] [--dmg <path>]"
            exit 0
            ;;
        *)
            echo "error: unknown argument '$1'" >&2
            exit 1
            ;;
    esac
done

if [[ -n "$DMG_OUT" && "$DMG_OUT" != /* ]]; then
    DMG_OUT="$CALLER_PWD/$DMG_OUT"
fi

cd "$ROOT_DIR"

VERSION="${VERSION_OVERRIDE:-$(awk -F'"' '/^version *= *"/ { print $2; exit }' Cargo.toml)}"
if [[ -z "$VERSION" ]]; then
    VERSION="0.3.0"
fi

if [[ -n "$TARGET" ]]; then
    RELEASE_DIR="$ROOT_DIR/target/${TARGET}/release"
else
    RELEASE_DIR="$ROOT_DIR/target/release"
fi

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"
if [[ "$SKIP_BUILD" -eq 0 ]]; then
    echo "==> Building release binary (baud v${VERSION}${TARGET:+, target=${TARGET}})..."
    if [[ -n "$TARGET" ]]; then
        cargo build --release --locked --target "$TARGET"
    else
        cargo build --release --locked
    fi
fi

BIN_PATH="$RELEASE_DIR/Baud"
if [[ ! -f "$BIN_PATH" && -f "$RELEASE_DIR/baud" ]]; then
    BIN_PATH="$RELEASE_DIR/baud"
fi
if [[ ! -f "$BIN_PATH" ]]; then
    echo "error: release binary not found at $BIN_PATH" >&2
    exit 1
fi

APP_BUNDLE="$RELEASE_DIR/Baud.app"

# Stage inside a temporary directory and move atomically into `target/release/Baud.app`
# so Finder / LaunchServices never caches an incomplete bundle with a generic blank icon.
TMP_DIR="$(mktemp -d /tmp/baud-bundle.XXXXXX)"
trap 'rm -rf "$TMP_DIR"' EXIT

STAGE_BUNDLE="$TMP_DIR/Baud.app"
CONTENTS_DIR="$STAGE_BUNDLE/Contents"
MACOS_DIR="$CONTENTS_DIR/MacOS"
RESOURCES_DIR="$CONTENTS_DIR/Resources"

echo "==> Assembling $APP_BUNDLE..."
mkdir -p "$MACOS_DIR" "$RESOURCES_DIR"
cp "$BIN_PATH" "$MACOS_DIR/baud"
chmod +x "$MACOS_DIR/baud"

# Generate an Apple HIG-padded multi-resolution `.icns` directly from `assets/baud.png`.
SCALED_PNG="$TMP_DIR/scaled.png"
PADDED_PNG="$TMP_DIR/padded_1024.png"
ICONSET_DIR="$TMP_DIR/Baud.iconset"
mkdir -p "$ICONSET_DIR"

# `assets/baud.png` is full-bleed (496/512 opaque). Scaling to 844x844 inside a transparent
# 1024x1024 canvas yields an ~818/1024 (~80.0%) squircle matching native macOS Dock icons.
sips -z 844 844 "$ROOT_DIR/assets/baud.png" --out "$SCALED_PNG" >/dev/null

python3 - "$SCALED_PNG" "$PADDED_PNG" <<'PY'
import struct, sys, zlib

src_path, dst_path = sys.argv[1], sys.argv[2]
with open(src_path, "rb") as f:
    data = f.read()

assert data[:8] == b"\x89PNG\r\n\x1a\n", "expected PNG input"
pos = 8
idat = bytearray()
width = height = bit_depth = color_type = 0
while pos < len(data):
    length = struct.unpack(">I", data[pos:pos + 4])[0]
    ctype = data[pos + 4:pos + 8]
    chunk = data[pos + 8:pos + 8 + length]
    pos += 12 + length
    if ctype == b"IHDR":
        width, height, bit_depth, color_type = struct.unpack(">IIBB", chunk[:10])
    elif ctype == b"IDAT":
        idat.extend(chunk)

assert bit_depth == 8 and color_type == 6, f"expected 8-bit RGBA PNG, got bd={bit_depth} ct={color_type}"
raw = zlib.decompress(bytes(idat))
bpp = 4
stride = width * bpp
prev = bytearray(stride)
rows = []
idx = 0
for _ in range(height):
    ftype = raw[idx]
    idx += 1
    row = bytearray(raw[idx:idx + stride])
    idx += stride
    if ftype == 1:
        for x in range(bpp, stride):
            row[x] = (row[x] + row[x - bpp]) & 0xFF
    elif ftype == 2:
        for x in range(stride):
            row[x] = (row[x] + prev[x]) & 0xFF
    elif ftype == 3:
        for x in range(stride):
            a = row[x - bpp] if x >= bpp else 0
            row[x] = (row[x] + ((a + prev[x]) >> 1)) & 0xFF
    elif ftype == 4:
        for x in range(stride):
            a = row[x - bpp] if x >= bpp else 0
            b = prev[x]
            c = prev[x - bpp] if x >= bpp else 0
            p = a + b - c
            pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
            pr = a if pa <= pb and pa <= pc else (b if pb <= pc else c)
            row[x] = (row[x] + pr) & 0xFF
    rows.append(row)
    prev = row

canvas = 1024
off_x = (canvas - width) // 2
off_y = (canvas - height) // 2
out_raw = bytearray()
empty_row = b"\x00" * (canvas * bpp)
left_pad = b"\x00" * (off_x * bpp)
right_pad = b"\x00" * ((canvas - width - off_x) * bpp)

for y in range(canvas):
    out_raw.append(0)  # filter type 0 (None)
    sy = y - off_y
    if 0 <= sy < height:
        out_raw.extend(left_pad)
        out_raw.extend(rows[sy])
        out_raw.extend(right_pad)
    else:
        out_raw.extend(empty_row)

def png_chunk(ctype: bytes, payload: bytes) -> bytes:
    crc = zlib.crc32(ctype + payload) & 0xFFFFFFFF
    return struct.pack(">I", len(payload)) + ctype + payload + struct.pack(">I", crc)

ihdr = struct.pack(">IIBBBBB", canvas, canvas, 8, 6, 0, 0, 0)
compressed = zlib.compress(bytes(out_raw), level=6)
with open(dst_path, "wb") as f:
    f.write(b"\x89PNG\r\n\x1a\n")
    f.write(png_chunk(b"IHDR", ihdr))
    f.write(png_chunk(b"IDAT", compressed))
    f.write(png_chunk(b"IEND", b""))
PY

for size in 16 32 128 256 512; do
    size2x=$((size * 2))
    sips -z "$size" "$size" "$PADDED_PNG" --out "$ICONSET_DIR/icon_${size}x${size}.png" >/dev/null
    sips -z "$size2x" "$size2x" "$PADDED_PNG" --out "$ICONSET_DIR/icon_${size}x${size}@2x.png" >/dev/null
done

iconutil -c icns "$ICONSET_DIR" -o "$RESOURCES_DIR/Baud.icns"

cat > "$CONTENTS_DIR/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>Baud</string>
    <key>CFBundleExecutable</key>
    <string>baud</string>
    <key>CFBundleIconFile</key>
    <string>Baud.icns</string>
    <key>CFBundleIdentifier</key>
    <string>io.github.jhpang32.baud</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>Baud</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>${MACOSX_DEPLOYMENT_TARGET}</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
</dict>
</plist>
PLIST

echo "==> Ad-hoc signing $APP_BUNDLE..."
codesign --force --deep --sign - "$STAGE_BUNDLE"

rm -rf "$APP_BUNDLE"
mv "$STAGE_BUNDLE" "$APP_BUNDLE"
touch "$APP_BUNDLE"

LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
if [[ -x "$LSREGISTER" ]]; then
    "$LSREGISTER" -f "$APP_BUNDLE" >/dev/null 2>&1 || true
fi

if [[ -n "$DMG_OUT" ]]; then
    DMG_STAGE="$TMP_DIR/dmg-stage"
    mkdir -p "$DMG_STAGE" "$(dirname "$DMG_OUT")"
    cp -R "$APP_BUNDLE" "$DMG_STAGE/Baud.app"
    ln -s /Applications "$DMG_STAGE/Applications"
    rm -f "$DMG_OUT"

    echo "==> Creating disk image $DMG_OUT..."
    for attempt in 1 2 3; do
        if hdiutil create -volname "Baud" -srcfolder "$DMG_STAGE" -ov -format UDZO -imagekey zlib-level=9 "$DMG_OUT" >/dev/null; then
            break
        fi
        if [[ "$attempt" -eq 3 ]]; then
            echo "error: hdiutil failed to create $DMG_OUT after 3 attempts" >&2
            exit 1
        fi
        echo "    hdiutil busy (attempt $attempt/3), retrying in 2s..." >&2
        sleep 2
    done
    echo "==> Done: $DMG_OUT"
else
    echo "==> Done: $APP_BUNDLE"
    echo "    Launch directly: open \"$APP_BUNDLE\""
    echo "    Install locally: cp -R \"$APP_BUNDLE\" /Applications/"
fi
