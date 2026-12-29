#!/bin/bash
# Copyright 2026, RenkuOS Contributors.
# SPDX-License-Identifier: MIT
#
# Live QEMU E2E suite for RenkuDeskbar:
#   1. Verifies RenkuDeskbar & RenkuDeskbar preferences installation.
#   2. Launches RenkuDeskbar in --preview mode (bottom dock, French locale) and
#      captures a live screenshot.
#   3. Launches RenkuDeskbar Preferences and captures a live screenshot.

set -euo pipefail

echo "=== [RenkuDeskbar E2E] Starting ==="
test -x /boot/system/apps/Deskbar
test -x /boot/system/preferences/RenkuDeskbar

# 1. RenkuDeskbar live preview bar (bottom dock, French)
/boot/system/apps/Deskbar --preview --position bottom --locale fr </dev/null >/tmp/db_preview.log 2>&1 &
sleep 3
e2e_wait_proc "/boot/system/apps/Deskbar" 10
e2e_screenshot deskbar_bottom_fr
e2e_kill_app "/boot/system/apps/Deskbar"
sleep 1

# 2. RenkuDeskbar Preferences window
/boot/system/preferences/RenkuDeskbar --locale fr </dev/null >/tmp/db_prefs.log 2>&1 &
sleep 3
e2e_wait_proc "/boot/system/preferences/RenkuDeskbar" 10
e2e_screenshot deskbar_prefs_fr
e2e_kill_app "/boot/system/preferences/RenkuDeskbar"

echo "=== [RenkuDeskbar E2E] PASS ==="
