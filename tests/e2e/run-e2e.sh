#!/bin/bash
# Copyright 2026, RenkuOS Contributors.
# SPDX-License-Identifier: MIT
#
# Deep QEMU E2E test suite for RenkuDeskbar with per-case ✓/✗ reporting.

set -euo pipefail

CFG_DIR="/boot/home/config/settings/RenkuDeskbar"
CFG_FILE="$CFG_DIR/settings.json"
mkdir -p "$CFG_DIR"

stop_pid() {
  local p="$1"
  kill -9 "$p" 2>/dev/null || true
  wait "$p" 2>/dev/null || true
}

case_binaries_and_prefs_headless() {
  test -x /boot/system/apps/Deskbar
  test -x /boot/system/preferences/RenkuDeskbar
  /boot/system/apps/Deskbar --help | grep -q -- "--preview"
  /boot/system/preferences/RenkuDeskbar --help | grep -q -- "--appearance"
  timeout 30 /boot/system/preferences/RenkuDeskbar --headless-frames 5 --appearance light --locale en
}

case_all_six_positions_and_dark_mode() {
  for pos in bottom top left-top right-top left-bottom right-bottom; do
    APPEAR="light"
    [ "$pos" = "top" ] && APPEAR="dark"
    /boot/system/apps/Deskbar --preview --position "$pos" --appearance "$APPEAR" --locale fr \
      < /dev/null > "/tmp/db_${pos}.log" 2>&1 &
    PID=$!
    sleep 1.5
    kill -0 "$PID"
    case "$pos" in
      bottom|top|right-top|left-bottom) e2e_screenshot "deskbar_${pos}_${APPEAR}" ;;
    esac
    stop_pid "$PID"
  done
}

case_settings_json_density_and_clock() {
  [ -f "$CFG_FILE" ] && cp "$CFG_FILE" /tmp/db_settings.bak || true
  cat > "$CFG_FILE" <<'EOF'
{"position":"top","density":"compact","show_seconds":true,"show_date":true}
EOF
  /boot/system/apps/Deskbar --preview < /dev/null > /tmp/db_compact.log 2>&1 &
  PID=$!
  sleep 1.5
  e2e_screenshot deskbar_compact_top
  kill -0 "$PID"
  stop_pid "$PID"

  cat > "$CFG_FILE" <<'EOF'
{"position":"right-top","density":"large","expanded":true}
EOF
  /boot/system/apps/Deskbar --preview < /dev/null > /tmp/db_large.log 2>&1 &
  PID=$!
  sleep 1.5
  e2e_screenshot deskbar_large_right
  kill -0 "$PID"
  stop_pid "$PID"

  [ -f /tmp/db_settings.bak ] && mv /tmp/db_settings.bak "$CFG_FILE" || rm -f "$CFG_FILE"
}

case_live_window_preview_and_menus() {
  /boot/system/apps/Terminal < /dev/null > /dev/null 2>&1 &
  TERM_PID=$!
  sleep 1.5

  /boot/system/apps/Deskbar --preview --position bottom --open-preview Terminal \
    < /dev/null > /tmp/db_prev.log 2>&1 &
  PID=$!
  sleep 2
  e2e_screenshot deskbar_live_preview
  kill -0 "$PID"
  stop_pid "$PID"

  /boot/system/apps/Deskbar --preview --position bottom --open-menu=applications \
    < /dev/null > /tmp/db_menu_apps.log 2>&1 &
  PID=$!
  sleep 1.5
  e2e_screenshot deskbar_menu_apps
  kill -0 "$PID"
  stop_pid "$PID"

  /boot/system/apps/Deskbar --preview --position bottom --open-menu=position --locale fr \
    < /dev/null > /tmp/db_menu_pos.log 2>&1 &
  PID=$!
  sleep 1.5
  e2e_screenshot deskbar_menu_position_fr
  kill -0 "$PID"
  stop_pid "$PID"

  stop_pid "$TERM_PID"
  e2e_kill_app "apps/Terminal"
}

case_single_instance_preview_guard() {
  /boot/system/apps/Deskbar --preview --position bottom < /dev/null > /tmp/db_si1.log 2>&1 &
  P1=$!
  sleep 1.5
  kill -0 "$P1"
  SI_OUT="$(timeout 15 /boot/system/apps/Deskbar --preview --position bottom 2>&1 || true)"
  echo "$SI_OUT"
  echo "$SI_OUT" | grep -qi "already running"
  kill -0 "$P1"
  stop_pid "$P1"
}

case_preferences_both_tabs_and_dark() {
  /boot/system/preferences/RenkuDeskbar --tab 0 --appearance dark --locale fr \
    < /dev/null > /tmp/db_pref0.log 2>&1 &
  PID=$!
  e2e_wait_proc "preferences/RenkuDeskbar" 15
  sleep 1.5
  e2e_screenshot deskbar_prefs_dark_fr
  kill -0 "$PID"
  stop_pid "$PID"

  /boot/system/preferences/RenkuDeskbar --tab startup --appearance light --locale en \
    < /dev/null > /tmp/db_pref1.log 2>&1 &
  PID=$!
  e2e_wait_proc "preferences/RenkuDeskbar" 15
  sleep 1.5
  e2e_screenshot deskbar_prefs_startup_en
  kill -0 "$PID"
  stop_pid "$PID"
}

case_renku_menu_recent_prefs_and_folder_slide() {
  /boot/system/apps/Deskbar --preview --position bottom --open-menu=recent \
    < /dev/null > /tmp/db_menu_recent.log 2>&1 &
  PID=$!
  sleep 1.5
  e2e_screenshot deskbar_menu_recent
  kill -0 "$PID"
  stop_pid "$PID"

  /boot/system/apps/Deskbar --preview --position bottom --open-menu=preferences \
    < /dev/null > /tmp/db_menu_prefs.log 2>&1 &
  PID=$!
  sleep 1.5
  e2e_screenshot deskbar_menu_preferences
  kill -0 "$PID"
  stop_pid "$PID"

  FOLDER_NAME="Demos"
  for candidate in /boot/system/data/deskbar/menu/Applications/*; do
    if [ -d "$candidate" ]; then
      FOLDER_NAME="$(basename "$candidate")"
      break
    fi
  done

  /boot/system/apps/Deskbar --preview --position bottom \
    --open-menu="folder:${FOLDER_NAME}" --menu-slide-progress 0.5 \
    < /dev/null > /tmp/db_menu_folder.log 2>&1 &
  PID=$!
  sleep 1.5
  e2e_screenshot deskbar_menu_folder_slide
  kill -0 "$PID"
  stop_pid "$PID"
}

case_prefs_live_reload_and_bdeskbar_ipc() {
  [ -f "$CFG_FILE" ] && cp "$CFG_FILE" /tmp/db_ipc_settings.bak || true

  cat > "$CFG_FILE" <<'EOF'
{"position":"bottom","density":"standard","auto_hide":true,"auto_raise":true,"always_on_top":false,"expanded":false,"show_date":true,"show_seconds":false}
EOF
  /boot/system/apps/Deskbar --preview < /dev/null > /tmp/db_autohide_ipc.log 2>&1 &
  PID=$!
  sleep 1.5
  kill -0 "$PID"
  e2e_screenshot deskbar_autohide_launch

  cat > "$CFG_FILE" <<'EOF'
{"position":"top","density":"compact","auto_hide":false,"auto_raise":false,"always_on_top":true,"expanded":false,"show_date":true,"show_seconds":true}
EOF
  if command -v hey >/dev/null 2>&1; then
    hey application/x-vnd.RenkuOS-Deskbar Rcfg > /tmp/db_hey_reload.log 2>&1 || true
    sleep 1.2
  else
    sleep 1.0
  fi
  kill -0 "$PID"
  e2e_screenshot deskbar_live_reload_top
  stop_pid "$PID"

  timeout 30 /boot/system/preferences/RenkuDeskbar --headless-frames 5 --appearance light --locale en
  grep -q '"expanded":false' "$CFG_FILE"

  [ -f /tmp/db_ipc_settings.bak ] && mv /tmp/db_ipc_settings.bak "$CFG_FILE" || rm -f "$CFG_FILE"
}

case_custom_team_icon_and_title_stti_ipc() {
  /boot/system/apps/DeskCalc < /dev/null > /dev/null 2>&1 &
  APP_PID=$!
  sleep 1.5
  kill -0 "$APP_PID"

  /boot/system/apps/Deskbar --preview --position bottom --appearance light \
    < /dev/null > /tmp/db_stti.log 2>&1 &
  DB_PID=$!
  sleep 1.5
  kill -0 "$DB_PID"

  # Wait for Deskbar's IPC filter to finish initializing under TCG before sending 'stti'
  stti_ok=0
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    if /boot/system/apps/Deskbar --send-team-icon "$APP_PID" "LinuxApp" \
      --target-sig "application/x-vnd.RenkuOS-Deskbar"; then
      stti_ok=1
      break
    fi
    sleep 0.5
  done
  [ "$stti_ok" -eq 1 ]
  sleep 0.8
  e2e_screenshot deskbar_custom_team_icon_stti

  # Clear custom override cleanly and verify Deskbar stays alive
  /boot/system/apps/Deskbar --send-team-icon "$APP_PID" --clear \
    --target-sig "application/x-vnd.RenkuOS-Deskbar"
  sleep 0.4
  kill -0 "$DB_PID"

  stop_pid "$DB_PID"
  stop_pid "$APP_PID"
  e2e_kill_app "apps/DeskCalc" 2>/dev/null || true
}

e2e_run "Binaries & RenkuDeskbarPrefs --headless-frames 5" case_binaries_and_prefs_headless
e2e_run "All 6 Deskbar screen positions + dark/light appearance" case_all_six_positions_and_dark_mode
e2e_run "settings.json density (compact/large) & clock seconds round-trip" case_settings_json_density_and_clock
e2e_run "Live window roll-over preview & Applications/Position popovers" case_live_window_preview_and_menus
e2e_run "Single-instance guard in --preview mode" case_single_instance_preview_guard
e2e_run "Preferences preflet Layout (Dark FR) & Startup (Light EN) tabs" case_preferences_both_tabs_and_dark
e2e_run "RenkuMenu Recent, Preferences & folder slide animation" case_renku_menu_recent_prefs_and_folder_slide
e2e_run "Auto-hide launch cleanliness, settings.json live reload & BDeskbar IPC" case_prefs_live_reload_and_bdeskbar_ipc
e2e_run "Custom team icon & title via kMsgSetTeamIcon ('stti') IPC" case_custom_team_icon_and_title_stti_ipc
