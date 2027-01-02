// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Localization catalog loader (`.catkeys`) for `RenkuDeskbar` across 5 locales
//! (`en`, `fr`, `de`, `es`, `ja`), plus localized short date/clock formatting.

#![forbid(unsafe_code)]

use renku_kit::{
    detect_system_locale, read_bounded_file_nofollow, safe_locale_code, user_home_dir,
};
use std::collections::HashMap;
use std::path::PathBuf;

const MAX_CATKEYS_BYTES: usize = 64 * 1024;

const EMBED_EN: &str = include_str!("../data/locale/catalogs/en.catkeys");
const EMBED_FR: &str = include_str!("../data/locale/catalogs/fr.catkeys");
const EMBED_DE: &str = include_str!("../data/locale/catalogs/de.catkeys");
const EMBED_ES: &str = include_str!("../data/locale/catalogs/es.catkeys");
const EMBED_JA: &str = include_str!("../data/locale/catalogs/ja.catkeys");

#[derive(Debug, Clone)]
pub struct Catalog {
    lang: String,
    entries: HashMap<String, String>,
}

impl Catalog {
    pub fn from_system_locale() -> Self {
        Self::for_locale(&detect_system_locale(None))
    }

    pub fn for_locale(locale: &str) -> Self {
        let lang = normalize_lang(locale);
        let embedded = match lang.as_str() {
            "fr" => EMBED_FR,
            "de" => EMBED_DE,
            "es" => EMBED_ES,
            "ja" => EMBED_JA,
            _ => EMBED_EN,
        };
        let mut entries = parse_catkeys(embedded);

        let home = user_home_dir("/boot/home");
        let disk_paths = [
            PathBuf::from(format!(
                "/boot/system/data/locale/catalogs/application/x-vnd.RenkuOS-Deskbar/{lang}.catkeys"
            )),
            home.join(format!(
                "config/data/locale/catalogs/application/x-vnd.RenkuOS-Deskbar/{lang}.catkeys"
            )),
        ];
        // Overlay disk `.catkeys` onto embedded fallback so partial user
        // catalogs never drop built-in localized labels.
        for p in &disk_paths {
            match read_bounded_file_nofollow(p, MAX_CATKEYS_BYTES) {
                Ok(raw) => entries.extend(parse_catkeys(&raw)),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    eprintln!(
                        "[RenkuDeskbar] warning: skipping unreadable catalog {}: {err}",
                        p.display()
                    );
                }
            }
        }
        Self { lang, entries }
    }

    pub fn lang(&self) -> &str {
        &self.lang
    }

    pub fn tr<'a>(&'a self, key: &'a str) -> &'a str {
        self.entries.get(key).map(String::as_str).unwrap_or(key)
    }

    /// Formats a compact localized short date (`Sat 26 Dec`, `sam. 26 déc.`,
    /// `Sa 26 Dez`, `sáb 26 dic`, `12/26(土)`).
    pub fn format_short_date(&self, weekday_sun0: u8, day: u8, month_1_12: u8) -> String {
        let wd_keys = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        let mo_keys = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let month_clamped = month_1_12.clamp(1, 12);
        let day_clamped = day.clamp(1, 31);
        let wd = self.tr(wd_keys[(weekday_sun0 as usize) % 7]);
        let mo = self.tr(mo_keys[(month_clamped - 1) as usize]);
        if self.lang == "ja" {
            format!("{month_clamped}/{day_clamped}({wd})")
        } else {
            format!("{wd} {day_clamped} {mo}")
        }
    }
}

fn normalize_lang(raw: &str) -> String {
    match safe_locale_code(raw).as_str() {
        "fr" => "fr".to_string(),
        "de" => "de".to_string(),
        "es" => "es".to_string(),
        "ja" => "ja".to_string(),
        _ => "en".to_string(),
    }
}

fn parse_catkeys(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for (idx, line) in raw.lines().enumerate() {
        if idx == 0 || line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 4 {
            map.insert(parts[0].to_string(), parts[3].to_string());
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_five_locales_cover_every_english_key_without_internal_jargon() {
        let en = Catalog::for_locale("en");
        assert!(en.entries.len() >= 25);
        assert_eq!(en.tr("Deskbar Preferences"), "Deskbar Preferences");
        assert_eq!(en.tr("Clear Search"), "Clear Search");
        for loc in ["en", "fr", "de", "es", "ja"] {
            let cat = Catalog::for_locale(loc);
            for key in en.entries.keys() {
                assert!(
                    cat.entries.contains_key(key),
                    "locale {loc} missing key '{key}'"
                );
            }
            for (k, v) in &cat.entries {
                assert!(
                    !v.contains("RenkuDeskbar"),
                    "locale {loc} key '{k}' leaks internal component name: '{v}'"
                );
                assert!(
                    !v.contains("vertical rail"),
                    "locale {loc} key '{k}' contains internal jargon: '{v}'"
                );
            }
        }
    }

    #[test]
    fn detect_system_locale_and_haiku_hmf1_payload_resolve_cleanly() {
        assert_eq!(detect_system_locale(Some("fr_FR.UTF-8")), "fr");
        assert_eq!(detect_system_locale(Some("ja-JP")), "ja");
        assert_eq!(detect_system_locale(Some("../../etc/passwd")), "en");

        // Verify Haiku HMF1 Locale settings parsing via renku_kit
        let mut hmf1 = b"HMF1\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00language\0\x00\x00de_DE\0".to_vec();
        assert_eq!(
            renku_kit::parse_haiku_locale_settings(&hmf1).as_deref(),
            Some("de")
        );
        hmf1[0..4].copy_from_slice(b"NOPE");
        assert_eq!(renku_kit::parse_haiku_locale_settings(&hmf1), None);

        let sys_cat = Catalog::from_system_locale();
        assert!(["en", "fr", "de", "es", "ja"].contains(&sys_cat.lang()));
    }

    #[test]
    fn formats_localized_dates_cleanly() {
        assert_eq!(Catalog::for_locale("en").format_short_date(6, 26, 12), "Sat 26 Dec");
        assert_eq!(Catalog::for_locale("fr").format_short_date(6, 26, 12), "sam. 26 déc.");
        assert_eq!(Catalog::for_locale("ja").format_short_date(6, 26, 12), "12/26(土)");
        // L-3: out-of-range months must clamp to 1..=12 in Japanese format
        assert_eq!(Catalog::for_locale("ja").format_short_date(6, 26, 0), "1/26(土)");
        assert_eq!(Catalog::for_locale("ja").format_short_date(6, 26, 99), "12/26(土)");
        assert_eq!(Catalog::for_locale("en").format_short_date(6, 0, 12), "Sat 1 Dec");
        assert_eq!(Catalog::for_locale("en").format_short_date(6, 99, 12), "Sat 31 Dec");
        // SH-H4/M-8: locale path traversal must safely normalize to "en"
        assert_eq!(Catalog::for_locale("../../etc/passwd").lang(), "en");
    }
}
