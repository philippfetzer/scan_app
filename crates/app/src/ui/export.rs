//! Saving as PDF or images.
use super::{editor::Editor, *};
use crate::{format, push};
use document::{
    export::{self as out, Quality},
    files, pdf,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pdf,
    Images,
}

pub struct Inspection {
    traits: Traits,
    data: std::sync::Arc<Vec<u8>>,
}

pub struct Job {
    pub id: u64,
    pub session: String,
    pub snapshot: document::session::Data,
    pub keep: bool,
}

pub struct Output {
    pub path: PathBuf,
    pub no_text: bool,
}

fn read_pdf(path: &std::path::Path) -> document::Result<Vec<u8>> {
    files::read_limited(path, 128 << 20)
}

// Even a file locked against writes can be replaced by a rename. Never overwrite the source.
fn save_merged(path: &std::path::Path, expected: &[u8], merged: &[u8]) -> document::Result<PathBuf> {
    if read_pdf(path)? != expected {
        return Err(document::Error::InUse);
    }
    let folder = path.parent().ok_or(document::Error::NoAccess)?;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    files::save_unique(folder, &stem, "pdf", merged)
}

#[derive(Default)]
pub struct Form {
    pub dialog: u64,
    pub inspection: u64,
    pub job: u64,
    pub name: String,
    pub quality: usize,
    pub archive: bool,
    pub protect: bool,
    pub password: String,
    pub repeat: String,
    pub keep: bool,
    pub append: Option<PathBuf>,
    pub old_password: String,
    pub at_start: bool,
    pub inspected: Option<Result<Inspection, document::Error>>,
    pub suggestions: Vec<String>,
    pub running: Option<usize>,
}

/// Letters of a password. Shorter ones can be found out by trying, but are allowed.
const LONG_ENOUGH: usize = 8;

const QUALITIES: [Quality; 3] = [Quality::Small, Quality::Medium, Quality::Best];

impl Main {
    pub(super) fn open_export(&mut self, c: &Ctx) {
        if self.active_export.is_some() {
            return self.fail(t("update-busy"));
        }
        let Some(e) = &mut self.editor else { return };
        if e.session.data.needs_review || self.scanning.is_some() || self.unsaved.is_some() {
            return;
        }
        e.stop_timer();
        if let Err(err) = e.flush() {
            return self.fail(i18n::document_error(&err));
        }
        let dialog = ticket();
        let data = &e.session.data;
        let name = if data.name.trim().is_empty() {
            format::file_stamp(data.created, data.created_offset)
        } else {
            data.name.clone()
        };
        self.export = Some(Form {
            dialog,
            name,
            quality: 1,
            keep: true,
            ..Form::default()
        });
        let (set, language) = (e.pages(), push::text_language(&self.settings));
        c.spawn_background(move |_| {
            careful(Msg::Export(Box::new(|_| {})), || {
                let found = (|| {
                    // Without a language there is no reason to draw the page
                    let (first, language) = (set.pages.first()?, language?);
                    let words = out::suggestion_words(&set.original(first).ok()?, &first.steps, &language).ok()?;
                    Some(out::name_suggestions(&words))
                })()
                .unwrap_or_default();
                Msg::Export(Box::new(move |f| {
                    if f.dialog == dialog {
                        f.suggestions = found
                    }
                }))
            })
        });
    }

    pub(super) fn append_to(&mut self, path: PathBuf, c: &Ctx) {
        let Some(f) = &mut self.export else { return };
        if f.running.is_some() || f.protect {
            return;
        }
        f.append = Some(path);
        f.old_password.clear();
        self.inspect(c);
    }

    fn inspect(&mut self, c: &Ctx) {
        let Some(f) = &mut self.export else { return };
        let (Some(path), password) = (f.append.clone(), f.old_password.clone()) else {
            return;
        };
        f.inspected = None;
        let id = ticket();
        f.inspection = id;
        c.spawn_background(move |_| {
            careful(Msg::Inspected(id, document_broken()), || {
                Msg::Inspected(
                    id,
                    (|| {
                        let data = read_pdf(&path)?;
                        let traits = pdf::inspect(&data, Some(password.as_str()).filter(|p| !p.is_empty()))?;
                        Ok(Inspection {
                            traits,
                            data: std::sync::Arc::new(data),
                        })
                    })(),
                )
            })
        });
    }

    pub(super) fn run_export(&mut self, kind: Kind, c: &Ctx) {
        // A password that was typed after picking the file still has to be checked
        if matches!(&self.export, Some(f) if f.append.is_some() && f.inspected.is_none()) {
            return;
        }
        if matches!(&self.export, Some(f) if f.append.is_some() && matches!(f.inspected, Some(Err(_)))) {
            return self.inspect(c);
        }
        let (Some(e), Some(f)) = (&mut self.editor, &mut self.export) else {
            return;
        };
        if self.active_export.is_some()
            || f.running.is_some()
            || e.session.data.pages.is_empty()
            || e.session.data.needs_review
            || self.scanning.is_some()
            || self.unsaved.is_some()
            || self.update == Search::Installing
            || (kind == Kind::Images && (f.protect || f.append.is_some() || f.archive))
        {
            return;
        }
        if kind == Kind::Pdf && f.append.is_none() && f.protect {
            let wrong = if f.password.is_empty() {
                Some(t("password-empty"))
            } else if f.password != f.repeat {
                Some(t("password-different"))
            } else {
                None
            };
            if let Some(w) = wrong {
                return self.fail(w);
            }
        }

        let set = e.pages();
        let folder = self.settings.target();
        let quality = QUALITIES.get(f.quality).copied().unwrap_or_default();
        let language = self
            .settings
            .searchable
            .then(|| push::text_language(&self.settings))
            .flatten();
        if kind == Kind::Pdf && self.settings.searchable && language.is_none() {
            return self.fail(t("error-recognition"));
        }
        let id = ticket();
        let job = Job {
            id,
            session: e.session.id(),
            snapshot: e.session.data.clone(),
            keep: f.keep,
        };
        f.job = id;
        f.running = Some(0);
        let cancel = CancelToken::new();
        self.active_export = Some((id, cancel.clone()));
        let (name, archive, at_start, append, old) = (
            f.name.clone(),
            f.archive && !f.protect,
            f.at_start,
            f.append.clone(),
            f.old_password.clone(),
        );
        let password = f.protect.then(|| f.password.clone());
        let checked = f
            .inspected
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map(|i| i.data.clone());
        let progress = c.completion();
        c.spawn_background(move |_| {
            // Only cancelled when the window closes, so nobody reads this error
            let check = || {
                if cancel.is_cancelled() {
                    return Err(document::Error::InUse);
                }
                Ok(())
            };
            let step = |n| {
                check()?;
                let _ = progress.clone().complete(Msg::Progress(id, n));
                Ok::<_, document::Error>(())
            };
            let mut no_text = false;
            let mut work = || {
                files::tidy(append.as_deref().and_then(std::path::Path::parent).unwrap_or(&folder));
                if kind == Kind::Images {
                    let mut last = folder.clone();
                    for (n, p) in set.pages.iter().enumerate() {
                        step(n + 1)?;
                        let picture = out::picture(&set.original(p)?, &p.steps, p.dpi, false)?;
                        let stem = if set.pages.len() == 1 {
                            name.clone()
                        } else {
                            format!("{name}-{:02}", n + 1)
                        };
                        check()?;
                        last = files::save_unique(&folder, &stem, "jpg", &picture)?;
                    }
                    return Ok(last);
                }
                let mut pages = Vec::new();
                for (n, p) in set.pages.iter().enumerate() {
                    step(n + 1)?;
                    pages.push(out::pdf_page(
                        &set.original(p)?,
                        &p.steps,
                        p.dpi,
                        quality,
                        language.as_deref(),
                    )?);
                }
                check()?;
                no_text = language.is_some() && pages.iter().all(|p| p.words.is_empty());
                if let Some(path) = &append {
                    let data = checked.as_ref().ok_or(document::Error::InUse)?;
                    let new = pdf::append(data, Some(old.as_str()).filter(|p| !p.is_empty()), pages, at_start)?;
                    check()?;
                    return save_merged(path, data, &new);
                }
                let now = document::session::now();
                let meta = pdf::Meta {
                    title: &name,
                    time: now,
                    offset: format::offset(now),
                    archive,
                    password: password.as_deref(),
                };
                let pdf = pdf::create(pages, &meta)?;
                check()?;
                files::save_unique(&folder, &name, "pdf", &pdf)
            };
            // The job goes back with its answer in every case
            let result = careful(document_broken(), &mut work);
            Msg::Exported(job, result.map(|path| Output { path, no_text }))
        });
    }

    pub(super) fn exported(&mut self, job: Job, r: Result<Output, document::Error>) {
        if self.active_export.as_ref().is_some_and(|(id, _)| *id == job.id) {
            self.active_export = None;
        }
        let matching = self
            .export
            .as_ref()
            .is_some_and(|f| f.job == job.id && f.running.is_some())
            && self
                .editor
                .as_ref()
                .is_some_and(|e| e.session.id() == job.session && e.session.data == job.snapshot && !e.dirty);
        if !matching {
            // A stale completion may announce its own file but cannot mutate the current editor.
            if let Some(f) = self.export.as_mut().filter(|f| f.job == job.id) {
                f.running = None
            }
            match r {
                Ok(out) => self.say(
                    InfoBarSeverity::Warning,
                    t("export-stale"),
                    Some(Action::ShowFile(out.path)),
                ),
                Err(e) => self.fail(i18n::document_error(&e)),
            }
            return;
        }
        if let Some(f) = &mut self.export {
            f.running = None
        }
        match r {
            Ok(Output { path, no_text }) => {
                self.export = None;
                if let Some(e) = &mut self.editor {
                    e.session.data.exported = !no_text;
                    if let Err(err) = e.session.save() {
                        e.session.data.exported = false;
                        return self.fail(i18n::document_error(&err));
                    }
                    if !job.keep && !no_text && self.scanning.is_none() && self.unsaved.is_none() {
                        let expected = e.session.data.clone();
                        if !self.close_session() {
                            return;
                        }
                        let r = self
                            .store
                            .as_ref()
                            .ok_or(document::Error::NotFound)
                            .and_then(|s| s.delete_if(&job.session, Some(&expected)));
                        self.reload_sessions();
                        if let Err(err) = r {
                            return self.fail(i18n::document_error(&err));
                        }
                    }
                }
                if no_text {
                    return self.say(InfoBarSeverity::Warning, t("no-text"), Some(Action::ShowFile(path)));
                }
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.say(
                    InfoBarSeverity::Success,
                    tf("saved-as", &[("name", &name)]),
                    Some(Action::ShowFile(path)),
                );
            }
            Err(e) => {
                config::log(&format!("export: {e}"));
                self.fail(i18n::document_error(&e));
            }
        }
    }

    pub(super) fn export_page(&self, e: &Editor, f: &Form, k: &ViewContext<Self>) -> View {
        let set = |apply: fn(&mut Form, bool)| {
            k.callback(move |on: bool| Msg::Export(Box::new(move |f: &mut Form| apply(f, on))))
        };
        let write = |apply: fn(&mut Form, String)| {
            k.callback(move |s: std::rc::Rc<str>| {
                let s = s.to_string();
                Msg::Export(Box::new(move |f: &mut Form| apply(f, s)))
            })
        };
        let count = e.session.data.pages.len();
        let busy = f.running.is_some();
        let mut v: Vec<View> = vec![
            row((
                Button::new()
                    .style(ButtonStyle::Subtle)
                    .automation_name(t("back"))
                    .content(icon("\u{e72b}"))
                    .is_enabled(!busy)
                    .on_click(k.callback(|()| Msg::CloseExport)),
                title(t("save-pdf")),
            ))
            .into(),
            faint(tf("pages", &[("n", &count.to_string())])).into(),
        ];
        let target = f
            .append
            .as_ref()
            .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned());
        if target.is_none() {
            v.push(
                TextBox::new()
                    .header(t("file-name"))
                    .text(&f.name)
                    .on_text_changed(write(|f, s| f.name = s))
                    .into(),
            );
            if !f.suggestions.is_empty() {
                v.push(faint(t("suggestions")).into());
                v.push(
                    column(
                        f.suggestions
                            .iter()
                            .map(|s| {
                                let name = s.clone();
                                Button::new()
                                    .content(s.as_str())
                                    .on_click(k.callback(move |()| {
                                        let name = name.clone();
                                        Msg::Export(Box::new(move |f: &mut Form| f.name = name))
                                    }))
                                    .into()
                            })
                            .collect::<Vec<View>>(),
                    )
                    .into(),
                );
            }
            v.push(
                card(
                    "\u{e8b7}",
                    t("target-folder"),
                    &self.settings.target().to_string_lossy(),
                    Button::new()
                        .content(t("choose"))
                        .on_click(k.callback(|()| Msg::Pick(Pick::Folder))),
                )
                .into(),
            );
        }
        let pick = Button::new()
            .is_enabled(!busy && !f.protect)
            .content(t("choose"))
            .on_click(k.callback(|()| Msg::Pick(Pick::Pdf)));
        v.push(
            card(
                "\u{e710}",
                t("append"),
                target.as_deref().unwrap_or(t("append-text")),
                if target.is_some() {
                    row((
                        pick,
                        Button::new().content(t("append-off")).on_click(k.callback(|()| {
                            Msg::Export(Box::new(|f: &mut Form| {
                                f.append = None;
                                f.inspected = None;
                                f.old_password.clear();
                            }))
                        })),
                    ))
                } else {
                    row((pick,))
                },
            )
            .into(),
        );
        if target.is_some() {
            let (severity, note) = match &f.inspected {
                None => (InfoBarSeverity::Informational, t("checking").to_owned()),
                Some(Err(e)) => (InfoBarSeverity::Warning, i18n::document_error(e).to_owned()),
                Some(Ok(i)) if i.traits.signed => (InfoBarSeverity::Warning, t("append-signed").to_owned()),
                Some(Ok(i)) if i.traits.archive => (InfoBarSeverity::Informational, t("append-archive").to_owned()),
                Some(Ok(i)) => (
                    InfoBarSeverity::Informational,
                    tf("append-info", &[("n", &i.traits.pages.to_string())]),
                ),
            };
            let note = match &f.inspected {
                Some(Ok(i)) if i.traits.active => format!("{note} {}", t("append-active")),
                _ => note,
            };
            v.push(
                InfoBar::new()
                    .is_open(true)
                    .is_closable(false)
                    .severity(severity)
                    .message(note)
                    .into(),
            );
            if matches!(f.inspected, Some(Err(document::Error::PasswordNeeded))) || !f.old_password.is_empty() {
                v.push(
                    PasswordBox::new()
                        .header(t("password"))
                        .password(&f.old_password)
                        .on_password_changed(write(|f, s| {
                            f.old_password = s;
                            f.inspection = ticket();
                            f.inspected = Some(Err(document::Error::PasswordNeeded));
                        }))
                        .into(),
                );
            }
            v.push(
                card(
                    "\u{e8cb}",
                    t("insert-at"),
                    "",
                    choice(
                        t("insert-at"),
                        vec![t("insert-end").into(), t("insert-start").into()],
                        Some(usize::from(f.at_start)),
                        k.callback(|n: Option<usize>| {
                            Msg::Export(Box::new(move |f: &mut Form| f.at_start = n == Some(1)))
                        }),
                    ),
                )
                .into(),
            );
        }
        v.push(
            card(
                "\u{e9e9}",
                t("quality"),
                "",
                choice(
                    t("quality"),
                    vec![
                        t("quality-small").into(),
                        t("quality-medium").into(),
                        t("quality-best").into(),
                    ],
                    Some(f.quality),
                    k.callback(|n: Option<usize>| {
                        Msg::Export(Box::new(move |f: &mut Form| f.quality = n.unwrap_or(1)))
                    }),
                ),
            )
            .into(),
        );
        v.push(
            card(
                "\u{e773}",
                t("searchable"),
                t("searchable-text"),
                switch(
                    t("searchable"),
                    self.settings.searchable,
                    k.callback(|on: bool| Msg::Set(Box::new(move |s| s.searchable = on))),
                ),
            )
            .into(),
        );
        if target.is_none() {
            v.push(
                card(
                    "\u{e7b8}",
                    t("archive"),
                    t("archive-text"),
                    switch(
                        t("archive"),
                        f.archive && !f.protect,
                        set(|f, on| {
                            f.archive = on;
                            if on {
                                f.protect = false;
                            }
                        }),
                    ),
                )
                .into(),
            );
            v.push(
                card(
                    "\u{e72e}",
                    t("protect"),
                    t("protect-text"),
                    switch(
                        t("protect"),
                        f.protect,
                        set(|f, on| {
                            f.protect = on;
                            if on {
                                f.archive = false;
                            }
                        }),
                    ),
                )
                .into(),
            );
            if f.protect {
                v.push(
                    row((
                        PasswordBox::new()
                            .header(t("password"))
                            .width(240.0)
                            .password(&f.password)
                            .on_password_changed(write(|f, s| f.password = s)),
                        PasswordBox::new()
                            .header(t("password-repeat"))
                            .width(240.0)
                            .password(&f.repeat)
                            .on_password_changed(write(|f, s| f.repeat = s)),
                    ))
                    .into(),
                );
                if (1..LONG_ENOUGH).contains(&f.password.chars().count()) {
                    v.push(faint(t("password-short")).into());
                }
            }
        }
        v.push(
            card(
                "\u{e81c}",
                t("keep"),
                &format!("{} {}", t("keep-text"), t("originals")),
                switch(t("keep"), f.keep, set(|f, on| f.keep = on)),
            )
            .into(),
        );
        v.push(match f.running {
            Some(n) => row((
                ProgressRing::new().is_active(true).width(20.0).height(20.0),
                text(tf(
                    "export-progress",
                    &[("n", &n.max(1).to_string()), ("total", &count.to_string())],
                ))
                .vertical_alignment(VerticalAlignment::Center),
            ))
            .margin(Thickness::xy(0.0, 12.0))
            .into(),
            None => row((
                button("\u{e74e}", if target.is_some() { t("append-now") } else { t("save") })
                    .style(ButtonStyle::Accent)
                    .is_enabled(target.is_none() || f.inspected.is_some())
                    .on_click(k.callback(|()| Msg::RunExport(Kind::Pdf))),
                button("\u{eb9f}", t("as-images"))
                    .is_enabled(!f.protect && !f.archive && f.append.is_none())
                    .on_click(k.callback(|()| Msg::RunExport(Kind::Images))),
                button("\u{e749}", t("print")).on_click(k.callback(|()| Msg::PrintSession)),
            ))
            .margin(Thickness::xy(0.0, 12.0))
            .into(),
        });
        Border::new()
            .is_hit_test_visible(!busy)
            .content(page(self.page_width(), v))
            .into()
    }
}

#[test]
#[allow(clippy::unwrap_used)]
fn append_preserves_source_and_rejects_replaced_file() {
    let dir = std::env::temp_dir().join(format!("MeScan-Append-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("original.pdf");
    std::fs::write(&path, b"before").unwrap();
    let result = save_merged(&path, b"before", b"after").unwrap();
    assert_eq!(std::fs::read(&result).unwrap(), b"after");
    assert_eq!(std::fs::read(&path).unwrap(), b"before");
    std::fs::write(&path, b"external").unwrap();
    assert!(matches!(
        save_merged(&path, b"before", b"other"),
        Err(document::Error::InUse)
    ));
    assert_eq!(std::fs::read(&path).unwrap(), b"external");
    std::fs::remove_file(result).unwrap();
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
