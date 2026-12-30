//! Short-lived process for a scan started at the printer. Keeps the tray process small.
use crate::{
    config::{self, Settings},
    correct::Wish,
    device, format, i18n,
};
use document::{
    export::{self, Quality},
    files,
    pdf::{self, Meta},
};
use printer::{CancelToken, escl::Area};

/// Prints a status and session ID, or an error message.
pub fn run(target: &str) -> i32 {
    match scan(target) {
        Ok(line) => {
            println!("{line}");
            0
        }
        Err(text) => {
            println!("error {text}");
            1
        }
    }
}

fn scan(target: &str) -> Result<String, String> {
    let s = Settings::load();
    let problem = |e: document::Error| {
        config::log(&format!("push scan: {e}"));
        i18n::document_error(&e).to_owned()
    };
    let store = config::sessions().map_err(problem)?;
    let scan = device::scan(
        300,
        true,
        if format::letter_paper() { Area::LETTER } else { Area::A4 },
        true,
        &CancelToken::new(),
        |_| {},
    )
    .map_err(|e| {
        config::log(&format!("push scan: {e}"));
        i18n::printer_error(&e)
    })?;
    // Always a new session, never the one that happens to be open. The page is safe from here on.
    let (mut session, mut page) = store.keep(&scan.jpeg, 300).map_err(problem)?;
    let wish = Wish {
        profile: config::Profile::Document,
        ..Wish::of(&s)
    };
    if let Some((findings, mut steps)) = wish.examine(&scan.jpeg, 300) {
        // The colours stay as they are. Whitening is a decision for the editor.
        steps.clean = false;
        page.steps = steps.clone();
        if let Err(e) = session.correct(&page.id, findings, steps) {
            config::log(&format!("push correction: {e}"));
        }
    }
    let id = session.id();
    if target == "preview" {
        return Ok(format!("ok {id}"));
    }
    let file = || -> document::Result<bool> {
        files::tidy(&s.target());
        let name = format::file_stamp(page.scanned, page.offset);
        if target == "jpeg" {
            files::save_unique(
                &s.target(),
                &name,
                "jpg",
                &export::picture(&scan.jpeg, &page.steps, 300, false)?,
            )?;
            return Ok(false);
        }
        let language = s.searchable.then(|| text_language(&s)).flatten();
        if s.searchable && language.is_none() {
            return Err(document::Error::NoRecognition);
        }
        let page = export::pdf_page(&scan.jpeg, &page.steps, 300, Quality::Medium, language.as_deref())?;
        let no_text = language.is_some() && page.words.is_empty();
        let meta = Meta {
            title: &name,
            time: document::session::now(),
            offset: format::offset(document::session::now()),
            archive: false,
            password: None,
        };
        files::save_unique(&s.target(), &name, "pdf", &pdf::create(vec![page], &meta)?)?;
        Ok(no_text)
    };
    match file() {
        Ok(true) => Ok(format!("empty {id}")),
        Err(document::Error::NoRecognition) => Ok(format!("language {id}")),
        Ok(false) => {
            session.data.exported = true;
            // The file is there, only its mark in the list is missing
            if let Err(e) = session.save() {
                config::log(&format!("push scan: {e}"));
            }
            Ok(format!("ok {id}"))
        }
        // The target folder may be full or offline: the page stays in the list of sessions
        Err(e) => {
            config::log(&format!("push export: {e}"));
            Ok(format!("kept {id}"))
        }
    }
}

/// Chosen language if installed, otherwise the best match for Windows
pub fn text_language(s: &Settings) -> Option<String> {
    let installed = document::recognition::languages();
    let base = |t: &str| t.split('-').next().unwrap_or_default().to_ascii_lowercase();
    let wished: Vec<String> = s
        .text_language
        .iter()
        .cloned()
        .chain(i18n::system_languages())
        .collect();
    wished
        .iter()
        .find_map(|w| installed.iter().find(|i| i.eq_ignore_ascii_case(w)))
        .or_else(|| {
            wished
                .iter()
                .find_map(|w| installed.iter().find(|i| base(i) == base(w)))
        })
        .or(installed.first())
        .cloned()
}
