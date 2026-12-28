#!/usr/bin/env bash
set -euo pipefail

VERSION=""
BUNDLES="appimage,deb"
SKIP_UI_BUILD="false"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)
      if [[ $# -lt 2 || -z "${2:-}" ]]; then
        echo "Missing value for $1" >&2
        exit 1
      fi
      VERSION="$2"
      shift 2
      ;;
    --bundles)
      if [[ $# -lt 2 || -z "${2:-}" ]]; then
        echo "Missing value for $1" >&2
        exit 1
      fi
      BUNDLES="$2"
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

TAURI_CONF_VERSION="$(REPO_ROOT="$REPO_ROOT" node -p "require(process.env.REPO_ROOT + '/src-tauri/tauri.conf.json').version")"
if [[ -z "$VERSION" ]]; then
  VERSION="$TAURI_CONF_VERSION"
fi
VERSION="$(printf '%s' "$VERSION" | tr -d '[:space:]')"
if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "Invalid version format '$VERSION'. Expected semantic version such as 0.2.0." >&2
  exit 1
fi
if [[ "$VERSION" != "$TAURI_CONF_VERSION" ]]; then
  echo "Requested version '$VERSION' does not match src-tauri/tauri.conf.json version '$TAURI_CONF_VERSION'." >&2
  exit 1
fi

IFS=',' read -r -a RAW_REQUESTED_BUNDLES <<< "$BUNDLES"
REQUESTED_BUNDLES=()
for raw_bundle in "${RAW_REQUESTED_BUNDLES[@]}"; do
  bundle="$(printf '%s' "$raw_bundle" | tr '[:upper:]' '[:lower:]' | tr -d '[:space:]')"
  if [[ -z "$bundle" ]]; then
    continue
  fi
  case "$bundle" in
    appimage|deb)
      REQUESTED_BUNDLES+=("$bundle")
      ;;
    *)
      echo "Unsupported Linux bundle requested: $bundle" >&2
      exit 1
      ;;
  esac
done
if (( ${#REQUESTED_BUNDLES[@]} == 0 )); then
  echo "No bundles requested. Specify one or more of: appimage, deb." >&2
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

SKIP_BUILD_CONFIG=""
cleanup_tmp() {
  if [[ -n "$SKIP_BUILD_CONFIG" && -f "$SKIP_BUILD_CONFIG" ]]; then
    rm -f "$SKIP_BUILD_CONFIG"
  fi
}
trap cleanup_tmp EXIT

if [[ "$SKIP_UI_BUILD" == "true" ]]; then
  if [[ ! -f "$UI_DIR/dist/index.html" ]]; then
    echo "Missing prebuilt UI asset at $UI_DIR/dist/index.html. Run 'npm run build' in ui/ first or omit --skip-ui-build." >&2
    exit 1
  fi
  SKIP_BUILD_CONFIG="$(mktemp)"
  printf '%s' '{"build":{"beforeBuildCommand":""}}' > "$SKIP_BUILD_CONFIG"
  (cd "$REPO_ROOT" && "$TAURI_CLI" build --bundles "$BUNDLES" --config "$SKIP_BUILD_CONFIG")
else
  (cd "$REPO_ROOT" && "$TAURI_CLI" build --bundles "$BUNDLES")
fi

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

chmod 644 "$STAGING_DIR/portable.flag" "$STAGING_DIR/LICENSE" "$STAGING_DIR/THIRD_PARTY_LICENSES.txt" "$STAGING_DIR/README-PORTABLE.txt"

PORTABLE_ARCHIVE="$RELEASE_DIR/SpeedIA-${VERSION}-linux-${ARCH}-portable.tar.gz"
tar --owner=0 --group=0 -C "$DIST_ROOT/staging" -czf "$PORTABLE_ARCHIVE" "SpeedIA-${VERSION}-linux-${ARCH}-portable"

# Build & package standalone speedia-cli tarball
(cd "$REPO_ROOT" && cargo build --release --locked -p speedia-cli)
CLI_BIN_PATH="$TARGET_RELEASE_DIR/speedia-cli"
if [[ ! -f "$CLI_BIN_PATH" ]]; then
  echo "Expected CLI release binary not found at $CLI_BIN_PATH" >&2
  exit 1
fi
CLI_STAGING_DIR="$DIST_ROOT/staging/SpeedIA-${VERSION}-linux-${ARCH}-cli"
rm -rf "$CLI_STAGING_DIR"
mkdir -p "$CLI_STAGING_DIR"
cp -f "$CLI_BIN_PATH" "$CLI_STAGING_DIR/speedia-cli"
chmod 755 "$CLI_STAGING_DIR/speedia-cli"
cp -f "$REPO_ROOT/LICENSE" "$CLI_STAGING_DIR/LICENSE"
cp -f "$REPO_ROOT/THIRD_PARTY_LICENSES.txt" "$CLI_STAGING_DIR/THIRD_PARTY_LICENSES.txt"
cat > "$CLI_STAGING_DIR/README-CLI.txt" <<EOF
SpeedIA CLI v${VERSION} — Standalone Linux (${ARCH}) Binary
==========================================================

English:
- Run \`./speedia-cli info\` or \`./speedia-cli --help\` to inspect hardware, plan models, run benchmarks, or export \`speedia-hw-profile\` v1 JSON (\`./speedia-cli hw-profile\`).
- Verify downloaded files against \`SHA256SUMS.txt\` on GitHub Releases before executing.

Español:
- Ejecuta \`./speedia-cli info\` o \`./speedia-cli --help\` para detectar hardware, planificar modelos, ejecutar benchmarks o exportar el perfil \`speedia-hw-profile\` v1 (\`./speedia-cli hw-profile\`).
- Verifica los archivos descargados contra \`SHA256SUMS.txt\` en GitHub Releases antes de ejecutarlos.
EOF
chmod 644 "$CLI_STAGING_DIR/LICENSE" "$CLI_STAGING_DIR/THIRD_PARTY_LICENSES.txt" "$CLI_STAGING_DIR/README-CLI.txt"
CLI_ARCHIVE="$RELEASE_DIR/SpeedIA-${VERSION}-linux-${ARCH}-cli.tar.gz"
tar --owner=0 --group=0 -C "$DIST_ROOT/staging" -czf "$CLI_ARCHIVE" "SpeedIA-${VERSION}-linux-${ARCH}-cli"

BUNDLE_ROOT="$TARGET_RELEASE_DIR/bundle"
for bundle in "${REQUESTED_BUNDLES[@]}"; do
  case "$bundle" in
    appimage)
      shopt -s nullglob
      matches=("$BUNDLE_ROOT/appimage"/*"$VERSION"*.AppImage)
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
      shopt -u nullglob
      if (( ${#matches[@]} != 1 )); then
        echo "Expected DEB package for version $VERSION in $BUNDLE_ROOT/deb (found ${#matches[@]})." >&2
        exit 1
      fi
      cp -f "${matches[0]}" "$RELEASE_DIR/SpeedIA-${VERSION}-linux-${ARCH}.deb"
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
