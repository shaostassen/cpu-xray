#!/usr/bin/env bash
#
# Vendor the cpu-xray instrument into shaostassen.com.
#
# Copies the self-contained React/TypeScript components, scoped stylesheet, and
# compact SSR simulation/calibration bundle into src/components/cpu-xray/ so the
# portfolio site renders the full instrument statically under `output: 'export'`.
#
# Usage:
#   scripts/sync-to-site.sh [--apply] [path/to/site]
#
# Without --apply it reports drift via diff.

set -euo pipefail

APPLY=0
SITE_ARG=""

for arg in "$@"; do
  case "$arg" in
    --apply) APPLY=1 ;;
    -h | --help)
      sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *) SITE_ARG="$arg" ;;
  esac
done

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SITE_DIR="${SITE_ARG:-${SITE_DIR:-}}"

if [[ -z "$SITE_DIR" ]]; then
  echo "error: no site directory given." >&2
  echo "usage: scripts/sync-to-site.sh [--apply] /path/to/site" >&2
  exit 2
fi

if [[ ! -d "$SITE_DIR" ]]; then
  echo "error: site directory not found: $SITE_DIR" >&2
  exit 2
fi

DEST="$SITE_DIR/src/components/cpu-xray"
WASM_DEST="$SITE_DIR/public/wasm"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/components" "$STAGE/data" "$STAGE/lib"

cp "$REPO_ROOT/web/src/App.tsx" "$STAGE/App.tsx"
cp "$REPO_ROOT/web/src/types.ts" "$STAGE/types.ts"
cp "$REPO_ROOT/web/src/xray.css" "$STAGE/xray.css"
cp "$REPO_ROOT/web/src/components/"*.tsx "$STAGE/components/"
cp "$REPO_ROOT/web/src/lib/wasmProbe.ts" "$STAGE/lib/wasmProbe.ts"
cp "$REPO_ROOT/web/src/data/xray-bundle.json" "$STAGE/data/xray-bundle.json"

if [[ $APPLY -eq 1 ]]; then
  mkdir -p "$DEST" "$WASM_DEST"
  rsync -a --delete "$STAGE/" "$DEST/"
  cp "$REPO_ROOT/web/public/wasm/xray-core.wasm" "$WASM_DEST/xray-core.wasm"
  echo "synced cpu-xray instrument -> $DEST (+ $WASM_DEST/xray-core.wasm)"
else
  if [[ ! -d "$DEST" ]]; then
    echo "drift: $DEST does not exist (pass --apply to create)"
    exit 1
  fi
  diff -ru "$DEST" "$STAGE"
  cmp -s "$REPO_ROOT/web/public/wasm/xray-core.wasm" "$WASM_DEST/xray-core.wasm" || {
    echo "drift: $WASM_DEST/xray-core.wasm differs"
    exit 1
  }
fi
