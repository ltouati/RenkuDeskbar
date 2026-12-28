#!/usr/bin/env bash
# Copyright 2026, RenkuOS Contributors.
# SPDX-License-Identifier: MIT
#
# Package RenkuDeskbar (GPUI app, CLI symlink, HVIF icon, Deskbar menu entry,
# and 5 .catkeys locales) as a standalone RenkuOS x86_64 .hpkg archive.

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="${VERSION:-0.1.0}"
if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+([~-][A-Za-z0-9.+]+)?$ ]]; then
  echo "Error: invalid VERSION '$VERSION' (expected semver like 0.1.0)" >&2
  exit 1
fi
HAIKU_BUILD="${HAIKU_BUILD:-$ROOT_DIR/../haiku-nvmm/generated.x86_64}"
TOOLS_DIR="$HAIKU_BUILD/objects/linux/x86_64/release/tools"

DB_BIN="${DB_BIN:-$ROOT_DIR/target/x86_64-unknown-haiku/release/renku-deskbar}"
PREFS_BIN="${PREFS_BIN:-$ROOT_DIR/target/x86_64-unknown-haiku/release/renku-deskbar-prefs}"
OUT_DIR="${OUT_DIR:-$ROOT_DIR/dist}"

PACKAGE_TOOL="${PACKAGE_TOOL:-}"
if [[ -z "$PACKAGE_TOOL" ]]; then
  if [[ -x "$TOOLS_DIR/package/package" ]]; then
    PACKAGE_TOOL="$TOOLS_DIR/package/package"
  elif command -v package >/dev/null 2>&1; then
    PACKAGE_TOOL="$(command -v package)"
  else
    echo "Error: Haiku 'package' tool not found (set PACKAGE_TOOL or HAIKU_BUILD)." >&2
    exit 1
  fi
fi

RC_TOOL="${RC_TOOL:-$TOOLS_DIR/rc/rc}"
XRES_TOOL="${XRES_TOOL:-$TOOLS_DIR/xres}"
RESATTR_TOOL="${RESATTR_TOOL:-$TOOLS_DIR/resattr/resattr}"
SETTYPE_TOOL="${SETTYPE_TOOL:-$TOOLS_DIR/settype}"

if [[ -d "$HAIKU_BUILD/objects/linux/lib" ]]; then
  export LD_LIBRARY_PATH="$HAIKU_BUILD/objects/linux/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi

for BIN in "$DB_BIN" "$PREFS_BIN"; do
  if [[ ! -f "$BIN" ]]; then
    echo "Error: missing binary $BIN. Build first with:" >&2
    echo "  cargo build -Z build-std=std,panic_unwind --release --target x86_64-unknown-haiku" >&2
    exit 1
  fi
  if command -v readelf >/dev/null 2>&1 && grep -q "R_X86_64_TPOFF" < <(readelf -rW "$BIN"); then
    echo "Error: $BIN contains R_X86_64_TPOFF relocations unsupported by Haiku runtime_loader" >&2
    exit 1
  fi
done

STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR"' EXIT

mkdir -p "$STAGE_DIR/apps"
mkdir -p "$STAGE_DIR/preferences"
mkdir -p "$STAGE_DIR/bin"
mkdir -p "$STAGE_DIR/data/deskbar/menu/Applications"
mkdir -p "$STAGE_DIR/data/deskbar/menu/Preferences"
mkdir -p "$STAGE_DIR/data/licenses"
mkdir -p "$STAGE_DIR/data/locale/catalogs/application/x-vnd.RenkuOS-Deskbar"
mkdir -p "$OUT_DIR"

cp "$DB_BIN" "$STAGE_DIR/apps/RenkuDeskbar"
chmod 0755 "$STAGE_DIR/apps/RenkuDeskbar"
cp "$PREFS_BIN" "$STAGE_DIR/preferences/RenkuDeskbar"
chmod 0755 "$STAGE_DIR/preferences/RenkuDeskbar"

if ! command -v python3 >/dev/null 2>&1; then
  echo "Error: python3 is required to embed/verify Haiku ELF resources." >&2
  exit 1
fi

embed_rdef() {
  local target_bin="$1"
  local rdef_file="$2"
  local expected_sig="$3"
  local backend=""
  if [[ -x "$RC_TOOL" && -x "$XRES_TOOL" ]]; then
    local rsrc_tmp
    rsrc_tmp="$(mktemp "$STAGE_DIR/res.XXXXXX.rsrc")"
    "$RC_TOOL" -o "$rsrc_tmp" "$rdef_file"
    "$XRES_TOOL" -o "$target_bin" "$rsrc_tmp"
    if [[ -x "$RESATTR_TOOL" ]]; then
      "$RESATTR_TOOL" -O -o "$target_bin" "$rsrc_tmp"
    fi
    if [[ -x "$SETTYPE_TOOL" ]]; then
      "$SETTYPE_TOOL" -t application/x-vnd.Be-elfexecutable "$target_bin"
    fi
    rm -f "$rsrc_tmp"
    backend="rc+xres"
  else
    python3 "$ROOT_DIR/scripts/embed-rdef.py" --require-bfs-attrs "$target_bin" "$rdef_file"
    backend="embed-rdef.py"
  fi
  python3 "$ROOT_DIR/scripts/embed-rdef.py" --verify "$target_bin" "$expected_sig" "$rdef_file"
  echo "[OK] Embedded & verified $(basename "$target_bin") resources via ${backend} (${expected_sig})"
}

embed_rdef "$STAGE_DIR/apps/RenkuDeskbar" \
  "$ROOT_DIR/packaging/RenkuDeskbar.rdef" \
  "application/x-vnd.RenkuOS-Deskbar"
embed_rdef "$STAGE_DIR/preferences/RenkuDeskbar" \
  "$ROOT_DIR/packaging/RenkuDeskbarPrefs.rdef" \
  "application/x-vnd.RenkuOS-DeskbarPrefs"

ln -sf "../apps/RenkuDeskbar" "$STAGE_DIR/bin/renku-deskbar"
ln -sf "../preferences/RenkuDeskbar" "$STAGE_DIR/bin/renku-deskbar-prefs"
ln -sf "../../../../apps/RenkuDeskbar" "$STAGE_DIR/data/deskbar/menu/Applications/RenkuDeskbar"
ln -sf "../../../../preferences/RenkuDeskbar" "$STAGE_DIR/data/deskbar/menu/Preferences/RenkuDeskbar"
cp "$ROOT_DIR/LICENSE" "$STAGE_DIR/data/licenses/MIT"
cp "$ROOT_DIR"/data/locale/catalogs/*.catkeys \
  "$STAGE_DIR/data/locale/catalogs/application/x-vnd.RenkuOS-Deskbar/"

sed "s/@VERSION@/$VERSION/g" "$ROOT_DIR/packaging/PackageInfo.in" > "$STAGE_DIR/.PackageInfo"

HPKG_PATH="$OUT_DIR/renku_deskbar-${VERSION}-1-x86_64.hpkg"
rm -f "$HPKG_PATH"
"$PACKAGE_TOOL" create -C "$STAGE_DIR" "$HPKG_PATH"
PKG_ATTRS="$("$PACKAGE_TOOL" list -a "$HPKG_PATH")"
for req_attr in "<BEOS:ICON" "<BEOS:APP_SIG" "<BEOS:TYPE"; do
  if ! grep -Fq "$req_attr" <<<"$PKG_ATTRS"; then
    echo "Error: $HPKG_PATH is missing required BFS attribute '$req_attr'!" >&2
    exit 1
  fi
done

echo "[OK] Built package: $HPKG_PATH"
"$PACKAGE_TOOL" list "$HPKG_PATH"
