//! Texts of the app. Each language is a plain file with `key = text` lines, `{name}` is replaced.
use std::{
    collections::HashMap,
    sync::{LazyLock, RwLock},
};
use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};

/// Tag, own name and texts
pub const LANGUAGES: [(&str, &str, &str); 10] = [
    ("en", "English", include_str!("../locales/en.txt")),
    ("de", "Deutsch", include_str!("../locales/de.txt")),
    ("es", "Español", include_str!("../locales/es.txt")),
    ("fr", "Français", include_str!("../locales/fr.txt")),
    ("hi", "हिन्दी", include_str!("../locales/hi.txt")),
    ("it", "Italiano", include_str!("../locales/it.txt")),
    ("ja", "日本語", include_str!("../locales/ja.txt")),
    ("ko", "한국어", include_str!("../locales/ko.txt")),
    ("pt-BR", "Português (Brasil)", include_str!("../locales/pt-BR.txt")),
    ("zh-CN", "简体中文", include_str!("../locales/zh-CN.txt")),
];

type Texts = HashMap<&'static str, &'static str>;

fn parse(text: &'static str) -> Texts {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim()))
        .collect()
}

static ENGLISH: LazyLock<Texts> = LazyLock::new(|| parse(LANGUAGES[0].2));
static CURRENT: LazyLock<RwLock<(&str, Texts)>> = LazyLock::new(|| RwLock::new(("en", Texts::new())));

/// Display languages of Windows, best first
pub fn system_languages() -> Vec<String> {
    let (mut count, mut size) = (0u32, 512u32);
    let mut buffer = [0u16; 512];
    // SAFETY: `size` states the length of the buffer.
    let ok =
        unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &raw mut count, buffer.as_mut_ptr(), &raw mut size) };
    if ok == 0 {
        return Vec::new();
    }
    buffer
        .split(|c| *c == 0)
        .filter(|t| !t.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

fn matching(tag: &str) -> Option<usize> {
    let base = |t: &str| t.split('-').next().unwrap_or_default().to_ascii_lowercase();
    LANGUAGES
        .iter()
        .position(|l| l.0.eq_ignore_ascii_case(tag))
        .or_else(|| LANGUAGES.iter().position(|l| base(l.0) == base(tag)))
}

/// `None` follows Windows. Unknown languages fall back to English.
pub fn select(tag: Option<&str>) {
    let n = match tag {
        Some(t) => matching(t),
        None => system_languages().iter().find_map(|t| matching(t)),
    }
    .unwrap_or(0);
    if let (Some(l), Ok(mut c)) = (LANGUAGES.get(n), CURRENT.write()) {
        *c = (l.0, parse(l.2));
    }
}

pub fn t(key: &'static str) -> &'static str {
    CURRENT
        .read()
        .ok()
        .and_then(|c| c.1.get(key).copied())
        .or_else(|| ENGLISH.get(key).copied())
        .unwrap_or(key)
}

pub fn tf(key: &'static str, values: &[(&str, &str)]) -> String {
    values
        .iter()
        .fold(t(key).to_owned(), |s, (name, v)| s.replace(&format!("{{{name}}}"), v))
}

/// Explains an error of the printer to the user.
pub fn printer_error(e: &printer::Error) -> String {
    use printer::Error as E;
    let key = match e {
        E::Unreachable => "error-unreachable",
        E::UnknownCertificate { .. } => "error-certificate",
        E::Timeout => "error-timeout",
        E::Cancelled => "error-cancelled",
        E::ConnectionLost | E::ImageIncomplete | E::ImageMismatch => "error-incomplete",
        E::ReplyLost => "error-reply-lost",
        E::TooLarge | E::Malformed(_) | E::Rejected(_) => "error-reply",
        E::Busy => "error-busy",
        E::PrinterReports(r) => return reasons(r),
        E::WrongModel(m) => return tf("error-model", &[("model", m)]),
        E::PortInUse => "error-port",
        E::System(_) => "error-system",
    };
    t(key).into()
}

/// Text for the reasons reported over IPP, recognised by code only
pub fn reasons(r: &[String]) -> String {
    r.first().map_or(t("error-panel"), |r| reason(r)).into()
}

pub fn reason(r: &str) -> &'static str {
    let has = |p: &str| r.starts_with(p);
    t(if has("media-empty") || has("media-needed") {
        "reason-paper"
    } else if has("media-jam") {
        "reason-jam"
    } else if has("marker-supply-low") || has("marker-supply-empty") {
        "reason-ink"
    } else if has("marker-waste") {
        "reason-waste"
    } else if has("cover-open") || has("door-open") || has("interlock-open") {
        "reason-cover"
    } else {
        "error-panel"
    })
}

pub fn document_error(e: &document::Error) -> &'static str {
    use document::Error as E;
    t(match e {
        E::TooLarge => "too-large",
        E::Image => "error-image",
        E::DiskFull => "error-disk-full",
        E::NoAccess => "error-access",
        E::NotFound => "error-not-found",
        E::InUse => "error-in-use",
        E::Newer => "error-newer",
        E::PdfDamaged => "error-pdf",
        E::PasswordNeeded => "error-password",
        E::PasswordWithArchive => "error-archive",
        E::Restricted => "error-restricted",
        E::NoRecognition => "error-recognition",
        E::System(_) => "error-system",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_is_complete() {
        let places = |s: &str| {
            let mut p: Vec<String> = s
                .split('{')
                .skip(1)
                .filter_map(|p| Some(p.split_once('}')?.0.to_owned()))
                .collect();
            p.sort();
            p
        };
        for (tag, _, text) in LANGUAGES {
            let texts = parse(text);
            assert_eq!(
                text.lines().filter(|l| !l.starts_with('#') && l.contains('=')).count(),
                texts.len(),
                "{tag}: key twice"
            );
            for (key, english) in ENGLISH.iter() {
                let s = texts.get(key).unwrap_or_else(|| panic!("{tag}: {key} missing"));
                assert!(!s.is_empty(), "{tag}: {key} empty");
                assert_eq!(places(s), places(english), "{tag}: {key}");
            }
            assert_eq!(texts.len(), ENGLISH.len(), "{tag}: unknown keys");
        }
    }

    /// Every key used in the code exists.
    #[test]
    fn every_used_key_exists() {
        fn walk(folder: &std::path::Path, all: &mut String) {
            for e in std::fs::read_dir(folder).unwrap().flatten() {
                if e.path().is_dir() {
                    walk(&e.path(), all);
                } else {
                    all.push_str(&std::fs::read_to_string(e.path()).unwrap());
                }
            }
        }
        let mut code = String::new();
        walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut code);
        for start in ["t(\"", "tf(\""] {
            for part in code.split(start).skip(1) {
                let key = part.split('"').next().unwrap();
                if key.contains('-')
                    && key
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                {
                    assert!(ENGLISH.contains_key(key), "{key}");
                }
            }
        }
        for key in ENGLISH.keys() {
            assert!(code.contains(&format!("\"{key}\"")), "unused: {key}");
        }
    }

    #[test]
    fn languages_are_matched() {
        assert_eq!(LANGUAGES[matching("de-CH").unwrap()].0, "de");
        assert_eq!(LANGUAGES[matching("pt-PT").unwrap()].0, "pt-BR");
        assert_eq!(matching("fi-FI"), None);
    }
}
