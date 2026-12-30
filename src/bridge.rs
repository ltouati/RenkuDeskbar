// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Safe Rust FFI wrappers around `cpp/deskbar_bridge.cpp` with clean host
//! mock fallbacks so all unit tests and Clippy checks pass on Linux.

use crate::pinned::RunningTeam;
use crate::position::{DeskbarPosition, ScreenRect};

pub const EV_APPS: u32 = 1 << 0;
pub const EV_TRAY: u32 = 1 << 1;
pub const EV_NOTIF: u32 = 1 << 2;
pub const EV_POWER: u32 = 1 << 3;
pub const EV_IPC: u32 = 1 << 4;
pub const EV_REPLICANTS: u32 = 1 << 5;
pub const EV_TRAY_CLICK: u32 = 1 << 6;
pub const EV_SCREEN_CHANGED: u32 = 1 << 7;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenInfo {
    pub bounds: ScreenRect,
    pub desktop_bg_rgb: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TeamWindowInfo {
    pub token: i32,
    pub team: i32,
    pub workspaces: u32,
    pub is_active: bool,
    pub is_minimized: bool,
    pub frame_w: f32,
    pub frame_h: f32,
    pub title: String,
}

#[derive(Debug, Clone)]
pub struct CapturedWindowPreview {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrayStatus {
    pub wifi_connected: bool,
    pub wifi_signal: u8,
    pub bluetooth_enabled: bool,
    pub audio_available: bool,
    pub audio_muted: bool,
    pub audio_volume: f32,
    pub battery_present: bool,
    pub battery_percent: u8,
    pub battery_charging: bool,
    pub unread_notifications: u32,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub weekday_sun0: u8,
    pub day: u8,
    pub month: u8,
    pub is_dark: bool,
}

impl TrayStatus {
    /// Display bucket (`0 = muted, 1 = low, 2 = medium/high`) matching the
    /// rendered volume speaker icon so tiny float jitter never triggers redraws.
    pub fn volume_icon_level(&self) -> u8 {
        if self.audio_muted || self.audio_volume <= 0.01 {
            0
        } else if self.audio_volume < 0.45 {
            1
        } else {
            2
        }
    }

    /// Returns `true` when two `TrayStatus` snapshots render identically on the
    /// Deskbar (ignoring hidden `second` ticks when `!show_seconds` as well as
    /// sub-bucket Wi-Fi RSSI / audio gain jitter).
    pub fn visually_equal(&self, other: &Self, show_seconds: bool) -> bool {
        let wifi_a = crate::icons::wifi_bars_from_percent(self.wifi_connected, self.wifi_signal);
        let wifi_b = crate::icons::wifi_bars_from_percent(other.wifi_connected, other.wifi_signal);
        wifi_a == wifi_b
            && self.bluetooth_enabled == other.bluetooth_enabled
            && self.audio_available == other.audio_available
            && self.volume_icon_level() == other.volume_icon_level()
            && self.battery_present == other.battery_present
            && self.battery_percent == other.battery_percent
            && self.battery_charging == other.battery_charging
            && self.unread_notifications == other.unread_notifications
            && self.hour == other.hour
            && self.minute == other.minute
            && (!show_seconds || self.second == other.second)
            && self.weekday_sun0 == other.weekday_sun0
            && self.day == other.day
            && self.month == other.month
            && self.is_dark == other.is_dark
    }
}

impl Default for TrayStatus {
    fn default() -> Self {
        Self {
            wifi_connected: true,
            wifi_signal: 78,
            bluetooth_enabled: true,
            audio_available: true,
            audio_muted: false,
            audio_volume: 0.72,
            battery_present: true,
            battery_percent: 88,
            battery_charging: false,
            unread_notifications: 0,
            hour: 16,
            minute: 8,
            second: 0,
            weekday_sun0: 6,
            day: 26,
            month: 12,
            is_dark: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeskbarIpcCommand {
    SetLocation { position: DeskbarPosition, expanded: bool },
    Expand(bool),
    AlwaysOnTop(bool),
    AutoRaise(bool),
    AutoHide(bool),
    ReloadSettings,
    ShowPreferences,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeskbarRuntimeStatus {
    RenkuDeskbarActive,
    ClassicDeskbarActive,
    NotRunning,
}

#[cfg_attr(not(target_os = "haiku"), allow(dead_code))]
mod abi {
    use std::ffi::c_char;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct DbTeamRaw {
        pub team_id: i32,
        pub window_count: u32,
        pub is_active: u8,
        pub signature: [c_char; 160],
        pub path: [c_char; 512],
        pub name: [c_char; 128],
        pub active_window_title: [c_char; 256],
        pub custom_icon_gen: u32,
    }

    impl Default for DbTeamRaw {
        fn default() -> Self {
            Self {
                team_id: 0,
                window_count: 0,
                is_active: 0,
                signature: [0; 160],
                path: [0; 512],
                name: [0; 128],
                active_window_title: [0; 256],
                custom_icon_gen: 0,
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct DbWindowRaw {
        pub token: i32,
        pub team: i32,
        pub workspaces: u32,
        pub is_active: u8,
        pub is_minimized: u8,
        pub frame_w: f32,
        pub frame_h: f32,
        pub title: [c_char; 256],
    }

    impl Default for DbWindowRaw {
        fn default() -> Self {
            Self {
                token: 0,
                team: 0,
                workspaces: 0,
                is_active: 0,
                is_minimized: 0,
                frame_w: 0.0,
                frame_h: 0.0,
                title: [0; 256],
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct DbIpcCommandRaw {
        pub kind: i32,
        pub value: i32,
        pub flag: u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct DbRecentRaw {
        pub category: i32,
        pub name: [c_char; 128],
        pub path: [c_char; 1024],
    }

    impl Default for DbRecentRaw {
        fn default() -> Self {
            Self {
                category: 0,
                name: [0; 128],
                path: [0; 1024],
            }
        }
    }

    const _: () = {
        assert!(std::mem::size_of::<DbTeamRaw>() == 1072);
        assert!(std::mem::align_of::<DbTeamRaw>() == 4);
        assert!(std::mem::offset_of!(DbTeamRaw, signature) == 9);
        assert!(std::mem::offset_of!(DbTeamRaw, path) == 169);
        assert!(std::mem::offset_of!(DbTeamRaw, name) == 681);
        assert!(std::mem::offset_of!(DbTeamRaw, active_window_title) == 809);
        assert!(std::mem::offset_of!(DbTeamRaw, custom_icon_gen) == 1068);
        assert!(std::mem::size_of::<DbWindowRaw>() == 280);
        assert!(std::mem::align_of::<DbWindowRaw>() == 4);
        assert!(std::mem::offset_of!(DbWindowRaw, frame_w) == 16);
        assert!(std::mem::offset_of!(DbWindowRaw, title) == 24);
        assert!(std::mem::size_of::<DbIpcCommandRaw>() == 12);
        assert!(std::mem::align_of::<DbIpcCommandRaw>() == 4);
        assert!(std::mem::offset_of!(DbIpcCommandRaw, flag) == 8);
        assert!(std::mem::size_of::<DbRecentRaw>() == 1156);
        assert!(std::mem::align_of::<DbRecentRaw>() == 4);
        assert!(std::mem::offset_of!(DbRecentRaw, name) == 4);
        assert!(std::mem::offset_of!(DbRecentRaw, path) == 132);
    };
}

#[cfg(target_os = "haiku")]
mod sys {
    pub use super::abi::{DbIpcCommandRaw, DbRecentRaw, DbTeamRaw, DbWindowRaw};
    use std::ffi::{c_char, c_void};

    unsafe extern "C" {
        pub fn renku_db_query_screen(
            out_w: *mut f32,
            out_h: *mut f32,
            out_r: *mut u8,
            out_g: *mut u8,
            out_b: *mut u8,
        ) -> i32;
        pub fn renku_db_legacy_deskbar_running() -> i32;
        pub fn renku_db_stop_existing_deskbar() -> i32;
        pub fn renku_db_keep_previews(keep: u8) -> i32;
        pub fn renku_db_list_teams(out: *mut DbTeamRaw, max_count: i32) -> i32;
        pub fn renku_db_load_team_custom_icon(
            team_id: i32,
            out_bgra: *mut u8,
            out_len: u32,
        ) -> i32;
        pub fn renku_db_send_team_icon_ipc(
            target_sig: *const c_char,
            team_id: i32,
            name: *const c_char,
            width: i32,
            height: i32,
            bgra: *const u8,
            bgra_len: u32,
            clear_flag: u8,
        ) -> i32;
        pub fn renku_db_list_team_windows(
            team_ids: *const i32,
            team_count: i32,
            out: *mut DbWindowRaw,
            max_count: i32,
        ) -> i32;
        pub fn renku_db_capture_window_preview(
            token: i32,
            max_w: i32,
            max_h: i32,
            out_bgra: *mut u8,
            out_cap: i32,
            out_w: *mut i32,
            out_h: *mut i32,
        ) -> i32;
        pub fn renku_db_preview_session_create(max_w: i32, max_h: i32) -> *mut c_void;
        pub fn renku_db_preview_session_destroy(handle: *mut c_void);
        pub fn renku_db_preview_session_capture(
            handle: *mut c_void,
            token: i32,
            out_bgra: *mut u8,
            out_cap: i32,
            out_w: *mut i32,
            out_h: *mut i32,
        ) -> i32;
        pub fn renku_db_focus_window(token: i32, workspaces: u32) -> i32;
        pub fn renku_db_minimize_window(token: i32) -> i32;
        pub fn renku_db_query_workspaces(out_current: *mut i32, out_count: *mut i32) -> i32;
        pub fn renku_db_activate_workspace(index: i32) -> i32;
        pub fn renku_db_raise_deskbar_window() -> i32;
        pub fn renku_db_move_deskbar_window(x: f32, y: f32) -> i32;
        pub fn renku_db_init_popover_handle() -> i32;
        pub fn renku_db_set_popover_focusable(focusable: i32) -> i32;
        pub fn renku_db_launch_with_files(
            app_path: *const c_char,
            app_sig: *const c_char,
            file_paths: *const *const c_char,
            file_count: i32,
        ) -> i32;
        pub fn renku_db_list_recent_items(out: *mut DbRecentRaw, max_count: i32) -> i32;
        pub fn renku_db_close_window(token: i32) -> i32;
        pub fn renku_db_quit_team(team_id: i32) -> i32;
        pub fn renku_db_launch_path(path: *const c_char) -> i32;
        pub fn renku_db_launch_signature(sig: *const c_char) -> i32;
        pub fn renku_db_inspect_app_path(
            path: *const c_char,
            out_sig: *mut c_char,
            sig_cap: u32,
            out_name: *mut c_char,
            name_cap: u32,
        ) -> i32;
        pub fn renku_db_read_icon_png_attr(
            path: *const c_char,
            out_buf: *mut u8,
            out_cap: u32,
        ) -> i32;
        pub fn renku_db_load_icon_bgra(
            path: *const c_char,
            sig: *const c_char,
            dim: u32,
            out_bgra: *mut u8,
            out_cap: u32,
        ) -> i32;
        pub fn renku_db_query_local_clock(
            out_hour: *mut u8,
            out_minute: *mut u8,
            out_second: *mut u8,
            out_weekday_sun0: *mut u8,
            out_day: *mut u8,
            out_month: *mut u8,
            out_is_dark: *mut u8,
        ) -> i32;
        pub fn renku_db_watcher_start() -> i32;
        pub fn renku_db_watcher_take_events() -> u32;
        pub fn renku_db_watcher_stop() -> i32;
        pub fn renku_db_ipc_install(
            initial_loc: i32,
            expanded: u8,
            always_on_top: u8,
            auto_raise: u8,
            auto_hide: u8,
        ) -> i32;
        pub fn renku_db_ipc_uninstall();
        pub fn renku_db_ipc_update_state(
            loc: i32,
            expanded: u8,
            always_on_top: u8,
            auto_raise: u8,
            auto_hide: u8,
        );
        pub fn renku_db_ipc_poll_command(out: *mut DbIpcCommandRaw) -> i32;
        pub fn renku_db_notify_settings_changed() -> i32;
        pub fn renku_db_runtime_status() -> i32;
        pub fn renku_db_switch_to_renku_deskbar() -> i32;
        pub fn renku_db_replicant_tray_init(
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            bg_rgb: u32,
            fg_rgb: u32,
            vertical_wrap: u8,
            persist_settings: u8,
        ) -> i32;
        pub fn renku_db_replicant_tray_configure(
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            visible: u8,
            bg_rgb: u32,
            fg_rgb: u32,
            vertical_wrap: u8,
        );
        pub fn renku_db_replicant_tray_metrics(
            out_count: *mut u32,
            out_w: *mut f32,
            out_h: *mut f32,
        );
        pub fn renku_db_check_slide_hide_watchdog();
        pub fn renku_db_system_power(reboot: i32) -> i32;
    }

    pub fn c_buf_to_string(buf: &[c_char]) -> String {
        let bytes: Vec<u8> = buf
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

pub fn query_screen() -> ScreenInfo {
    #[cfg(target_os = "haiku")]
    {
        let (mut w, mut h) = (1280.0f32, 800.0f32);
        let (mut r, mut g, mut b) = (0x33u8, 0x66u8, 0x98u8);
        // SAFETY: All 5 out-pointers reference initialized stack locals for the call.
        unsafe {
            sys::renku_db_query_screen(&mut w, &mut h, &mut r, &mut g, &mut b);
        }
        let safe_w = if w.is_finite() {
            w.clamp(640.0, 16_384.0)
        } else {
            1280.0
        };
        let safe_h = if h.is_finite() {
            h.clamp(400.0, 16_384.0)
        } else {
            800.0
        };
        ScreenInfo {
            bounds: ScreenRect::new(0.0, 0.0, safe_w, safe_h),
            desktop_bg_rgb: ((r as u32) << 16) | ((g as u32) << 8) | (b as u32),
        }
    }
    #[cfg(not(target_os = "haiku"))]
    {
        ScreenInfo {
            bounds: ScreenRect::new(0.0, 0.0, 1920.0, 1080.0),
            desktop_bg_rgb: 0x336698,
        }
    }
}

pub fn is_legacy_deskbar_running() -> bool {
    #[cfg(target_os = "haiku")]
    // SAFETY: Stateless C++ query returning an integer boolean.
    unsafe {
        sys::renku_db_legacy_deskbar_running() != 0
    }
    #[cfg(not(target_os = "haiku"))]
    {
        false
    }
}

/// Stops any running `application/x-vnd.Be-TSKB` instance (both the
/// `launch_daemon`-managed legacy Deskbar service and manually launched
/// `RenkuDeskbar` processes) before claiming the system Deskbar signature.
/// Must be invoked single-threaded prior to initializing `BApplication`.
pub fn stop_existing_deskbar() -> bool {
    #[cfg(target_os = "haiku")]
    {
        let _ = std::process::Command::new("/bin/launch_roster")
            .args(["stop", "x-vnd.be-tskb"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        // SAFETY: Called single-threaded during startup before BApplication init.
        unsafe { sys::renku_db_stop_existing_deskbar() == 0 }
    }
    #[cfg(not(target_os = "haiku"))]
    {
        true
    }
}

pub fn keep_window_previews(keep: bool) {
    #[cfg(target_os = "haiku")]
    // SAFETY: Passes a scalar u8 flag to C++ app_server hint helper.
    unsafe {
        let _ = sys::renku_db_keep_previews(u8::from(keep));
    }
    #[cfg(not(target_os = "haiku"))]
    let _ = keep;
}

pub fn list_running_teams() -> Vec<RunningTeam> {
    #[cfg(target_os = "haiku")]
    {
        let mut raw = vec![sys::DbTeamRaw::default(); 128];
        // SAFETY: `raw` is a contiguous initialized buffer of `raw.len()` `DbTeamRaw` structs
        // whose layout is verified by compile-time `size_of`/`offset_of!` + C++ `static_assert`.
        let n = unsafe { sys::renku_db_list_teams(raw.as_mut_ptr(), raw.len() as i32) };
        if n <= 0 {
            return Vec::new();
        }
        raw.truncate((n as usize).min(raw.len()));
        raw.into_iter()
            .map(|r| RunningTeam {
                team_id: r.team_id,
                signature: sys::c_buf_to_string(&r.signature),
                path: sys::c_buf_to_string(&r.path),
                name: sys::c_buf_to_string(&r.name),
                window_count: r.window_count as usize,
                is_active: r.is_active != 0,
                active_window_title: sys::c_buf_to_string(&r.active_window_title),
                custom_icon_gen: r.custom_icon_gen,
            })
            .collect()
    }
    #[cfg(not(target_os = "haiku"))]
    {
        Vec::new()
    }
}

pub fn load_team_custom_icon_bgra(team_id: i32) -> Option<Vec<u8>> {
    if team_id <= 0 {
        return None;
    }
    #[cfg(target_os = "haiku")]
    {
        let mut buf = vec![0u8; 32 * 32 * 4];
        // SAFETY: `buf` is a valid 32x32 BGRA32 buffer (4096 bytes).
        let ok = unsafe {
            sys::renku_db_load_team_custom_icon(team_id, buf.as_mut_ptr(), buf.len() as u32)
        };
        if ok != 0 { Some(buf) } else { None }
    }
    #[cfg(not(target_os = "haiku"))]
    {
        None
    }
}

pub fn send_team_icon_ipc(
    target_sig: &str,
    team_id: i32,
    name: Option<&str>,
    icon: Option<(i32, i32, &[u8])>,
    clear: bool,
) -> Result<(), i32> {
    #[cfg(target_os = "haiku")]
    {
        let Ok(c_sig) = std::ffi::CString::new(target_sig) else {
            return Err(-1);
        };
        let c_name = name.and_then(|s| std::ffi::CString::new(s).ok());
        let name_ptr = c_name.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
        let (w, h, ptr, len) = match icon {
            Some((w, h, bytes)) => (w, h, bytes.as_ptr(), bytes.len() as u32),
            None => (0, 0, std::ptr::null(), 0),
        };
        // SAFETY: All pointers remain valid for the synchronous FFI call.
        let rc = unsafe {
            sys::renku_db_send_team_icon_ipc(
                c_sig.as_ptr(),
                team_id,
                name_ptr,
                w,
                h,
                ptr,
                len,
                u8::from(clear),
            )
        };
        if rc == 0 { Ok(()) } else { Err(rc) }
    }
    #[cfg(not(target_os = "haiku"))]
    {
        let _ = (target_sig, team_id, name, icon, clear);
        Err(-1)
    }
}

pub fn list_team_windows(team_ids: &[i32]) -> Vec<TeamWindowInfo> {
    if team_ids.is_empty() {
        return Vec::new();
    }
    #[cfg(target_os = "haiku")]
    {
        let team_len = i32::try_from(team_ids.len()).unwrap_or(i32::MAX);
        let mut raw = vec![sys::DbWindowRaw::default(); 32];
        // SAFETY: `team_ids` has `team_len` valid `i32`s and `raw` has `raw.len()`
        // initialized `DbWindowRaw` slots verified against C++ `static_assert`.
        let n = unsafe {
            sys::renku_db_list_team_windows(
                team_ids.as_ptr(),
                team_len,
                raw.as_mut_ptr(),
                raw.len() as i32,
            )
        };
        if n <= 0 {
            return Vec::new();
        }
        raw.truncate((n as usize).min(raw.len()));
        raw.into_iter()
            .map(|r| TeamWindowInfo {
                token: r.token,
                team: r.team,
                workspaces: r.workspaces,
                is_active: r.is_active != 0,
                is_minimized: r.is_minimized != 0,
                frame_w: if r.frame_w.is_finite() { r.frame_w.max(0.0) } else { 0.0 },
                frame_h: if r.frame_h.is_finite() { r.frame_h.max(0.0) } else { 0.0 },
                title: sys::c_buf_to_string(&r.title),
            })
            .collect()
    }
    #[cfg(not(target_os = "haiku"))]
    {
        Vec::new()
    }
}

/// Validates C++ preview output dimensions against `cap` and `MAX_PREVIEW_DIM`
/// using checked arithmetic.
pub fn validated_preview_byte_len(out_w: i32, out_h: i32, cap: usize) -> Option<usize> {
    const MAX_PREVIEW_DIM: i32 = 2048;
    if out_w <= 0 || out_h <= 0 || out_w > MAX_PREVIEW_DIM || out_h > MAX_PREVIEW_DIM {
        return None;
    }
    let used = (out_w as usize)
        .checked_mul(out_h as usize)?
        .checked_mul(4)?;
    (used <= cap).then_some(used)
}

/// Sanitizes native replicant tray float dimensions so non-finite or huge values
/// from external replicants cannot corrupt `set_window_frame`.
pub fn sanitize_tray_dim(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 4096.0)
    } else {
        0.0
    }
}

/// Reusable hover-preview capture session holding a persistent C++ `BBitmap*`
/// and BGRA scratch buffer so hovering over multi-window apps avoids per-card
/// `app_server` `BBitmap` allocation/teardown IPC storms (`DB-M5`). Call
/// [`Self::close`] inside `cx.on_app_quit` before `BApplication` exits.
pub struct PreviewCaptureSession {
    #[cfg(target_os = "haiku")]
    raw: *mut std::ffi::c_void,
    max_w: u32,
    max_h: u32,
    scratch: Vec<u8>,
}

// SAFETY: `PreviewCaptureSession` exclusively owns its private C++ `BBitmap*`
// handle and scratch buffer (`&mut self` required for capture/close) and is
// never shared concurrently across threads (`Send`, intentionally `!Sync`).
unsafe impl Send for PreviewCaptureSession {}

impl PreviewCaptureSession {
    pub fn new(max_w: u32, max_h: u32) -> Self {
        let mw = max_w.clamp(32, 640);
        let mh = max_h.clamp(32, 420);
        let cap = (mw as usize).saturating_mul(mh as usize).saturating_mul(4);
        Self {
            #[cfg(target_os = "haiku")]
            raw: std::ptr::null_mut(),
            max_w: mw,
            max_h: mh,
            scratch: vec![0u8; cap],
        }
    }

    pub fn close(&mut self) {
        #[cfg(target_os = "haiku")]
        if !self.raw.is_null() {
            // SAFETY: `self.raw` was created by `renku_db_preview_session_create`
            // and is cleared to null immediately so it can never be double-freed.
            unsafe {
                sys::renku_db_preview_session_destroy(self.raw);
            }
            self.raw = std::ptr::null_mut();
        }
    }

    /// Captures `token` into the reusable scratch buffer and borrows the live
    /// BGRA pixel slice without allocating, enabling zero-copy change hashing.
    pub fn capture_borrowed(&mut self, token: i32) -> Option<(u32, u32, &[u8])> {
        #[cfg(target_os = "haiku")]
        {
            if self.raw.is_null() {
                // SAFETY: Valid clamped dimensions (`32..=640`, `32..=420`) while BApplication is live.
                self.raw = unsafe {
                    sys::renku_db_preview_session_create(self.max_w as i32, self.max_h as i32)
                };
            }
            let cap_i32 = i32::try_from(self.scratch.len()).ok()?;
            let (mut out_w, mut out_h) = (0i32, 0i32);
            let rc = if self.raw.is_null() {
                // SAFETY: `self.scratch` has `cap_i32` writable bytes and `out_w`/`out_h` are stack locals.
                unsafe {
                    sys::renku_db_capture_window_preview(
                        token,
                        self.max_w as i32,
                        self.max_h as i32,
                        self.scratch.as_mut_ptr(),
                        cap_i32,
                        &mut out_w,
                        &mut out_h,
                    )
                }
            } else {
                // SAFETY: `self.raw` is a live session handle, `self.scratch` has
                // `cap_i32` writable bytes, and `out_w`/`out_h` are stack locals.
                unsafe {
                    sys::renku_db_preview_session_capture(
                        self.raw,
                        token,
                        self.scratch.as_mut_ptr(),
                        cap_i32,
                        &mut out_w,
                        &mut out_h,
                    )
                }
            };
            if rc != 0 {
                return None;
            }
            let used = validated_preview_byte_len(out_w, out_h, self.scratch.len())?;
            Some((out_w as u32, out_h as u32, &self.scratch[..used]))
        }
        #[cfg(not(target_os = "haiku"))]
        {
            let _ = (token, self.max_w, self.max_h, self.scratch.len());
            None
        }
    }

    pub fn capture(&mut self, token: i32) -> Option<CapturedWindowPreview> {
        let (width, height, slice) = self.capture_borrowed(token)?;
        Some(CapturedWindowPreview {
            width,
            height,
            bgra: slice.to_vec(),
        })
    }
}

impl Drop for PreviewCaptureSession {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn capture_window_preview(token: i32, max_w: u32, max_h: u32) -> Option<CapturedWindowPreview> {
    #[cfg(target_os = "haiku")]
    {
        let mw = max_w.clamp(32, 640);
        let mh = max_h.clamp(32, 420);
        let cap = (mw as usize).checked_mul(mh as usize)?.checked_mul(4)?;
        let cap_i32 = i32::try_from(cap).ok()?;
        let mut bgra = vec![0u8; cap];
        let (mut out_w, mut out_h) = (0i32, 0i32);
        // SAFETY: `bgra` holds `cap_i32` writable bytes and `out_w`/`out_h` are stack locals.
        let rc = unsafe {
            sys::renku_db_capture_window_preview(
                token,
                mw as i32,
                mh as i32,
                bgra.as_mut_ptr(),
                cap_i32,
                &mut out_w,
                &mut out_h,
            )
        };
        if rc != 0 {
            return None;
        }
        let used = validated_preview_byte_len(out_w, out_h, cap)?;
        bgra.truncate(used);
        Some(CapturedWindowPreview {
            width: out_w as u32,
            height: out_h as u32,
            bgra,
        })
    }
    #[cfg(not(target_os = "haiku"))]
    {
        let _ = (token, max_w, max_h);
        None
    }
}

pub fn focus_window(token: i32, workspaces: u32) {
    #[cfg(target_os = "haiku")]
    // SAFETY: Scalar window token and workspace bitmask forwarded to C++ helper.
    unsafe {
        let _ = sys::renku_db_focus_window(token, workspaces);
    }
    #[cfg(not(target_os = "haiku"))]
    let _ = (token, workspaces);
}

pub fn minimize_window(token: i32) {
    #[cfg(target_os = "haiku")]
    // SAFETY: Scalar window token forwarded to C++ helper.
    unsafe {
        let _ = sys::renku_db_minimize_window(token);
    }
    #[cfg(not(target_os = "haiku"))]
    let _ = token;
}

/// Returns `(current_workspace_0based, total_workspace_count)`.
pub fn query_workspaces() -> (i32, i32) {
    #[cfg(target_os = "haiku")]
    {
        let mut cur: i32 = 0;
        let mut count: i32 = 1;
        // SAFETY: Valid stack out-pointers passed to C++ helper.
        unsafe {
            let _ = sys::renku_db_query_workspaces(&mut cur, &mut count);
        }
        let clamped_count = count.clamp(1, 32);
        (cur.clamp(0, clamped_count - 1), clamped_count)
    }
    #[cfg(not(target_os = "haiku"))]
    {
        (0, 1)
    }
}

pub fn activate_workspace(index: i32) {
    if !(0..32).contains(&index) {
        return;
    }
    #[cfg(target_os = "haiku")]
    // SAFETY: Non-negative workspace index validated in C++ helper before activation.
    unsafe {
        let _ = sys::renku_db_activate_workspace(index);
    }
    #[cfg(not(target_os = "haiku"))]
    let _ = index;
}

/// Raises Deskbar's native window to the front without stealing keyboard focus
/// (used by Auto-Raise when `always_on_top` is disabled).
pub fn raise_deskbar_window() {
    #[cfg(target_os = "haiku")]
    // SAFETY: Dispatches an asynchronous BMessenger message onto Window 0's looper.
    unsafe {
        let _ = sys::renku_db_raise_deskbar_window();
    }
}

/// Moves Deskbar's native Window 0 directly via `BWindow::MoveTo(x, y)` on
/// Window 0's looper, allowing off-edge Auto-Hide positions without `renku-window`
/// full-width screen clamping.
pub fn move_deskbar_window(x: f32, y: f32) {
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    #[cfg(target_os = "haiku")]
    // SAFETY: Finite scalar coordinates posted asynchronously onto Window 0's looper.
    unsafe {
        let _ = sys::renku_db_move_deskbar_window(x, y);
    }
    #[cfg(not(target_os = "haiku"))]
    let _ = (x, y);
}

/// Captures a verified `BMessenger` to Window 1 (`"DeskbarPopover"`) once at
/// startup so subsequent focusability toggles never scan `be_app`.
pub fn init_popover_handle() -> bool {
    #[cfg(target_os = "haiku")]
    // SAFETY: Stateless one-time lookup storing a verified BMessenger under gIpcMutex.
    unsafe {
        sys::renku_db_init_popover_handle() == 0
    }
    #[cfg(not(target_os = "haiku"))]
    {
        true
    }
}

/// Toggles `B_AVOID_FOCUS` on Window 1 (`"DeskbarPopover"`): enabled when
/// opening the interactive Renku Menu (so type-to-filter & keyboard navigation
/// work natively), disabled for hover previews/tooltips so they never steal focus.
/// Returns `true` when the native flag update succeeded.
pub fn set_popover_focusable(focusable: bool) -> bool {
    #[cfg(target_os = "haiku")]
    // SAFETY: Scalar boolean passed to C++ BWindow flag/focus helper using cached BMessenger.
    unsafe {
        sys::renku_db_set_popover_focusable(i32::from(focusable)) == 0
    }
    #[cfg(not(target_os = "haiku"))]
    {
        let _ = focusable;
        true
    }
}

/// Launches or delivers `B_REFS_RECEIVED` for `file_paths` to the target app.
pub fn launch_with_files(app_path: &str, app_sig: &str, file_paths: &[String]) -> bool {
    if file_paths.is_empty() || (app_path.is_empty() && app_sig.is_empty()) {
        return false;
    }
    #[cfg(target_os = "haiku")]
    {
        // Fail closed on interior NUL bytes in app_path/app_sig rather than silently dropping them.
        let c_app_path = if app_path.is_empty() {
            None
        } else {
            let Ok(c) = std::ffi::CString::new(app_path) else {
                return false;
            };
            Some(c)
        };
        let c_app_sig = if app_sig.is_empty() {
            None
        } else {
            let Ok(c) = std::ffi::CString::new(app_sig) else {
                return false;
            };
            Some(c)
        };
        let c_files: Vec<std::ffi::CString> = file_paths
            .iter()
            .take(32)
            .filter_map(|p| std::ffi::CString::new(p.as_str()).ok())
            .collect();
        if c_files.is_empty() {
            return false;
        }
        let ptrs: Vec<*const std::ffi::c_char> = c_files.iter().map(|c| c.as_ptr()).collect();
        let p_app = c_app_path
            .as_ref()
            .map_or(std::ptr::null(), |c| c.as_ptr());
        let p_sig = c_app_sig.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        // SAFETY: All CStrings live for the entire FFI call; `ptrs.len()` fits in i32 (<= 32).
        unsafe {
            sys::renku_db_launch_with_files(p_app, p_sig, ptrs.as_ptr(), ptrs.len() as i32) == 0
        }
    }
    #[cfg(not(target_os = "haiku"))]
    {
        let _ = (app_path, app_sig, file_paths);
        false
    }
}

/// Queries Haiku `BRoster` recent applications, documents, and folders.
pub fn list_recent_items() -> Vec<crate::menu::RecentItem> {
    #[cfg(target_os = "haiku")]
    {
        const MAX_RECENT: usize = 32;
        let mut raw = vec![sys::DbRecentRaw::default(); MAX_RECENT];
        // SAFETY: `raw` has capacity `MAX_RECENT` valid `DbRecentRaw` elements.
        let count = unsafe { sys::renku_db_list_recent_items(raw.as_mut_ptr(), MAX_RECENT as i32) };
        if count <= 0 {
            return Vec::new();
        }
        let n = (count as usize).min(MAX_RECENT);
        let mut out = Vec::with_capacity(n);
        for item in &raw[..n] {
            let name: String = sys::c_buf_to_string(&item.name)
                .chars()
                .filter(|&c| !crate::menu::is_unsafe_ui_char(c))
                .collect();
            let path = sys::c_buf_to_string(&item.path);
            if name.is_empty()
                || name.starts_with('.')
                || !path.starts_with('/')
                || path.chars().any(crate::menu::is_unsafe_ui_char)
                || std::path::Path::new(&path)
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                continue;
            }
            let category = match item.category {
                0 => crate::menu::RecentCategory::Application,
                2 => crate::menu::RecentCategory::Folder,
                _ => crate::menu::RecentCategory::Document,
            };
            out.push(crate::menu::RecentItem {
                name,
                path,
                category,
            });
        }
        out
    }
    #[cfg(not(target_os = "haiku"))]
    {
        Vec::new()
    }
}

pub fn close_window(token: i32) {
    #[cfg(target_os = "haiku")]
    // SAFETY: Scalar window token forwarded to C++ helper.
    unsafe {
        let _ = sys::renku_db_close_window(token);
    }
    #[cfg(not(target_os = "haiku"))]
    let _ = token;
}

pub fn quit_team(team_id: i32) {
    #[cfg(target_os = "haiku")]
    // SAFETY: Scalar Haiku team_id forwarded to C++ helper.
    unsafe {
        let _ = sys::renku_db_quit_team(team_id);
    }
    #[cfg(not(target_os = "haiku"))]
    let _ = team_id;
}

fn launch_path_bytes(path_bytes: &[u8]) -> bool {
    #[cfg(target_os = "haiku")]
    {
        let Ok(c) = std::ffi::CString::new(path_bytes) else {
            return false;
        };
        // SAFETY: `c` is a valid NUL-terminated C string alive for the call.
        unsafe { sys::renku_db_launch_path(c.as_ptr()) == 0 }
    }
    #[cfg(not(target_os = "haiku"))]
    {
        let _ = path_bytes;
        false
    }
}

pub fn launch_path(path: &str) -> bool {
    launch_path_bytes(path.as_bytes())
}

pub fn launch_signature(sig: &str) -> bool {
    #[cfg(target_os = "haiku")]
    {
        let Ok(c) = std::ffi::CString::new(sig) else {
            return false;
        };
        // SAFETY: `c` is a valid NUL-terminated C string alive for the call.
        unsafe { sys::renku_db_launch_signature(c.as_ptr()) == 0 }
    }
    #[cfg(not(target_os = "haiku"))]
    {
        let _ = sig;
        false
    }
}

/// Validates that a companion shell app binary name is a single safe path
/// component (no `/`, `\`, `..`, NUL, or control characters).
pub fn is_safe_shell_binary_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.bytes().any(|b| b < 0x20 || b == 0x7f)
}

/// Launches a RenkuOS companion shell app by probing `/boot/system/apps/<Name>`
/// and `<home>/config/apps/<Name>` before falling back to signature launch.
pub fn launch_shell_app(app_binary_name: &str, signature: &str) -> bool {
    if !is_safe_shell_binary_name(app_binary_name) {
        return false;
    }
    let sys_path = format!("/boot/system/apps/{app_binary_name}");
    if launch_path(&sys_path) {
        return true;
    }
    let home_path = renku_kit::user_home_dir("/boot/home")
        .join("config/apps")
        .join(app_binary_name);
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        if launch_path_bytes(home_path.as_os_str().as_bytes()) {
            return true;
        }
    }
    #[cfg(not(unix))]
    if launch_path(&home_path.to_string_lossy()) {
        return true;
    }
    launch_signature(signature)
}

pub fn inspect_app_path(path: &str) -> Option<(String, String)> {
    #[cfg(target_os = "haiku")]
    {
        let c = std::ffi::CString::new(path).ok()?;
        let mut sig = [0 as std::ffi::c_char; 160];
        let mut name = [0 as std::ffi::c_char; 128];
        // SAFETY: `c`, `sig`, and `name` are valid stack buffers of their declared sizes.
        let rc = unsafe {
            sys::renku_db_inspect_app_path(
                c.as_ptr(),
                sig.as_mut_ptr(),
                sig.len() as u32,
                name.as_mut_ptr(),
                name.len() as u32,
            )
        };
        if rc != 0 {
            return None;
        }
        Some((sys::c_buf_to_string(&sig), sys::c_buf_to_string(&name)))
    }
    #[cfg(not(target_os = "haiku"))]
    {
        let name = std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("App")
            .to_string();
        Some((String::new(), name))
    }
}

const MAX_ICON_PNG_ATTR_BYTES: usize = 65_536;
const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Decodes a bounded PNG image (e.g. from a Linux shortcut's `RSL:ICON_PNG` BFS
/// attribute) into an aspect-preserving letterboxed `dim x dim` BGRA32 buffer.
pub fn decode_png_icon_to_bgra(png_bytes: &[u8], dim: u32) -> Option<Vec<u8>> {
    let d = dim.clamp(16, 128);
    if png_bytes.len() < PNG_MAGIC.len()
        || png_bytes.len() > MAX_ICON_PNG_ATTR_BYTES
        || !png_bytes.starts_with(&PNG_MAGIC)
    {
        return None;
    }
    let mut reader = image::ImageReader::with_format(
        std::io::Cursor::new(png_bytes),
        image::ImageFormat::Png,
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(8 * 1024 * 1024);
    reader.limits(limits);
    let dyn_img = reader.decode().ok()?;
    let rgba = dyn_img.to_rgba8();
    let (sw, sh) = rgba.dimensions();
    if sw == 0 || sh == 0 {
        return None;
    }
    let (draw_w, draw_h) = if sw > sh {
        let h = ((u64::from(sh) * u64::from(d) + u64::from(sw) / 2) / u64::from(sw))
            .clamp(1, u64::from(d)) as u32;
        (d, h)
    } else if sh > sw {
        let w = ((u64::from(sw) * u64::from(d) + u64::from(sh) / 2) / u64::from(sh))
            .clamp(1, u64::from(d)) as u32;
        (w, d)
    } else {
        (d, d)
    };
    let resized = if sw == draw_w && sh == draw_h {
        rgba
    } else {
        image::imageops::resize(
            &rgba,
            draw_w,
            draw_h,
            image::imageops::FilterType::Triangle,
        )
    };
    let off_x = (d - draw_w) / 2;
    let off_y = (d - draw_h) / 2;
    let mut out = vec![0u8; (d as usize) * (d as usize) * 4];
    for y in 0..draw_h {
        for x in 0..draw_w {
            let p = resized.get_pixel(x, y).0;
            let dst = (((y + off_y) * d + (x + off_x)) as usize) * 4;
            out[dst] = p[2]; // B
            out[dst + 1] = p[1]; // G
            out[dst + 2] = p[0]; // R
            out[dst + 3] = p[3]; // A
        }
    }
    Some(out)
}

pub fn load_app_icon_bgra(path: &str, signature: &str, dim: u32) -> Option<Vec<u8>> {
    let d = dim.clamp(16, 128);
    #[cfg(target_os = "haiku")]
    {
        let cp = std::ffi::CString::new(path).ok()?;
        let cs = std::ffi::CString::new(signature).ok()?;
        if !path.is_empty() {
            let mut png_buf = vec![0u8; MAX_ICON_PNG_ATTR_BYTES];
            // SAFETY: `cp` and `png_buf` remain valid for the synchronous FFI call.
            let n = unsafe {
                sys::renku_db_read_icon_png_attr(
                    cp.as_ptr(),
                    png_buf.as_mut_ptr(),
                    png_buf.len() as u32,
                )
            };
            if n > 0
                && let Some(bgra) = decode_png_icon_to_bgra(&png_buf[..n as usize], d)
            {
                return Some(bgra);
            }
        }
        let byte_len = (d as usize).checked_mul(d as usize)?.checked_mul(4)?;
        let out_cap = u32::try_from(byte_len).ok()?;
        let mut out = vec![0u8; byte_len];
        // SAFETY: `cp`, `cs`, and `out` (sized `out_cap`) remain valid for the call.
        let rc = unsafe {
            sys::renku_db_load_icon_bgra(cp.as_ptr(), cs.as_ptr(), d, out.as_mut_ptr(), out_cap)
        };
        if rc == 0 {
            return Some(out);
        }
        None
    }
    #[cfg(not(target_os = "haiku"))]
    {
        let _ = (path, signature, d);
        None
    }
}

/// Fast zero-IPC local clock and theme polarity update (`localtime_r` +
/// `ui_color`), avoiding per-second Media/Network/Notification IPC polling.
pub fn refresh_local_clock(tray: &mut TrayStatus) {
    #[cfg(target_os = "haiku")]
    {
        let mut is_dark = u8::from(tray.is_dark);
        // SAFETY: All 7 out-pointers reference initialized fields of `tray` / local `is_dark`.
        let rc = unsafe {
            sys::renku_db_query_local_clock(
                &mut tray.hour,
                &mut tray.minute,
                &mut tray.second,
                &mut tray.weekday_sun0,
                &mut tray.day,
                &mut tray.month,
                &mut is_dark,
            )
        };
        if rc == 0 {
            tray.is_dark = is_dark != 0;
        }
    }
    #[cfg(not(target_os = "haiku"))]
    {
        let _ = tray;
    }
}

pub fn start_watcher() {
    #[cfg(target_os = "haiku")]
    // SAFETY: Idempotent C++ watcher thread initializer; paired with `stop_watcher`.
    unsafe {
        let _ = sys::renku_db_watcher_start();
    }
}

pub fn take_watcher_events() -> u32 {
    #[cfg(target_os = "haiku")]
    // SAFETY: Atomic exchange of watcher event bitmask in C++ bridge.
    unsafe {
        sys::renku_db_watcher_take_events()
    }
    #[cfg(not(target_os = "haiku"))]
    {
        0
    }
}

pub fn stop_watcher() {
    #[cfg(target_os = "haiku")]
    // SAFETY: Idempotent C++ watcher teardown called before BApplication exit.
    unsafe {
        let _ = sys::renku_db_watcher_stop();
    }
}

pub fn install_deskbar_ipc(
    position: DeskbarPosition,
    expanded: bool,
    always_on_top: bool,
    auto_raise: bool,
    auto_hide: bool,
) {
    #[cfg(target_os = "haiku")]
    // SAFETY: Registers Deskbar IPC filter on active BApplication; paired with `uninstall_deskbar_ipc`.
    unsafe {
        let _ = sys::renku_db_ipc_install(
            position.to_haiku_location(),
            u8::from(expanded),
            u8::from(always_on_top),
            u8::from(auto_raise),
            u8::from(auto_hide),
        );
    }
    #[cfg(not(target_os = "haiku"))]
    let _ = (position, expanded, always_on_top, auto_raise, auto_hide);
}

pub fn uninstall_deskbar_ipc() {
    #[cfg(target_os = "haiku")]
    // SAFETY: Idempotent unregistration of Deskbar IPC filter prior to BApplication teardown.
    unsafe {
        sys::renku_db_ipc_uninstall();
    }
}

pub fn update_deskbar_ipc_state(
    position: DeskbarPosition,
    expanded: bool,
    always_on_top: bool,
    auto_raise: bool,
    auto_hide: bool,
) {
    #[cfg(target_os = "haiku")]
    // SAFETY: Updates atomic/mutex-guarded IPC state in C++ bridge with scalar args.
    unsafe {
        sys::renku_db_ipc_update_state(
            position.to_haiku_location(),
            u8::from(expanded),
            u8::from(always_on_top),
            u8::from(auto_raise),
            u8::from(auto_hide),
        );
    }
    #[cfg(not(target_os = "haiku"))]
    let _ = (position, expanded, always_on_top, auto_raise, auto_hide);
}

pub fn decode_ipc_command(kind: i32, value: i32, flag: u8) -> Option<DeskbarIpcCommand> {
    match kind {
        1 => DeskbarPosition::from_haiku_location(value).map(|position| {
            DeskbarIpcCommand::SetLocation {
                position,
                expanded: flag != 0,
            }
        }),
        2 => Some(DeskbarIpcCommand::Expand(flag != 0)),
        3 => Some(DeskbarIpcCommand::AlwaysOnTop(flag != 0)),
        4 => Some(DeskbarIpcCommand::AutoRaise(flag != 0)),
        5 => Some(DeskbarIpcCommand::AutoHide(flag != 0)),
        6 => Some(DeskbarIpcCommand::ReloadSettings),
        7 => Some(DeskbarIpcCommand::ShowPreferences),
        _ => None,
    }
}

pub fn poll_deskbar_ipc_command() -> Option<DeskbarIpcCommand> {
    #[cfg(target_os = "haiku")]
    {
        let mut raw = sys::DbIpcCommandRaw::default();
        // SAFETY: `raw` is a stack-allocated `DbIpcCommandRaw` whose ABI matches C++ `static_assert`.
        if unsafe { sys::renku_db_ipc_poll_command(&mut raw) } == 0 {
            return None;
        }
        decode_ipc_command(raw.kind, raw.value, raw.flag)
    }
    #[cfg(not(target_os = "haiku"))]
    {
        None
    }
}

/// Broadcasts a non-blocking live settings/pins reload message to any running
/// `RenkuDeskbar` instance (`application/x-vnd.Be-TSKB` or preview mode).
pub fn notify_settings_changed() -> bool {
    #[cfg(target_os = "haiku")]
    // SAFETY: Non-blocking BRoster/BMessenger broadcast with no borrowed pointers.
    unsafe {
        sys::renku_db_notify_settings_changed() > 0
    }
    #[cfg(not(target_os = "haiku"))]
    {
        false
    }
}

/// Queries whether `RenkuDeskbar` or classic `/system/Deskbar` is currently active.
pub fn deskbar_runtime_status() -> DeskbarRuntimeStatus {
    #[cfg(target_os = "haiku")]
    // SAFETY: Stateless BRoster app_info query returning an integer status code.
    match unsafe { sys::renku_db_runtime_status() } {
        2 => DeskbarRuntimeStatus::RenkuDeskbarActive,
        1 => DeskbarRuntimeStatus::ClassicDeskbarActive,
        _ => DeskbarRuntimeStatus::NotRunning,
    }
    #[cfg(not(target_os = "haiku"))]
    {
        DeskbarRuntimeStatus::RenkuDeskbarActive
    }
}

/// Launches `/boot/system/apps/RenkuDeskbar --replace` via `BRoster::Launch`
/// so a user currently on classic Deskbar can switch immediately.
pub fn switch_to_renku_deskbar() -> bool {
    #[cfg(target_os = "haiku")]
    // SAFETY: Stateless BRoster launch of fixed system RenkuDeskbar path with `--replace`.
    unsafe {
        sys::renku_db_switch_to_renku_deskbar() == 0
    }
    #[cfg(not(target_os = "haiku"))]
    {
        true
    }
}

pub fn check_slide_hide_watchdog() {
    #[cfg(target_os = "haiku")]
    // SAFETY: Stateless C++ watchdog poll restoring Deskbar if slide-hide timed out.
    unsafe {
        sys::renku_db_check_slide_hide_watchdog();
    }
}

pub fn system_power(reboot: bool) {
    #[cfg(target_os = "haiku")]
    // SAFETY: Scalar boolean forwarded to C++ BRoster/shutdown helper.
    unsafe {
        let _ = sys::renku_db_system_power(i32::from(reboot));
    }
    #[cfg(not(target_os = "haiku"))]
    let _ = reboot;
}

/// Attaches the native Haiku `"Status"` (`BShelf`) replicant tray inside
/// Window 0 (`"Deskbar"`) and asynchronously loads saved replicants from
/// `/boot/home/config/settings/deskbar/replicants`.
#[expect(clippy::too_many_arguments, reason = "mirrors C ABI renku_db_replicant_tray_init parameters")]
pub fn init_replicant_tray(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    bg_rgb: u32,
    fg_rgb: u32,
    vertical_wrap: bool,
    persist_settings: bool,
) -> bool {
    #[cfg(target_os = "haiku")]
    // SAFETY: Scalar coordinates/colors passed to C++ replicant tray initializer on Window 0.
    unsafe {
        sys::renku_db_replicant_tray_init(
            x,
            y,
            w,
            h,
            bg_rgb,
            fg_rgb,
            u8::from(vertical_wrap),
            u8::from(persist_settings),
        ) == 0
    }
    #[cfg(not(target_os = "haiku"))]
    {
        let _ = (x, y, w, h, bg_rgb, fg_rgb, vertical_wrap, persist_settings);
        false
    }
}

/// Repositions, resizes, shows/hides, and re-themes the native `"Status"`
/// replicant tray on Window 0's own looper thread (lock-free from Rust).
#[expect(clippy::too_many_arguments, reason = "mirrors C ABI renku_db_replicant_tray_configure parameters")]
pub fn configure_replicant_tray(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    visible: bool,
    bg_rgb: u32,
    fg_rgb: u32,
    vertical_wrap: bool,
) {
    #[cfg(target_os = "haiku")]
    // SAFETY: Scalar layout/theme args posted asynchronously to Window 0 looper.
    unsafe {
        sys::renku_db_replicant_tray_configure(
            x,
            y,
            w,
            h,
            u8::from(visible),
            bg_rgb,
            fg_rgb,
            u8::from(vertical_wrap),
        );
    }
    #[cfg(not(target_os = "haiku"))]
    {
        let _ = (x, y, w, h, visible, bg_rgb, fg_rgb, vertical_wrap);
    }
}

/// Reads the live count and measured pixel footprint of the native replicants.
pub fn query_replicant_tray_metrics() -> crate::replicants::ReplicantTrayMetrics {
    #[cfg(target_os = "haiku")]
    {
        let mut count = 0u32;
        let mut w = 0.0f32;
        let mut h = 0.0f32;
        // SAFETY: `count`, `w`, and `h` are initialized stack locals for the call.
        unsafe {
            sys::renku_db_replicant_tray_metrics(&mut count, &mut w, &mut h);
        }
        crate::replicants::ReplicantTrayMetrics {
            count,
            content_w: sanitize_tray_dim(w),
            content_h: sanitize_tray_dim(h),
        }
    }
    #[cfg(not(target_os = "haiku"))]
    {
        crate::replicants::ReplicantTrayMetrics::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_byte_len_and_tray_dim_sanitizers_reject_invalid_values() {
        assert_eq!(validated_preview_byte_len(100, 50, 100 * 50 * 4), Some(20_000));
        assert_eq!(validated_preview_byte_len(100, 50, 19_999), None);
        assert_eq!(validated_preview_byte_len(0, 50, 100_000), None);
        assert_eq!(validated_preview_byte_len(-4, 50, 100_000), None);
        assert_eq!(validated_preview_byte_len(i32::MAX, i32::MAX, usize::MAX), None);

        assert_eq!(sanitize_tray_dim(f32::NAN), 0.0);
        assert_eq!(sanitize_tray_dim(f32::INFINITY), 0.0);
        assert_eq!(sanitize_tray_dim(-12.0), 0.0);
        assert_eq!(sanitize_tray_dim(99999.0), 4096.0);
        assert_eq!(sanitize_tray_dim(187.5), 187.5);
    }

    #[test]
    fn tray_visual_equality_ignores_hidden_seconds_and_sub_bucket_jitter() {
        let base = TrayStatus::default();

        // Changing seconds when show_seconds == false must NOT trigger a redraw
        let mut sec_only = base;
        sec_only.second = 42;
        assert!(base.visually_equal(&sec_only, false));
        assert!(!base.visually_equal(&sec_only, true));

        // Sub-bucket Wi-Fi RSSI & volume jitter must NOT trigger a redraw
        let mut jitter = base;
        jitter.wifi_signal = 74; // both 78 and 74 -> 3 bars
        jitter.audio_volume = 0.65; // both 0.72 and 0.65 -> level 2
        assert!(base.visually_equal(&jitter, false));

        // Crossing a visual bucket (Wi-Fi bars, volume level, minute, battery, unread, theme) DOES redraw
        let mut wifi_up = base;
        wifi_up.wifi_signal = 85; // 4 bars
        assert!(!base.visually_equal(&wifi_up, false));

        let mut min_up = base;
        min_up.minute = base.minute + 1;
        assert!(!base.visually_equal(&min_up, false));

        let mut dark = base;
        dark.is_dark = !base.is_dark;
        assert!(!base.visually_equal(&dark, false));
    }

    #[test]
    fn decode_ipc_command_maps_all_protocol_kinds_including_show_preferences() {
        assert_eq!(
            decode_ipc_command(1, 0, 1),
            Some(DeskbarIpcCommand::SetLocation {
                position: DeskbarPosition::Top,
                expanded: true,
            })
        );
        assert_eq!(decode_ipc_command(1, 99, 1), None);
        assert_eq!(decode_ipc_command(2, 0, 0), Some(DeskbarIpcCommand::Expand(false)));
        assert_eq!(decode_ipc_command(3, 0, 1), Some(DeskbarIpcCommand::AlwaysOnTop(true)));
        assert_eq!(decode_ipc_command(4, 0, 1), Some(DeskbarIpcCommand::AutoRaise(true)));
        assert_eq!(decode_ipc_command(5, 0, 0), Some(DeskbarIpcCommand::AutoHide(false)));
        assert_eq!(decode_ipc_command(6, 0, 0), Some(DeskbarIpcCommand::ReloadSettings));
        assert_eq!(decode_ipc_command(7, 0, 0), Some(DeskbarIpcCommand::ShowPreferences));
        assert_eq!(decode_ipc_command(0, 0, 0), None);
        assert_eq!(decode_ipc_command(8, 0, 0), None);
    }

    #[test]
    fn shell_binary_name_rejects_traversal_and_path_separators() {
        assert!(is_safe_shell_binary_name("RenkuSpotLight"));
        assert!(!is_safe_shell_binary_name(""));
        assert!(!is_safe_shell_binary_name("."));
        assert!(!is_safe_shell_binary_name(".."));
        assert!(!is_safe_shell_binary_name("../bin/sh"));
        assert!(!is_safe_shell_binary_name("sub/App"));
        assert!(!is_safe_shell_binary_name("App\0Bad"));
        assert!(!launch_shell_app("../bin/sh", ""));
    }

    #[test]
    fn decode_png_icon_to_bgra_letterboxes_swizzles_and_rejects_invalid_inputs() {
        use image::{ImageEncoder, codecs::png::PngEncoder};

        // Non-PNG & oversized inputs must be rejected cleanly
        assert!(decode_png_icon_to_bgra(b"not a png", 32).is_none());
        assert!(decode_png_icon_to_bgra(&[], 32).is_none());

        // Encode a 16x8 solid orange-red RGBA PNG (R=0xFF, G=0x6B, B=0x10, A=0xFF)
        let mut rgba = Vec::with_capacity(16 * 8 * 4);
        for _ in 0..(16 * 8) {
            rgba.extend_from_slice(&[0xFF, 0x6B, 0x10, 0xFF]);
        }
        let mut png_bytes = Vec::new();
        PngEncoder::new(&mut png_bytes)
            .write_image(&rgba, 16, 8, image::ExtendedColorType::Rgba8)
            .expect("encode test PNG");

        let bgra = decode_png_icon_to_bgra(&png_bytes, 32).expect("decode valid PNG");
        assert_eq!(bgra.len(), 32 * 32 * 4);

        // Top letterbox margin (y=0) must be transparent; center pixel (16, 16) must be BGRA
        assert_eq!(&bgra[0..4], &[0, 0, 0, 0]);
        let center = (16 * 32 + 16) * 4;
        assert_eq!(bgra[center], 0x10); // B
        assert_eq!(bgra[center + 1], 0x6B); // G
        assert_eq!(bgra[center + 2], 0xFF); // R
        assert_eq!(bgra[center + 3], 0xFF); // A
    }
}
