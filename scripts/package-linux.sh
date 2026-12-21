#!/usr/bin/env bash
set -euo pipefail

VERSION=""
BUNDLES="appimage,deb"
SKIP_UI_BUILD="false"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)
      VERSION="${2:-}"
      shift 2
      ;;
    --bundles)
      BUNDLES="${2:-}"
      shift 2
      ;;
    --skip-ui-build)
      SKIP_UI_BUILD="true"
      shift
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
UI_DIR="$REPO_ROOT/ui"
TARGET_RELEASE_DIR="$REPO_ROOT/target/release"
DIST_ROOT="$REPO_ROOT/dist"

if [[ -z "$VERSION" ]]; then
  VERSION="$(REPO_ROOT="$REPO_ROOT" node -p "require(process.env.REPO_ROOT + '/src-tauri/tauri.conf.json').version")"
fi
VERSION="$(printf '%s' "$VERSION" | tr -d '[:space:]')"
if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "Invalid version format '$VERSION'. Expected semantic version such as 0.2.0." >&2
  exit 1
fi

RAW_ARCH="$(uname -m)"
case "$RAW_ARCH" in
  x86_64|amd64) ARCH="x64" ;;
  aarch64|arm64) ARCH="arm64" ;;
  *) ARCH="$RAW_ARCH" ;;
esac

STAGING_DIR="$DIST_ROOT/staging/SpeedIA-${VERSION}-linux-${ARCH}-portable"
RELEASE_DIR="$DIST_ROOT/release"

echo "Packaging SpeedIA v${VERSION} for Linux ${ARCH} (bundles: ${BUNDLES})..."

if [[ "$SKIP_UI_BUILD" != "true" ]]; then
  (cd "$UI_DIR" && npm run build)
fi

TAURI_CLI="$UI_DIR/node_modules/.bin/tauri"
if [[ ! -x "$TAURI_CLI" ]]; then
  echo "Tauri CLI not found at $TAURI_CLI. Run 'npm ci' inside ui/ first." >&2
  exit 1
fi

(cd "$REPO_ROOT" && "$TAURI_CLI" build --bundles "$BUNDLES")

BIN_PATH="$TARGET_RELEASE_DIR/speedia"
if [[ ! -f "$BIN_PATH" ]]; then
  echo "Expected release binary not found at $BIN_PATH" >&2
  exit 1
fi

rm -rf "$STAGING_DIR" "$RELEASE_DIR"
mkdir -p "$STAGING_DIR" "$RELEASE_DIR"

# Assemble portable directory (Section 4.1: portable.flag enables ./data/ next to speedia)
cp -f "$BIN_PATH" "$STAGING_DIR/speedia"
chmod 755 "$STAGING_DIR/speedia"
: > "$STAGING_DIR/portable.flag"
cp -f "$REPO_ROOT/LICENSE" "$STAGING_DIR/LICENSE"
cp -f "$REPO_ROOT/THIRD_PARTY_LICENSES.txt" "$STAGING_DIR/THIRD_PARTY_LICENSES.txt"

cat > "$STAGING_DIR/README-PORTABLE.txt" <<EOF
SpeedIA v${VERSION} — Portable Linux (${ARCH}) Edition
==================================================

English:
- Keep \`portable.flag\` in the same folder as \`speedia\`.
- All configuration, profiles, cache, logs, and downloaded llama.cpp engines are stored in \`./data/\`.
- Verify downloaded files against \`SHA256SUMS.txt\` on GitHub Releases before executing.

Español:
- Mantén \`portable.flag\` en la misma carpeta que \`speedia\`.
- Toda la configuración, perfiles, caché, logs y binarios de llama.cpp descargados se guardan en \`./data/\`.
- Verifica los archivos descargados contra \`SHA256SUMS.txt\` en GitHub Releases antes de ejecutarlos.
EOF

PORTABLE_ARCHIVE="$RELEASE_DIR/SpeedIA-${VERSION}-linux-${ARCH}-portable.tar.gz"
tar -C "$DIST_ROOT/staging" -czf "$PORTABLE_ARCHIVE" "SpeedIA-${VERSION}-linux-${ARCH}-portable"

BUNDLE_ROOT="$TARGET_RELEASE_DIR/bundle"
IFS=',' read -r -a REQUESTED_BUNDLES <<< "$BUNDLES"

for raw_bundle in "${REQUESTED_BUNDLES[@]}"; do
  bundle="$(printf '%s' "$raw_bundle" | tr '[:upper:]' '[:lower:]' | tr -d '[:space:]')"
  case "$bundle" in
    appimage)
      shopt -s nullglob
      matches=("$BUNDLE_ROOT/appimage"/*"$VERSION"*.AppImage)
      if (( ${#matches[@]} == 0 )); then
        all_appimages=("$BUNDLE_ROOT/appimage"/*.AppImage)
        if (( ${#all_appimages[@]} == 1 )); then
          matches=("${all_appimages[@]}")
        fi
      fi
      shopt -u nullglob
      if (( ${#matches[@]} != 1 )); then
        echo "Expected AppImage bundle for version $VERSION in $BUNDLE_ROOT/appimage (found ${#matches[@]})." >&2
        exit 1
      fi
      cp -f "${matches[0]}" "$RELEASE_DIR/SpeedIA-${VERSION}-linux-${ARCH}.AppImage"
      chmod 755 "$RELEASE_DIR/SpeedIA-${VERSION}-linux-${ARCH}.AppImage"
      ;;
    deb)
      shopt -s nullglob
      matches=("$BUNDLE_ROOT/deb"/*"$VERSION"*.deb)
      if (( ${#matches[@]} == 0 )); then
        all_debs=("$BUNDLE_ROOT/deb"/*.deb)
        if (( ${#all_debs[@]} == 1 )); then
          matches=("${all_debs[@]}")
        fi
      fi
      shopt -u nullglob
      if (( ${#matches[@]} != 1 )); then
        echo "Expected DEB package for version $VERSION in $BUNDLE_ROOT/deb (found ${#matches[@]})." >&2
        exit 1
      fi
      cp -f "${matches[0]}" "$RELEASE_DIR/SpeedIA-${VERSION}-linux-${ARCH}.deb"
      ;;
    "")
      ;;
    *)
      echo "Unsupported Linux bundle requested: $bundle" >&2
      exit 1
      ;;
  esac
done

CHECKSUM_FILE="$RELEASE_DIR/SHA256SUMS-linux.txt"
(
  cd "$RELEASE_DIR"
  shopt -s nullglob
  artifacts=()
  for f in *; do
    if [[ -f "$f" && "$f" != SHA256SUMS*.txt ]]; then
      artifacts+=("$f")
    fi
  done
  if (( ${#artifacts[@]} == 0 )); then
    echo "No Linux release artifacts were generated in $RELEASE_DIR" >&2
    exit 1
  fi
  : > "$CHECKSUM_FILE"
  while IFS= read -r artifact; do
    sha256sum "$artifact" >> "$CHECKSUM_FILE"
  done < <(LC_ALL=C printf '%s\n' "${artifacts[@]}" | sort)
)

echo "Linux release artifacts ready in ${RELEASE_DIR}:"
ls -la "$RELEASE_DIR"
echo ""
cat "$CHECKSUM_FILE"
