//! Texts of the installer in the display language of Windows.
use std::collections::HashMap;
use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};

const LANGUAGES: [(&str, &str); 10] = [
    ("en", include_str!("../locales/en.txt")),
    ("de", include_str!("../locales/de.txt")),
    ("es", include_str!("../locales/es.txt")),
    ("fr", include_str!("../locales/fr.txt")),
    ("hi", include_str!("../locales/hi.txt")),
    ("it", include_str!("../locales/it.txt")),
    ("ja", include_str!("../locales/ja.txt")),
    ("ko", include_str!("../locales/ko.txt")),
    ("pt", include_str!("../locales/pt-BR.txt")),
    ("zh", include_str!("../locales/zh-CN.txt")),
];

pub struct Texts(HashMap<&'static str, &'static str>);

impl Texts {
    pub fn load() -> Self {
        let (mut count, mut size, mut buffer) = (0, 512, [0u16; 512]);
        // SAFETY: `size` states the length of the buffer.
        unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &raw mut count, buffer.as_mut_ptr(), &raw mut size) };
        let text = String::from_utf16_lossy(&buffer);
        let found = text.split('\0').find_map(|tag| {
            let base = tag.split('-').next()?.to_ascii_lowercase();
            LANGUAGES.iter().find(|l| l.0 == base)
        });
        Self::parse(found.map_or(LANGUAGES[0].1, |l| l.1))
    }
    fn parse(text: &'static str) -> Self {
        Self(
            text.lines()
                .filter_map(|l| l.split_once('='))
                .map(|(k, v)| (k.trim(), v.trim()))
                .collect(),
        )
    }
    pub fn get(&self, key: &str) -> String {
        self.0
            .get(key)
            .copied()
            .unwrap_or_default()
            .replace("{version}", env!("CARGO_PKG_VERSION"))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use super::*;
    #[test]
    fn every_language_is_complete() {
        let english = Texts::parse(LANGUAGES[0].1);
        for (tag, text) in LANGUAGES {
            let t = Texts::parse(text);
            assert_eq!(t.0.len(), english.0.len(), "{tag}");
            for (key, e) in &english.0 {
                let s = t.0.get(key).unwrap_or(&"");
                assert!(!s.is_empty(), "{tag}: {key}");
                assert_eq!(s.contains("{version}"), e.contains("{version}"), "{tag}: {key}");
            }
        }
    }
}
