#!/bin/bash
# Copyright 2026, RenkuOS Contributors.
# SPDX-License-Identifier: MIT
#
# Deep QEMU E2E test suite for RenkuDeskbar with per-case ✓/✗ reporting.

set -euo pipefail

CFG_DIR="/boot/home/config/settings/RenkuDeskbar"
CFG_FILE="$CFG_DIR/settings.json"
mkdir -p "$CFG_DIR"

case_binaries_and_prefs_headless() {
  test -x /boot/system/apps/Deskbar
  test -x /boot/system/preferences/RenkuDeskbar
  /boot/system/preferences/RenkuDeskbar --headless-frames 5 --appearance light --locale en
}

case_all_six_positions_and_dark_mode() {
  for pos in bottom top left-top right-top left-bottom right-bottom; do
    APPEAR="light"
    [ "$pos" = "top" ] && APPEAR="dark"
    /boot/system/apps/Deskbar --preview --position "$pos" --appearance "$APPEAR" --locale fr \
      < /dev/null > "/tmp/db_${pos}.log" 2>&1 &
    PID=$!
    e2e_wait_proc "apps/Deskbar" 15
    sleep 1.8
    kill -0 "$PID"
    case "$pos" in
      bottom|top|right-top|left-bottom) e2e_screenshot "deskbar_${pos}_${APPEAR}" ;;
    esac
    hey application/x-vnd.RenkuOS-Deskbar quit >/dev/null 2>&1 || true
    kill -9 "$PID" 2>/dev/null || true
    wait "$PID" 2>/dev/null || true
  done
}

case_settings_json_density_and_clock() {
  [ -f "$CFG_FILE" ] && cp "$CFG_FILE" /tmp/db_settings.bak || true
  cat > "$CFG_FILE" <<'EOF'
{"position":"top","density":"compact","show_seconds":true,"show_date":true}
EOF
  /boot/system/apps/Deskbar --preview < /dev/null > /tmp/db_compact.log 2>&1 &
  PID=$!
  e2e_wait_proc "apps/Deskbar" 15
  sleep 2
  e2e_screenshot deskbar_compact_top
  kill -0 "$PID"
  hey application/x-vnd.RenkuOS-Deskbar quit >/dev/null 2>&1 || true
  kill -9 "$PID" 2>/dev/null || true
  wait "$PID" 2>/dev/null || true

  cat > "$CFG_FILE" <<'EOF'
{"position":"right-top","density":"large","expanded":true}
EOF
  /boot/system/apps/Deskbar --preview < /dev/null > /tmp/db_large.log 2>&1 &
  PID=$!
  e2e_wait_proc "apps/Deskbar" 15
  sleep 2
  e2e_screenshot deskbar_large_right
  kill -0 "$PID"
  hey application/x-vnd.RenkuOS-Deskbar quit >/dev/null 2>&1 || true
  kill -9 "$PID" 2>/dev/null || true
  wait "$PID" 2>/dev/null || true

  [ -f /tmp/db_settings.bak ] && mv /tmp/db_settings.bak "$CFG_FILE" || rm -f "$CFG_FILE"
}

case_live_window_preview_and_menus() {
  /boot/system/apps/Terminal < /dev/null > /dev/null 2>&1 &
  TERM_PID=$!
  sleep 2

  /boot/system/apps/Deskbar --preview --position bottom --open-preview Terminal \
    < /dev/null > /tmp/db_prev.log 2>&1 &
  PID=$!
  e2e_wait_proc "apps/Deskbar" 15
  sleep 2.5
  e2e_screenshot deskbar_live_preview
  kill -0 "$PID"
  hey application/x-vnd.RenkuOS-Deskbar quit >/dev/null 2>&1 || true
  kill -9 "$PID" 2>/dev/null || true
  wait "$PID" 2>/dev/null || true

  /boot/system/apps/Deskbar --preview --position bottom --open-menu=applications \
    < /dev/null > /tmp/db_menu_apps.log 2>&1 &
  PID=$!
  e2e_wait_proc "apps/Deskbar" 15
  sleep 2
  e2e_screenshot deskbar_menu_apps
  kill -0 "$PID"
  hey application/x-vnd.RenkuOS-Deskbar quit >/dev/null 2>&1 || true
  kill -9 "$PID" 2>/dev/null || true
  wait "$PID" 2>/dev/null || true

  /boot/system/apps/Deskbar --preview --position bottom --open-menu=position --locale fr \
    < /dev/null > /tmp/db_menu_pos.log 2>&1 &
  PID=$!
  e2e_wait_proc "apps/Deskbar" 15
  sleep 2
  e2e_screenshot deskbar_menu_position_fr
  kill -0 "$PID"
  hey application/x-vnd.RenkuOS-Deskbar quit >/dev/null 2>&1 || true
  kill -9 "$PID" 2>/dev/null || true
  wait "$PID" 2>/dev/null || true

  kill -TERM "$TERM_PID" 2>/dev/null || true
  e2e_kill_app "apps/Terminal"
}

case_single_instance_preview_guard() {
  /boot/system/apps/Deskbar --preview --position bottom < /dev/null > /tmp/db_si1.log 2>&1 &
  P1=$!
  sleep 2
  kill -0 "$P1"
  SI_OUT="$(timeout 15 /boot/system/apps/Deskbar --preview --position bottom 2>&1 || true)"
  echo "$SI_OUT"
  echo "$SI_OUT" | grep -qi "already running"
  kill -0 "$P1"
  kill -9 "$P1" 2>/dev/null || true
  wait "$P1" 2>/dev/null || true
}

case_preferences_both_tabs_and_dark() {
  /boot/system/preferences/RenkuDeskbar --tab 0 --appearance dark --locale fr \
    < /dev/null > /tmp/db_pref0.log 2>&1 &
  PID=$!
  e2e_wait_proc "preferences/RenkuDeskbar" 15
  sleep 2
  e2e_screenshot deskbar_prefs_dark_fr
  kill -0 "$PID"
  e2e_kill_app "preferences/RenkuDeskbar"
  wait "$PID" 2>/dev/null || true

  /boot/system/preferences/RenkuDeskbar --tab startup --appearance light --locale en \
    < /dev/null > /tmp/db_pref1.log 2>&1 &
  PID=$!
  e2e_wait_proc "preferences/RenkuDeskbar" 15
  sleep 2
  e2e_screenshot deskbar_prefs_startup_en
  kill -0 "$PID"
  e2e_kill_app "preferences/RenkuDeskbar"
  wait "$PID" 2>/dev/null || true
}

e2e_run "Binaries & RenkuDeskbarPrefs --headless-frames 5" case_binaries_and_prefs_headless
e2e_run "All 6 Deskbar screen positions + dark/light appearance" case_all_six_positions_and_dark_mode
e2e_run "settings.json density (compact/large) & clock seconds round-trip" case_settings_json_density_and_clock
e2e_run "Live window roll-over preview & Applications/Position popovers" case_live_window_preview_and_menus
e2e_run "Single-instance guard in --preview mode" case_single_instance_preview_guard
e2e_run "Preferences preflet Layout (Dark FR) & Startup (Light EN) tabs" case_preferences_both_tabs_and_dark
