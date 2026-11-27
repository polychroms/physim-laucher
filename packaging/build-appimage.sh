#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="${1:-$(sed -n 's/^version = "\([^"]*\)"/\1/p' "${ROOT_DIR}/Cargo.toml" | head -n 1)}"
ARCH_NAME="$(uname -m)"
case "$ARCH_NAME" in
  x86_64|amd64) APPIMAGE_ARCH="x86_64" ;;
  aarch64|arm64) APPIMAGE_ARCH="aarch64" ;;
  *)
    echo "Unsupported architecture for AppImage: ${ARCH_NAME}" >&2
    exit 1
    ;;
esac

DIST_DIR="${ROOT_DIR}/dist"
APPDIR="${ROOT_DIR}/AppDir"
BIN_PATH="${ROOT_DIR}/target/release/physim-launcher"
OUT_APPIMAGE="${DIST_DIR}/Physim_Launcher-${VERSION}-${APPIMAGE_ARCH}.AppImage"
TOOL_CACHE="/tmp/appimagetool-${APPIMAGE_ARCH}.AppImage"

cargo build --release --manifest-path "${ROOT_DIR}/Cargo.toml"

rm -rf "$APPDIR"
mkdir -p \
  "${APPDIR}/usr/bin" \
  "${APPDIR}/usr/share/applications" \
  "${APPDIR}/usr/share/icons/hicolor/256x256/apps" \
  "${APPDIR}/usr/share/icons/hicolor/scalable/apps" \
  "$DIST_DIR"

install -m 755 "$BIN_PATH" "${APPDIR}/usr/bin/physim-launcher"
install -m 755 "${ROOT_DIR}/packaging/AppRun" "${APPDIR}/AppRun"
install -m 644 "${ROOT_DIR}/packaging/physim-launcher.desktop" "${APPDIR}/physim-launcher.desktop"
install -m 644 "${ROOT_DIR}/packaging/physim-launcher.desktop" "${APPDIR}/usr/share/applications/physim-launcher.desktop"
install -m 644 "${ROOT_DIR}/assets/physim-launcher.png" "${APPDIR}/physim-launcher.png"
ln -sf "physim-launcher.png" "${APPDIR}/.DirIcon"
install -m 644 "${ROOT_DIR}/assets/physim-launcher.png" "${APPDIR}/usr/share/icons/hicolor/256x256/apps/physim-launcher.png"
install -m 644 "${ROOT_DIR}/assets/physim-launcher.svg" "${APPDIR}/usr/share/icons/hicolor/scalable/apps/physim-launcher.svg"

if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "${APPDIR}/physim-launcher.desktop"
fi

if ! command -v appimagetool >/dev/null 2>&1 && [ ! -x "$TOOL_CACHE" ]; then
  echo "Downloading appimagetool-${APPIMAGE_ARCH}.AppImage..."
  curl -fsSL --retry 4 --retry-delay 1 -o "$TOOL_CACHE" \
    "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${APPIMAGE_ARCH}.AppImage"
  chmod +x "$TOOL_CACHE"
fi

TOOL_BIN="$(command -v appimagetool || echo "$TOOL_CACHE")"
ARCH="${APPIMAGE_ARCH}" APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL_BIN" "$APPDIR" "$OUT_APPIMAGE"
chmod +x "$OUT_APPIMAGE"
rm -rf "$APPDIR"
echo "Built AppImage: $OUT_APPIMAGE"
