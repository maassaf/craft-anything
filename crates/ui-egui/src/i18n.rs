//! UI localisation: English strings in code are the lookup keys; a per-language
//! TSV catalog (`key<TAB>translation` per line, `#` comments) maps them to display text at render
//! time. A string with no translation is shown in English. Tool ids, the CLI and MCP never see
//! translated text.
//!
//! Each language's catalog is a folder, `i18n/<code>/`, whose `.tsv` files `build.rs` joins in
//! name order. Strings a change adds go in a file of its own in each folder (named for its
//! branch or roadmap item), so two changes that add strings don't conflict (#1465).
//!
//! Adding a language: put its strings in `i18n/xx/core.tsv` and add one row to [`LANGUAGES`].

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

/// One supported UI language.
pub struct LangInfo {
    /// BCP 47 code, lowercase. Also the `settings.language` value.
    pub code: &'static str,
    /// The language's name in itself.
    pub name: &'static str,
    /// Catalog contents (empty for the built-in English).
    pub source: &'static str,
}

/// A language's catalog, as `build.rs` joins it from `i18n/<code>/`.
macro_rules! catalog {
    ($code:literal) => {
        include_str!(concat!(env!("OUT_DIR"), "/i18n/", $code, ".tsv"))
    };
}

pub static LANGUAGES: &[LangInfo] = &[
    LangInfo { code: "en", name: "English", source: "" },
    LangInfo { code: "de", name: "Deutsch", source: catalog!("de") },
    LangInfo { code: "ka", name: "ქართული", source: catalog!("ka") },
    LangInfo { code: "fr", name: "Français", source: catalog!("fr") },
    LangInfo { code: "it", name: "Italiano", source: catalog!("it") },
    LangInfo { code: "ja", name: "日本語", source: catalog!("ja") },
    LangInfo { code: "zh-hans", name: "简体中文", source: catalog!("zh-hans") },
    LangInfo { code: "zh-hant", name: "繁體中文", source: catalog!("zh-hant") },
    LangInfo { code: "ru", name: "Русский", source: catalog!("ru") },
    LangInfo { code: "ko", name: "한국어", source: catalog!("ko") },
    LangInfo { code: "cs", name: "Čeština", source: catalog!("cs") },
    LangInfo { code: "es", name: "Español", source: catalog!("es") },
    LangInfo { code: "vi", name: "Tiếng Việt", source: catalog!("vi") },
    LangInfo { code: "pt-br", name: "Português (Brasil)", source: catalog!("pt-br") },
    LangInfo { code: "tr", name: "Türkçe", source: catalog!("tr") },
    LangInfo { code: "th", name: "ไทย", source: catalog!("th") },
    LangInfo { code: "et", name: "Eesti", source: catalog!("et") },
    LangInfo { code: "he", name: "עברית", source: catalog!("he") },
];

/// Match a locale against `langs`. An explicit script wins over the region, and legacy `iw`
/// normalizes to `he`.
pub fn language_from_tag_in(tag: &str, langs: &[LangInfo]) -> Option<&'static str> {
    let tag = tag.trim().split(['.', '@']).next().unwrap_or_default().replace('_', "-").to_ascii_lowercase();
    if let Some(lang) = langs.iter().find(|l| l.code == tag) {
        return Some(lang.code);
    }
    let mut parts = tag.split('-');
    let primary = match parts.next()? {
        "iw" => "he",
        other => other,
    };
    match primary {
        "zh" => {
            let parts: Vec<_> = parts.take_while(|p| p.len() != 1).collect();
            if parts.contains(&"hant") {
                Some("zh-hant")
            } else if parts.contains(&"hans") {
                Some("zh-hans")
            } else if parts.iter().any(|p| matches!(*p, "tw" | "hk" | "mo")) {
                Some("zh-hant")
            } else {
                Some("zh-hans")
            }
        }
        "pt" => Some("pt-br"),
        _ => langs.iter().find(|l| l.code == primary).map(|l| l.code),
    }
}

/// Match a locale to a registered UI language. An explicit script wins over the region.
pub fn language_from_tag(tag: &str) -> Option<&'static str> {
    language_from_tag_in(tag, LANGUAGES)
}

fn preferred_language(tags: impl IntoIterator<Item = impl AsRef<str>>) -> &'static str {
    tags.into_iter().find_map(|tag| language_from_tag(tag.as_ref())).unwrap_or("en")
}

fn system_language() -> &'static str {
    #[cfg(not(target_arch = "wasm32"))]
    {
        static SYSTEM: OnceLock<&'static str> = OnceLock::new();
        SYSTEM.get_or_init(|| preferred_language(sys_locale::get_locales()))
    }
    #[cfg(target_arch = "wasm32")]
    {
        preferred_language(std::iter::empty::<&str>())
    }
}

struct Catalog {
    code: String,
    rtl: bool,
    map: HashMap<String, String>,
}

fn current() -> &'static RwLock<Catalog> {
    static CUR: OnceLock<RwLock<Catalog>> = OnceLock::new();
    CUR.get_or_init(|| RwLock::new(Catalog { code: "en".into(), rtl: false, map: HashMap::new() }))
}

fn parse(source: &str) -> HashMap<String, String> {
    source
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| l.split_once('\t'))
        .filter(|(k, v)| !k.is_empty() && !v.trim().is_empty())
        .map(|(k, v)| (k.replace("\\n", "\n"), v.trim_end().replace("\\n", "\n")))
        .collect()
}

/// Switch language. Empty means the system's preferred language; unsupported codes mean English.
pub fn set_language(code: &str) {
    let code = if code.trim().is_empty() { system_language() } else { language_from_tag(code).unwrap_or("en") };
    let lang = LANGUAGES.iter().find(|l| l.code == code);
    let resolved = lang.map(|l| l.code).unwrap_or("en");
    let map = lang.map(|l| parse(l.source)).unwrap_or_default();
    let rtl = is_rtl_code(resolved);
    if let Ok(mut g) = current().write() {
        *g = Catalog { code: resolved.to_string(), rtl, map };
    }
}

/// Activate a language code and TSV catalog directly without registering it in [`LANGUAGES`].
/// Used by RTL UI tests before a locale catalog is shipped.
pub(crate) fn set_custom_catalog(code: &str, source: &str) {
    let tag = code.trim().split(['.', '@']).next().unwrap_or_default().replace('_', "-").to_ascii_lowercase();
    let normalized = if tag == "iw" {
        "he".to_string()
    } else if let Some(rest) = tag.strip_prefix("iw-") {
        format!("he-{rest}")
    } else {
        tag
    };
    let rtl = is_rtl_code(&normalized);
    if let Ok(mut g) = current().write() {
        *g = Catalog { code: normalized, rtl, map: parse(source) };
    }
}

pub fn language() -> String {
    current().read().map(|g| g.code.clone()).unwrap_or_else(|_| "en".into())
}

/// Whether `code` names a right-to-left script or language (accepting legacy `iw` tags as Hebrew
/// and honoring explicit ISO 15924 script subtags before language defaults).
pub fn is_rtl_code(code: &str) -> bool {
    let tag = code.trim().split(['.', '@']).next().unwrap_or_default().replace('_', "-").to_ascii_lowercase();
    let mut parts = tag.split('-');
    let base = parts.next().unwrap_or("");
    if base == "x" {
        return false;
    }
    let next = parts.find(|p| !(p.len() == 3 && p.bytes().all(|b| b.is_ascii_alphabetic())));
    if let Some(script) = next.filter(|p| p.len() == 4 && p.bytes().all(|b| b.is_ascii_alphabetic())) {
        return matches!(script, "arab" | "hebr" | "nkoo" | "rohg" | "syrc" | "thaa" | "yezi");
    }
    matches!(base, "ar" | "ckb" | "dv" | "fa" | "he" | "iw" | "ps" | "sd" | "ug" | "ur" | "yi")
}

/// Whether the active UI language uses right-to-left script direction.
pub fn is_rtl() -> bool {
    current().read().map(|g| g.rtl).unwrap_or(false)
}

/// Translate a UI string.
pub fn tr(s: &str) -> String {
    match current().read() {
        Ok(g) => g.map.get(s).cloned().unwrap_or_else(|| s.to_string()),
        Err(_) => s.to_string(),
    }
}

/// Translate, then fill `{name}` placeholders in one pass (`platform::text::fill`), so an inserted
/// value stays literal even when it looks like a placeholder.
pub fn trf(s: &str, args: &[(&str, &str)]) -> String {
    let template = tr(s);
    if template.contains('{') { craft_anything_platform::text::fill(&template, args) } else { template }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_parse_and_fallback() {
        let m = parse("# comment\nHello\tHola\nEmpty\t \nbad line\n");
        assert_eq!(m.get("Hello").map(String::as_str), Some("Hola"));
        assert!(!m.contains_key("Empty"));
        assert_eq!(trf("Open {name}", &[("name", "a.exe")]), "Open a.exe");
        assert_eq!(trf("{a} {b}", &[("a", "{b}"), ("b", "x")]), "{b} x");
        assert_eq!(tr("Untranslated"), "Untranslated");
        assert_eq!(trf("Untranslated", &[("a", "1")]), "Untranslated");
    }

    /// Script and region matching: an explicit script wins over a region, a registered language
    /// resolves from any of its regions, and a locale with no catalogue falls back to English.
    #[test]
    fn chinese_scripts_regions_and_fallback() {
        for tag in ["zh", "zh-CN", "zh_SG.UTF-8", "ZH-Hans", "zh-Hans-TW"] {
            assert_eq!(language_from_tag(tag), Some("zh-hans"), "{tag}");
        }
        for tag in ["zh-TW", "zh-HK", "zh-MO", "zh-Hant", "zh-Hant-CN"] {
            assert_eq!(language_from_tag(tag), Some("zh-hant"), "{tag}");
        }
        assert_eq!(language_from_tag("en-US"), Some("en"));
        assert_eq!(language_from_tag("ja-JP"), Some("ja"));
        assert_eq!(language_from_tag("fr-CA"), Some("fr"));
        assert_eq!(language_from_tag("de-DE"), Some("de"));
        assert_eq!(language_from_tag("de_AT.UTF-8"), Some("de"));
        assert_eq!(language_from_tag("es-ES"), Some("es"));
        assert_eq!(language_from_tag("es-MX"), Some("es"));
        assert_eq!(language_from_tag("sv-SE"), None);
        assert_eq!(preferred_language(["sv-SE", "zh-HK", "en-US"]), "zh-hant");
        assert_eq!(language_from_tag("vi-VN"), Some("vi"));
        assert_eq!(language_from_tag("vi_VN.UTF-8"), Some("vi"));
        assert_eq!(language_from_tag("pt_BR.UTF-8"), Some("pt-br"));
        assert_eq!(language_from_tag("pt-PT"), Some("pt-br"));
        assert_eq!(language_from_tag("tr-TR"), Some("tr"));
        assert_eq!(language_from_tag("th-TH"), Some("th"));
        assert_eq!(language_from_tag("th_TH.UTF-8"), Some("th"));
        assert_eq!(language_from_tag("he"), Some("he"));
        assert_eq!(language_from_tag("he-IL"), Some("he"));
        assert_eq!(language_from_tag("iw"), Some("he"));
        assert_eq!(language_from_tag("iw-IL"), Some("he"));
        assert_eq!(language_from_tag("iw_IL.UTF-8"), Some("he"));
        assert_eq!(preferred_language(["de-DE", "zh-HK"]), "de");
        assert_eq!(preferred_language(["sv-SE", "vi-VN", "en-US"]), "vi");
        assert_eq!(preferred_language(["en-US", "zh-CN"]), "en");
        assert_eq!(preferred_language(["sv-SE"]), "en");
        assert_eq!(preferred_language(std::iter::empty::<&str>()), "en");
    }

    /// Every registered catalogue parses, and all of them carry the same key set: a language that
    /// missed keys would fall back to English mid-interface.
    #[test]
    fn catalogs_are_valid_and_have_matching_keys() {
        fn placeholders(s: &str) -> Vec<&str> {
            let mut out: Vec<_> = s.split('{').skip(1).filter_map(|s| s.split_once('}').map(|(p, _)| p)).collect();
            out.sort_unstable();
            out
        }
        let mut catalogs = Vec::new();
        for lang in LANGUAGES
            .iter()
            .filter(|l| matches!(l.code, "zh-hans" | "zh-hant" | "ru" | "ko" | "cs" | "de" | "ka" | "es" | "it" | "vi" | "pt-br" | "tr" | "th" | "et" | "he"))
        {
            let mut keys = std::collections::BTreeSet::new();
            for (i, line) in lang.source.lines().enumerate() {
                if line.trim().is_empty() || line.starts_with('#') {
                    continue;
                }
                let (key, value) = line.split_once('\t').unwrap_or_else(|| panic!("{}:{}: missing tab", lang.code, i + 1));
                assert!(!key.is_empty() && !value.trim().is_empty(), "{}:{}: empty column", lang.code, i + 1);
                assert!(!value.contains('\t'), "{}:{}: extra column", lang.code, i + 1);
                assert!(keys.insert(key.to_string()), "{}:{}: duplicate {key}", lang.code, i + 1);
                assert_eq!(placeholders(key), placeholders(value), "{}: {key}", lang.code);
                assert_eq!(key.ends_with('…'), value.ends_with('…'), "{}: {key}", lang.code);
            }
            let parsed = parse(lang.source);
            assert_eq!(parsed.len(), keys.len());
            assert!(keys.len() > 500, "{}: incomplete catalog", lang.code);
            catalogs.push(keys);
        }
        assert!(catalogs.len() >= 2);
        for c in catalogs.iter().skip(1) {
            assert_eq!(catalogs.first(), Some(c));
        }
    }

    /// Every translation keeps its key's `{placeholders}`, or `trf` would leave them unfilled.
    #[test]
    fn catalogs_keep_placeholders() {
        let holes = |s: &str| {
            let mut v: Vec<String> = s.split('{').skip(1).filter_map(|p| p.split_once('}')).map(|(h, _)| h.to_string()).collect();
            v.sort();
            v
        };
        for l in LANGUAGES {
            let m = parse(l.source);
            assert!(l.source.is_empty() || m.len() > 100, "{} catalog barely parsed", l.code);
            for (k, v) in &m {
                assert_eq!(holes(k), holes(v), "{}: {k:?}", l.code);
            }
        }
    }

    #[test]
    fn rtl_detection_and_legacy_iw_normalization() {
        let with_he = [LangInfo { code: "en", name: "English", source: "" }, LangInfo { code: "he", name: "עברית", source: "Settings\tהגדרות\n" }];
        assert_eq!(language_from_tag_in("he", &with_he), Some("he"));
        assert_eq!(language_from_tag_in("he-IL", &with_he), Some("he"));
        assert_eq!(language_from_tag_in("iw", &with_he), Some("he"));
        assert_eq!(language_from_tag_in("iw-IL", &with_he), Some("he"));
        assert_eq!(language_from_tag_in("iw_IL.UTF-8", &with_he), Some("he"));
        assert!(is_rtl_code("he"));
        assert!(is_rtl_code("iw"));
        assert!(is_rtl_code("iw-IL"));
        assert!(is_rtl_code("he-Hebr-IL"));
        assert!(is_rtl_code("he-u-nu-latn"));
        assert!(is_rtl_code("ckb"));
        assert!(is_rtl_code("ku-Arab-IQ"));
        assert!(!is_rtl_code("ku"));
        assert!(!is_rtl_code("ku-Latn-TR"));
        assert!(!is_rtl_code("sd-Deva-IN"));
        assert!(!is_rtl_code("en-x-hebr"));
        assert!(!is_rtl_code("en-u-nu-arab"));
        assert!(!is_rtl_code("x-Arab"));
        assert!(!is_rtl_code("x-Hebr"));
        assert!(!is_rtl_code("en"));
    }
}
