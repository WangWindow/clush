#!/usr/bin/env bash
# Build/package a release bundle:
#   clush (static musl) + mihomo core.
#
# Environment:
#   TARGET        Rust target triple (default: x86_64-unknown-linux-musl)
#   MIHOMO_TAG    mihomo release tag to download (default: v1.19.36)
#   CORE_BIN      existing mihomo binary to bundle instead of downloading
#   BIN           existing clush binary (default: target/$TARGET/release/clush)
#   BUNDLE        output directory / archive name (default: clush-linux-<arch>)
#   SKIP_BUILD=1  fail instead of building when BIN is missing
#   MUSL_CC       C compiler for x86_64 musl builds (default: musl-gcc)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)"
TARGET="${TARGET:-x86_64-unknown-linux-musl}"
MIHOMO_TAG="${MIHOMO_TAG:-v1.19.36}"
BIN="${BIN:-${CARGO_TARGET_DIR:-$ROOT/target}/$TARGET/release/clush}"

case "$TARGET" in
  x86_64-*) ARCH="x86_64" ;;
  aarch64-*) ARCH="aarch64" ;;
  *) echo "unsupported TARGET for packaging: $TARGET" >&2; exit 1 ;;
esac

BUNDLE="${BUNDLE:-clush-linux-$ARCH}"
DIST="${DIST:-$ROOT/dist}"
# The staging directory is replaced on each build. Never accept a path here.
if [[ "$BUNDLE" == */* || "$BUNDLE" == .* || "$BUNDLE" == -* ]]; then
  echo "error: BUNDLE must be a single directory name without a leading dot or dash" >&2
  exit 1
fi
STAGE="$DIST/$BUNDLE"

if [ ! -x "$BIN" ]; then
  if [ "${SKIP_BUILD:-0}" = "1" ]; then
    echo "error: $BIN not found (SKIP_BUILD=1)" >&2
    exit 1
  fi
  echo "==> building clush for $TARGET"
  CC_VAR="CC_$(echo "$TARGET" | tr '-' '_')"
  if [ "$ARCH" = "x86_64" ]; then
    env "$CC_VAR=${MUSL_CC:-musl-gcc}" cargo build --release --locked --target "$TARGET"
  else
    # Cross toolchain variables (CC_<target>, CARGO_TARGET_<TARGET>_LINKER) are
    # expected to be provided in the environment for non-native builds.
    cargo build --release --locked --target "$TARGET"
  fi
fi

rm -rf -- "$STAGE"
mkdir -p -- "$STAGE"
install -m 0755 "$BIN" "$STAGE/clush"

if [ -n "${CORE_BIN:-}" ]; then
  echo "==> bundling provided core: $CORE_BIN"
  install -m 0755 "$CORE_BIN" "$STAGE/mihomo"
else
  case "$ARCH" in
    x86_64) CORE_ASSET="mihomo-linux-amd64-compatible-${MIHOMO_TAG}.gz" ;;
    aarch64) CORE_ASSET="mihomo-linux-arm64-${MIHOMO_TAG}.gz" ;;
  esac
  CORE_URL="https://github.com/MetaCubeX/mihomo/releases/download/${MIHOMO_TAG}/${CORE_ASSET}"
  echo "==> downloading mihomo core: $CORE_URL"
  TMPDIR_PKG="$(mktemp -d)"
  trap 'rm -rf "$TMPDIR_PKG"' EXIT
  curl -fL --retry 3 --connect-timeout 15 -o "$TMPDIR_PKG/core.gz" "$CORE_URL"
  gzip -dc "$TMPDIR_PKG/core.gz" > "$STAGE/mihomo"
  chmod 0755 "$STAGE/mihomo"
  rm -rf "$TMPDIR_PKG"
  trap - EXIT
fi

cp README.md LICENSE config.example.toml "$STAGE/"
cat > "$STAGE/RELEASE.txt" <<EOF
clush ${VERSION} (${TARGET})
built: $(date -u +%Y-%m-%dT%H:%M:%SZ)

Frontend : clush  (static musl binary, clap CLI + ratatui TUI)
Kernel   : mihomo ${MIHOMO_TAG}  (./mihomo)

Quick start:
  ./clush doctor
  ./clush sub add --name Main "https://example.com/subscription" --use
  ./clush geo update geoip
  ./clush start
  ./clush
  ./clush stop

The frontend only uses the mihomo core. It looks for ./mihomo next to itself
and then mihomo on PATH. Override with --core, CLUSH_CORE or core.path.
EOF

if [[ "$(uname -m)" == "$ARCH" ]]; then
  echo "==> smoke test"
  "$STAGE/clush" --version
  "$STAGE/mihomo" -v | sed -n '1p'
else
  echo "==> cross-build: checking target architecture without executing binaries"
  case "$ARCH" in
    x86_64) MACHINE=x86-64 ;;
    aarch64) MACHINE=aarch64 ;;
  esac
  for binary in clush mihomo; do
    if [[ "$(LC_ALL=C file -b "$STAGE/$binary")" != *"$MACHINE"* ]]; then
      echo "error: $binary has the wrong architecture (expected $ARCH)" >&2
      exit 1
    fi
  done
fi

mkdir -p "$DIST"
tar -C "$DIST" -czf "$DIST/$BUNDLE.tar.gz" "$BUNDLE"
(
  cd "$DIST"
  sha256sum "$BUNDLE.tar.gz" > "$BUNDLE.tar.gz.sha256"
)
echo "==> packaged:"
ls -lh -- "$DIST/$BUNDLE.tar.gz" "$DIST/$BUNDLE.tar.gz.sha256"
