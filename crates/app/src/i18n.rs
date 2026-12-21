//! Interface translations from the Mac catalog (`scripts/gen-i18n.py`).
//! `tr("New Tab")` returns the text in the chosen language, or the English.
use std::cell::RefCell;
use std::collections::HashMap;

const CATALOGS: &[(&str, &str)] = &[
    ("ar", include_str!("../i18n/ar.json")),
    ("bs", include_str!("../i18n/bs.json")),
    ("da", include_str!("../i18n/da.json")),
    ("de", include_str!("../i18n/de.json")),
    ("es", include_str!("../i18n/es.json")),
    ("fr", include_str!("../i18n/fr.json")),
    ("it", include_str!("../i18n/it.json")),
    ("ja", include_str!("../i18n/ja.json")),
    ("km", include_str!("../i18n/km.json")),
    ("ko", include_str!("../i18n/ko.json")),
    ("nb", include_str!("../i18n/nb.json")),
    ("pl", include_str!("../i18n/pl.json")),
    ("pt-BR", include_str!("../i18n/pt-BR.json")),
    ("ru", include_str!("../i18n/ru.json")),
    ("th", include_str!("../i18n/th.json")),
    ("tr", include_str!("../i18n/tr.json")),
    ("uk", include_str!("../i18n/uk.json")),
    ("zh-Hans", include_str!("../i18n/zh-Hans.json")),
    ("zh-Hant", include_str!("../i18n/zh-Hant.json")),
];

thread_local! {
    static TABLE: RefCell<(String, HashMap<String, String>)> = RefCell::new((String::new(), HashMap::new()));
}

/// `system` follows LANGUAGE/LC_ALL/LC_MESSAGES/LANG (de_DE.UTF-8 -> de,
/// zh_TW -> zh-Hant, pt_BR -> pt-BR).
pub fn resolve(setting: &str) -> String {
    if setting != "system" && !setting.is_empty() {
        return setting.to_string();
    }
    let env = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty() && s != "C" && s != "POSIX"));
    let raw = env.unwrap_or_default();
    let first = raw.split(':').next().unwrap_or("").split('.').next().unwrap_or("");
    match first {
        s if s.starts_with("zh_TW") || s.starts_with("zh_HK") => "zh-Hant".into(),
        s if s.starts_with("zh") => "zh-Hans".into(),
        s if s.starts_with("pt_BR") => "pt-BR".into(),
        s => s.split('_').next().unwrap_or("en").to_string(),
    }
}

/// Switches the language; returns true when it changed.
pub fn set_language(setting: &str) -> bool {
    let lang = resolve(setting);
    TABLE.with(|t| {
        let mut t = t.borrow_mut();
        if t.0 == lang {
            return false;
        }
        let map = CATALOGS.iter().find(|(l, _)| *l == lang).and_then(|(_, j)| serde_json::from_str(j).ok()).unwrap_or_default();
        *t = (lang, map);
        true
    })
}

pub fn tr(s: &str) -> String {
    TABLE.with(|t| t.borrow().1.get(s).cloned()).unwrap_or_else(|| s.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn translates_from_the_catalog() {
        assert!(super::set_language("de"));
        assert_ne!(super::tr("New Tab"), "New Tab");
        assert_eq!(super::tr("zzz not a string"), "zzz not a string");
        assert_eq!(super::resolve("ja"), "ja");
    }
}
