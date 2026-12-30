// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Pinned applications persistence, drag-to-reorder, Tracker drop-to-pin, and
//! reconciliation against live `BRoster` running teams.

#![forbid(unsafe_code)]

use renku_kit::{atomic_write_private, read_bounded_file_nofollow, user_home_dir};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Maximum number of pinned applications permitted in `PinnedStore`.
pub const MAX_PINNED_APPS: usize = 64;
const MAX_PINNED_JSON_BYTES: usize = 256 * 1024;
const MAX_PINNED_PATH_BYTES: usize = 1024;
const MAX_PINNED_SIG_BYTES: usize = 256;
const MAX_PINNED_NAME_CHARS: usize = 128;

fn is_bidi_or_control(ch: char) -> bool {
    crate::menu::is_unsafe_ui_char(ch)
}

fn sanitize_pinned_app(app: PinnedApp) -> Option<PinnedApp> {
    let path = app.path.trim();
    let signature = app.signature.trim();
    if path.is_empty() && signature.is_empty() {
        return None;
    }
    if !path.is_empty()
        && (path.len() > MAX_PINNED_PATH_BYTES
            || !path.starts_with('/')
            || path.chars().any(is_bidi_or_control)
            || Path::new(path)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir)))
    {
        return None;
    }
    if !signature.is_empty()
        && (signature.len() > MAX_PINNED_SIG_BYTES || signature.chars().any(is_bidi_or_control))
    {
        return None;
    }
    let clean_name: String = app
        .display_name
        .chars()
        .filter(|c| !is_bidi_or_control(*c))
        .take(MAX_PINNED_NAME_CHARS)
        .collect::<String>()
        .trim()
        .to_string();
    let display_name = if clean_name.is_empty() {
        Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| {
                n.chars()
                    .filter(|c| !is_bidi_or_control(*c))
                    .take(MAX_PINNED_NAME_CHARS)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "App".to_string())
    } else {
        clean_name
    };
    Some(PinnedApp {
        signature: signature.to_string(),
        path: path.to_string(),
        display_name,
    })
}

/// System/shell signatures excluded from the user-facing running apps list
/// (matches Deskbar's own team filtering plus RenkuOS shell overlays).
const HIDDEN_SIGNATURES: &[&str] = &[
    "application/x-vnd.be-tskb",
    "application/x-vnd.renkuos-deskbar",
    "application/x-vnd.renkuos-missioncontrol",
    "application/x-vnd.renkuos-spotlight",
    "application/x-vnd.renkuos-controlcenter",
    "application/x-vnd.renkuos-notificationcenter",
    "application/x-vnd.be-registrar",
    "application/x-vnd.haiku-registrar",
    "application/x-vnd.haiku-input_server",
    "application/x-vnd.haiku-app_server",
    "application/x-vnd.haiku-notification_server",
    "application/x-vnd.haiku-net_server",
    "application/x-vnd.haiku-media_server",
    "application/x-vnd.haiku-media_addon_server",
    "application/x-vnd.haiku-package_daemon",
    "application/x-vnd.haiku-launch_daemon",
    "application/x-vnd.haiku-mount_server",
    "application/x-vnd.haiku-debug_server",
    "application/x-vnd.haiku-syslog_daemon",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedApp {
    pub signature: String,
    pub path: String,
    pub display_name: String,
}

impl PinnedApp {
    pub fn matches_team(&self, signature: &str, path: &str) -> bool {
        if !self.signature.is_empty()
            && !signature.is_empty()
            && self.signature.eq_ignore_ascii_case(signature)
        {
            return true;
        }
        !self.path.is_empty() && !path.is_empty() && self.path == path
    }
}

/// Snapshot of a running user GUI application reported by the native bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningTeam {
    pub team_id: i32,
    pub signature: String,
    pub path: String,
    pub name: String,
    pub window_count: usize,
    pub is_active: bool,
    pub active_window_title: String,
    pub custom_icon_gen: u32,
}

/// A pinned icon slot merged with live running state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedSlot {
    pub app: PinnedApp,
    pub running: bool,
    pub active: bool,
    pub team_ids: Vec<i32>,
    pub window_count: usize,
    pub active_window_title: String,
    pub custom_icon_team: Option<i32>,
    pub custom_icon_gen: u32,
}

/// An unpinned running application shown after the pinned-apps divider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningAppEntry {
    pub signature: String,
    pub path: String,
    pub name: String,
    pub team_ids: Vec<i32>,
    pub window_count: usize,
    pub active: bool,
    pub active_window_title: String,
    pub custom_icon_team: Option<i32>,
    pub custom_icon_gen: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PinnedFile {
    version: u32,
    apps: Vec<PinnedApp>,
}

#[derive(Debug, Clone, Default)]
pub struct PinnedStore {
    apps: Vec<PinnedApp>,
}

impl PinnedStore {
    pub fn default_path() -> PathBuf {
        user_home_dir("/boot/home").join("config/settings/RenkuDeskbar/pinned.json")
    }

    pub fn from_apps(apps: Vec<PinnedApp>) -> Self {
        let mut store = Self { apps: Vec::new() };
        for app in apps {
            store.pin(app);
        }
        store
    }

    /// Default curated RenkuOS pinned apps (filtered to installed binaries when
    /// running on RenkuOS, falling back to the full starter set in tests/mock).
    pub fn default_renku_pins() -> Self {
        let candidates = [
            PinnedApp {
                signature: "application/x-vnd.Be-TRAK".into(),
                path: "/boot/system/Tracker".into(),
                display_name: "Tracker".into(),
            },
            PinnedApp {
                signature: "application/x-vnd.Haiku-Terminal".into(),
                path: "/boot/system/apps/Terminal".into(),
                display_name: "Terminal".into(),
            },
            PinnedApp {
                signature: "application/x-vnd.Haiku-StyledEdit".into(),
                path: "/boot/system/apps/StyledEdit".into(),
                display_name: "StyledEdit".into(),
            },
            PinnedApp {
                signature: "application/x-vnd.Haiku-WebPositive".into(),
                path: "/boot/system/apps/WebPositive".into(),
                display_name: "WebPositive".into(),
            },
            PinnedApp {
                signature: "application/x-vnd.Haiku-MediaPlayer".into(),
                path: "/boot/system/apps/MediaPlayer".into(),
                display_name: "MediaPlayer".into(),
            },
            PinnedApp {
                signature: "application/x-vnd.Haiku-Appearance".into(),
                path: "/boot/system/preferences/Appearance".into(),
                display_name: "Appearance".into(),
            },
        ];

        let existing: Vec<PinnedApp> = candidates
            .iter()
            .filter(|a| Path::new(&a.path).exists())
            .cloned()
            .collect();
        if existing.is_empty() {
            Self::from_apps(candidates.into_iter().collect())
        } else {
            Self::from_apps(existing)
        }
    }

    pub fn load_or_default(path: &Path) -> Self {
        if let Ok(raw) = read_bounded_file_nofollow(path, MAX_PINNED_JSON_BYTES)
            && let Ok(parsed) = serde_json::from_str::<PinnedFile>(&raw)
            && parsed.version == 1
        {
            return Self::from_apps(parsed.apps);
        }
        Self::default_renku_pins()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let payload = PinnedFile {
            version: 1,
            apps: self.apps.clone(),
        };
        let json = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
        atomic_write_private(path, json.as_bytes())
    }

    pub fn apps(&self) -> &[PinnedApp] {
        &self.apps
    }

    pub fn is_pinned(&self, signature: &str, path: &str) -> bool {
        self.index_of(signature, path).is_some()
    }

    pub fn index_of(&self, signature: &str, path: &str) -> Option<usize> {
        self.apps.iter().position(|a| a.matches_team(signature, path))
    }

    /// Appends `app` if valid, not already pinned, and below `MAX_PINNED_APPS`.
    /// Returns `true` when newly added.
    pub fn pin(&mut self, app: PinnedApp) -> bool {
        if self.apps.len() >= MAX_PINNED_APPS {
            return false;
        }
        let Some(clean) = sanitize_pinned_app(app) else {
            return false;
        };
        if self.is_pinned(&clean.signature, &clean.path) {
            return false;
        }
        self.apps.push(clean);
        true
    }

    /// Removes the matching pinned app. Returns `true` if an entry was removed.
    pub fn unpin(&mut self, signature: &str, path: &str) -> bool {
        let before = self.apps.len();
        self.apps.retain(|a| !a.matches_team(signature, path));
        self.apps.len() != before
    }

    /// Reorders a pinned app from `from_idx` to `to_idx` (used by drag-to-reorder).
    pub fn move_index(&mut self, from_idx: usize, to_idx: usize) -> bool {
        if from_idx >= self.apps.len() || to_idx >= self.apps.len() || from_idx == to_idx {
            return false;
        }
        let item = self.apps.remove(from_idx);
        self.apps.insert(to_idx, item);
        true
    }

    /// Moves a pinned app earlier (`delta < 0`) or later (`delta > 0`).
    pub fn shift_app(&mut self, signature: &str, path: &str, delta: isize) -> bool {
        let Some(idx) = self.apps.iter().position(|a| a.matches_team(signature, path)) else {
            return false;
        };
        let max_idx = self.apps.len().saturating_sub(1) as isize;
        let target = (idx as isize).saturating_add(delta).clamp(0, max_idx) as usize;
        self.move_index(idx, target)
    }
}

pub fn is_hidden_shell_signature(signature: &str) -> bool {
    let lower = signature.trim().to_ascii_lowercase();
    HIDDEN_SIGNATURES.iter().any(|&h| h == lower)
}

/// Reconciles ordered pinned apps against live `BRoster` teams, grouping multi-team
/// instances sharing a signature into one crisp slot and separating unpinned running
/// GUI applications cleanly.
pub fn merge_pinned_and_running(
    store: &PinnedStore,
    running: &[RunningTeam],
) -> (Vec<PinnedSlot>, Vec<RunningAppEntry>) {
    let mut matched_teams: HashSet<i32> = HashSet::new();
    let mut pinned_slots = Vec::with_capacity(store.apps().len());

    for pin in store.apps() {
        let mut team_ids = Vec::new();
        let mut window_count = 0usize;
        let mut active = false;
        let mut active_title = String::new();
        let mut custom_icon_team: Option<i32> = None;
        let mut custom_icon_gen: u32 = 0;

        for t in running {
            if matched_teams.contains(&t.team_id) || is_hidden_shell_signature(&t.signature) {
                continue;
            }
            if pin.matches_team(&t.signature, &t.path) {
                matched_teams.insert(t.team_id);
                team_ids.push(t.team_id);
                window_count += t.window_count;
                if t.custom_icon_gen > 0 && (t.is_active || custom_icon_gen == 0) {
                    custom_icon_team = Some(t.team_id);
                    custom_icon_gen = t.custom_icon_gen;
                }
                if t.is_active {
                    active = true;
                    if !t.active_window_title.is_empty() {
                        active_title = t.active_window_title.clone();
                    }
                } else if active_title.is_empty() && !t.active_window_title.is_empty() {
                    active_title = t.active_window_title.clone();
                }
            }
        }

        pinned_slots.push(PinnedSlot {
            app: pin.clone(),
            running: !team_ids.is_empty(),
            active,
            team_ids,
            window_count,
            active_window_title: active_title,
            custom_icon_team,
            custom_icon_gen,
        });
    }

    let mut unpinned: Vec<RunningAppEntry> = Vec::new();
    for t in running {
        if matched_teams.contains(&t.team_id) || is_hidden_shell_signature(&t.signature) {
            continue;
        }
        // Only show unpinned teams that have at least one visible window or are
        // standard user GUI apps (filtering out headless background services).
        if t.window_count == 0 && !t.path.contains("/apps/") && !t.path.contains("/preferences/") {
            continue;
        }
        if let Some(existing) = unpinned.iter_mut().find(|u| {
            if !u.signature.is_empty() && !t.signature.is_empty() {
                u.signature.eq_ignore_ascii_case(&t.signature)
            } else {
                !u.path.is_empty() && u.path == t.path
            }
        }) {
            existing.team_ids.push(t.team_id);
            existing.window_count += t.window_count;
            if t.custom_icon_gen > 0 && (t.is_active || existing.custom_icon_gen == 0) {
                existing.custom_icon_team = Some(t.team_id);
                existing.custom_icon_gen = t.custom_icon_gen;
            }
            if t.is_active {
                existing.active = true;
                if !t.name.is_empty() {
                    existing.name = t.name.clone();
                }
                if !t.active_window_title.is_empty() {
                    existing.active_window_title = t.active_window_title.clone();
                }
            }
        } else {
            unpinned.push(RunningAppEntry {
                signature: t.signature.clone(),
                path: t.path.clone(),
                name: t.name.clone(),
                team_ids: vec![t.team_id],
                window_count: t.window_count,
                active: t.is_active,
                active_window_title: t.active_window_title.clone(),
                custom_icon_team: (t.custom_icon_gen > 0).then_some(t.team_id),
                custom_icon_gen: t.custom_icon_gen,
            });
        }
    }

    (pinned_slots, unpinned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_app(sig: &str, name: &str) -> PinnedApp {
        PinnedApp {
            signature: sig.into(),
            path: format!("/boot/system/apps/{name}"),
            display_name: name.into(),
        }
    }

    #[test]
    fn pin_unpin_dedup_and_drag_reorder_preserve_order() {
        let mut store = PinnedStore::from_apps(vec![
            sample_app("application/x-vnd.Be-TRAK", "Tracker"),
            sample_app("application/x-vnd.Haiku-Terminal", "Terminal"),
            sample_app("application/x-vnd.Haiku-StyledEdit", "StyledEdit"),
        ]);
        // Duplicate pin (case-insensitive signature) is ignored
        assert!(!store.pin(sample_app("APPLICATION/X-VND.HAIKU-TERMINAL", "Terminal")));
        assert_eq!(store.apps().len(), 3);

        // Drag StyledEdit (2) to slot 0
        assert!(store.move_index(2, 0));
        let names: Vec<&str> = store.apps().iter().map(|a| a.display_name.as_str()).collect();
        assert_eq!(names, vec!["StyledEdit", "Tracker", "Terminal"]);

        // Shift Tracker right by +1
        assert!(store.shift_app("application/x-vnd.Be-TRAK", "", 1));
        let names: Vec<&str> = store.apps().iter().map(|a| a.display_name.as_str()).collect();
        assert_eq!(names, vec!["StyledEdit", "Terminal", "Tracker"]);

        // Unpin Terminal
        assert!(store.unpin("application/x-vnd.Haiku-Terminal", ""));
        assert!(!store.is_pinned("application/x-vnd.Haiku-Terminal", ""));
        assert_eq!(store.apps().len(), 2);
    }

    #[test]
    fn merges_pinned_slots_with_running_teams_and_hides_shell_daemons() {
        let store = PinnedStore::from_apps(vec![
            sample_app("application/x-vnd.Haiku-Terminal", "Terminal"),
            sample_app("application/x-vnd.Haiku-WebPositive", "WebPositive"),
        ]);
        let teams = vec![
            RunningTeam {
                team_id: 10,
                signature: "application/x-vnd.Be-TSKB".into(),
                path: "/boot/system/Deskbar".into(),
                name: "Deskbar".into(),
                window_count: 1,
                is_active: false,
                active_window_title: "Deskbar".into(),
                custom_icon_gen: 0,
            },
            RunningTeam {
                team_id: 20,
                signature: "application/x-vnd.Haiku-Terminal".into(),
                path: "/boot/system/apps/Terminal".into(),
                name: "Terminal".into(),
                window_count: 2,
                is_active: true,
                active_window_title: "Terminal: ~/projects".into(),
                custom_icon_gen: 0,
            },
            RunningTeam {
                team_id: 30,
                signature: "application/x-vnd.Haiku-DeskCalc".into(),
                path: "/boot/system/apps/DeskCalc".into(),
                name: "DeskCalc".into(),
                window_count: 1,
                is_active: false,
                active_window_title: "DeskCalc".into(),
                custom_icon_gen: 0,
            },
        ];

        let (pinned, unpinned) = merge_pinned_and_running(&store, &teams);
        assert_eq!(pinned.len(), 2);
        assert!(pinned[0].running && pinned[0].active && pinned[0].window_count == 2);
        assert!(!pinned[1].running && !pinned[1].active);
        assert_eq!(unpinned.len(), 1);
        assert_eq!(unpinned[0].name, "DeskCalc");
    }

    #[test]
    fn pinned_store_persists_atomically_and_reloads() {
        let dir = std::env::temp_dir().join(format!("renku_deskbar_pin_{}", std::process::id()));
        let path = dir.join("pinned.json");
        let store = PinnedStore::from_apps(vec![
            sample_app("application/x-vnd.Be-TRAK", "Tracker"),
            sample_app("application/x-vnd.Haiku-Terminal", "Terminal"),
        ]);
        store.save(&path).expect("save succeeds");
        let reloaded = PinnedStore::load_or_default(&path);
        assert_eq!(reloaded.apps(), store.apps());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_store_caps_pins_at_max_and_never_matches_one_team_twice() {
        let mut store = PinnedStore::default();
        for i in 0..80 {
            let ok = store.pin(sample_app(&format!("application/x-vnd.Test-{i}"), &format!("App{i}")));
            if i < 64 {
                assert!(ok);
            } else {
                assert!(!ok, "pin cap of 64 must be enforced");
            }
        }
        assert_eq!(store.apps().len(), 64);

        // Two pins that can both match the same running team (one via sig, one via path)
        let dup_store = PinnedStore {
            apps: vec![
                PinnedApp {
                    signature: "application/x-vnd.Haiku-Terminal".into(),
                    path: "/other/path".into(),
                    display_name: "TerminalA".into(),
                },
                PinnedApp {
                    signature: String::new(),
                    path: "/boot/system/apps/Terminal".into(),
                    display_name: "TerminalB".into(),
                },
            ],
        };
        let teams = vec![RunningTeam {
            team_id: 99,
            signature: "application/x-vnd.Haiku-Terminal".into(),
            path: "/boot/system/apps/Terminal".into(),
            name: "Terminal".into(),
            window_count: 1,
            is_active: true,
            active_window_title: "Terminal".into(),
            custom_icon_gen: 0,
        }];
        let (slots, _) = merge_pinned_and_running(&dup_store, &teams);
        assert!(slots[0].running);
        assert!(!slots[1].running, "a team must never be claimed by two pinned slots");
    }

    #[test]
    fn rejects_invalid_pinned_json_version_paths_bidi_and_extreme_shift_deltas() {
        let dir = std::env::temp_dir().join(format!("renku_deskbar_pin_sec_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pinned.json");

        // Unsupported version falls back cleanly to default pins
        std::fs::write(&path, r#"{"version": 99, "apps": []}"#).unwrap();
        let loaded = PinnedStore::load_or_default(&path);
        assert!(!loaded.apps().is_empty());

        let mut store = PinnedStore::default();
        // Relative or parent-traversal path must be rejected
        assert!(!store.pin(PinnedApp {
            signature: String::new(),
            path: "relative/bin".into(),
            display_name: "Bad".into(),
        }));
        assert!(!store.pin(PinnedApp {
            signature: String::new(),
            path: "/boot/system/../../etc/passwd".into(),
            display_name: "Bad".into(),
        }));
        // BiDi override & control chars stripped from display name; length capped
        assert!(store.pin(PinnedApp {
            signature: "application/x-vnd.Test-Clean".into(),
            path: "/boot/system/apps/Clean".into(),
            display_name: format!("Clean\u{202E}App\n{}", "x".repeat(200)),
        }));
        let clean = &store.apps()[0];
        assert!(!clean.display_name.contains('\u{202E}'));
        assert!(!clean.display_name.contains('\n'));
        assert!(clean.display_name.chars().count() <= MAX_PINNED_NAME_CHARS);

        // Extreme shift deltas never overflow
        assert!(store.pin(sample_app("application/x-vnd.Test-2", "App2")));
        assert!(store.shift_app("application/x-vnd.Test-Clean", "", isize::MAX));
        assert!(store.shift_app("application/x-vnd.Test-Clean", "", isize::MIN));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_team_icon_gen_and_name_propagate_into_running_app_entry() {
        let store = PinnedStore::default();
        let teams = vec![RunningTeam {
            team_id: 232,
            signature: "application/x-vnd.RSL-GuiBridge".into(),
            path: "/boot/system/bin/rsl-gui".into(),
            name: "Firefox".into(),
            window_count: 1,
            is_active: true,
            active_window_title: "Mozilla Firefox".into(),
            custom_icon_gen: 7,
        }];
        let (_, unpinned) = merge_pinned_and_running(&store, &teams);
        assert_eq!(unpinned.len(), 1);
        assert_eq!(unpinned[0].name, "Firefox");
        assert_eq!(unpinned[0].custom_icon_gen, 7);
        assert_eq!(unpinned[0].custom_icon_team, Some(232));
    }

    #[test]
    fn distinct_signatures_sharing_host_binary_stay_separate_running_apps() {
        let store = PinnedStore::default();
        let teams = vec![
            RunningTeam {
                team_id: 601,
                signature: "application/x-vnd.RSL-App.google-chrome".into(),
                path: "/boot/system/bin/rsl-gui".into(),
                name: "WebGL Aquarium - Google Chrome".into(),
                window_count: 1,
                is_active: true,
                active_window_title: "WebGL Aquarium - Google Chrome".into(),
                custom_icon_gen: 11,
            },
            RunningTeam {
                team_id: 602,
                signature: "application/x-vnd.RSL-App.code".into(),
                path: "/boot/system/bin/rsl-gui".into(),
                name: "main.rs - Visual Studio Code".into(),
                window_count: 1,
                is_active: false,
                active_window_title: "main.rs - Visual Studio Code".into(),
                custom_icon_gen: 12,
            },
        ];
        let (_, unpinned) = merge_pinned_and_running(&store, &teams);
        assert_eq!(unpinned.len(), 2);
        assert_eq!(unpinned[0].name, "WebGL Aquarium - Google Chrome");
        assert_eq!(unpinned[0].team_ids, vec![601]);
        assert_eq!(unpinned[0].custom_icon_gen, 11);
        assert_eq!(unpinned[1].name, "main.rs - Visual Studio Code");
        assert_eq!(unpinned[1].team_ids, vec![602]);
        assert_eq!(unpinned[1].custom_icon_gen, 12);
    }
}
