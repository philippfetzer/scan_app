//! Printing files and sessions, copying documents and cards.
use super::{editor::PageSet, *};
use document::{imaging, rendering};
use printer::printing::{self, Paper, PrintSettings, Raster};
use sha2::{Digest, Sha256};

pub struct Preview {
    image: EncodedImage,
    pages: u32,
    // Keep only a digest while the user decides whether to print a potentially large file.
    file: Option<[u8; 32]>,
}

#[derive(Clone)]
pub enum Source {
    File(PathBuf),
    Session(PageSet),
    /// Copies: scans at 300 dpi
    Images(Vec<Vec<u8>>),
    /// Front and back of a card on one sheet
    Card(Vec<u8>, Vec<u8>),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum What {
    #[default]
    Document,
    Copy,
    Card,
}

/// Picture of the first sheet with the number of pages, or why there is none. The number tells late answers apart.
#[derive(Default)]
pub struct Sheet {
    number: u64,
    picture: Option<document::Result<Preview>>,
    timer: Option<ComponentTimer>,
}

impl Sheet {
    pub(super) fn ready(&self) -> bool {
        self.drawn().is_some_and(|p| (1..=MAX_PAGES).contains(&p.pages))
    }

    fn reset(&mut self) -> u64 {
        self.number = ticket();
        self.picture = None;
        self.timer = None;
        self.number
    }

    fn accept(&mut self, number: u64, picture: document::Result<Preview>) -> bool {
        if self.number != number {
            return false;
        }
        self.picture = Some(picture);
        true
    }

    /// Draws after a pause, not with every letter of a password. Trying a password takes time on purpose.
    pub(super) fn wait(&mut self, c: &Ctx) {
        self.reset();
        self.timer = Some(c.set_timeout(Duration::from_millis(500), Msg::DrawSheet));
    }

    fn drawn(&self) -> Option<&Preview> {
        self.picture.as_ref()?.as_ref().ok()
    }
}

pub struct Form {
    pub what: What,
    pub sheet: Sheet,
    /// Only one document decoder at a time, even while the user changes files or passwords.
    rendering: Option<u64>,
    pub source: Option<Source>,
    pub password: String,
    pub copies: u32,
    pub colour: bool,
    pub duplex: bool,
    pub best: bool,
    /// Front of a card while the user turns it over
    pub card: Option<Vec<u8>>,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            what: What::Document,
            sheet: Sheet::default(),
            rendering: None,
            source: None,
            password: String::new(),
            copies: 1,
            colour: true,
            duplex: false,
            best: false,
            card: None,
        }
    }
}

pub struct PrintJob {
    pub cancel: CancelToken,
    pub state: Option<JobState>,
    pub stopping: bool,
}

impl PrintJob {
    pub fn new(cancel: CancelToken) -> Self {
        Self {
            cancel,
            state: None,
            stopping: false,
        }
    }
}

const MAX_PAGES: u32 = 200;

fn paper() -> Paper {
    if crate::format::letter_paper() {
        Paper::Letter
    } else {
        Paper::A4
    }
}

fn raster(
    source: &Source,
    password: &str,
    s: PrintSettings,
    cancel: &CancelToken,
    expected: Option<[u8; 32]>,
) -> Result<Raster, String> {
    let check = || {
        if cancel.is_cancelled() {
            Err(i18n::printer_error(&printer::Error::Cancelled))
        } else {
            Ok(())
        }
    };
    check()?;
    let (w, h) = s.paper.pixels();
    let sheet = (w as u32, h as u32);
    let problem = |e: document::Error| i18n::document_error(&e).to_owned();
    let mut out = Raster::new(s);
    let mut add = |i: &image::RgbImage, total| {
        check()?;
        out.add(i.as_raw(), total).map_err(|e| {
            if e == printer::Error::TooLarge {
                t("too-large").into()
            } else {
                i18n::printer_error(&e)
            }
        })
    };
    match source {
        Source::File(path) => {
            let data = document::files::read_limited(path, rendering::MAX_FILE).map_err(problem)?;
            if expected != Some(Sha256::digest(&data).into()) {
                return Err(t("print-changed").into());
            }
            check()?;
            let f = rendering::Source::read(data, Some(password).filter(|p| !p.is_empty())).map_err(problem)?;
            let total = f.pages().map_err(problem)?;
            if total > MAX_PAGES {
                return Err(tf("print-too-long", &[("n", &MAX_PAGES.to_string())]));
            }
            for n in 0..total {
                check()?;
                add(&f.sheet(n, sheet).map_err(problem)?, total)?;
            }
        }
        Source::Session(set) => {
            if set.pages.len() > MAX_PAGES as usize {
                return Err(tf("print-too-long", &[("n", &MAX_PAGES.to_string())]));
            }
            for p in &set.pages {
                check()?;
                let i = set.finished(p).map_err(problem)?;
                let i = if i.width() > i.height() {
                    image::imageops::rotate90(&i)
                } else {
                    i
                };
                add(
                    &imaging::compose(sheet, &[(i, p.dpi)], printing::DPI),
                    set.pages.len() as u32,
                )?;
            }
        }
        Source::Images(list) => {
            for d in list {
                check()?;
                let i = imaging::decode(d).map_err(problem)?;
                add(&imaging::compose(sheet, &[(i, 300)], printing::DPI), list.len() as u32)?;
            }
        }
        Source::Card(front, back) => {
            let cut = |d: &[u8]| -> Result<(image::RgbImage, u32), String> {
                check()?;
                let i = imaging::decode(d).map_err(problem)?;
                let mut steps = imaging::Steps::default();
                document::detect::examine(&i, true).1.apply(&mut steps);
                Ok((imaging::render(i, &steps, true), 300))
            };
            add(&imaging::compose(sheet, &[cut(front)?, cut(back)?], printing::DPI), 1)?;
        }
    }
    Ok(out)
}

/// Sends every copy as its own job, because the printer ignores the number of copies. Waits for each one.
fn print(
    mut printer: printer::Printer,
    r: &Raster,
    copies: u32,
    cancel: &CancelToken,
    tell: impl Fn(JobState),
) -> Result<(), String> {
    each_copy(copies, cancel, |follows| {
        let paired = machine::paired()?;
        if paired.fingerprint != printer.fingerprint || paired.uuid != printer.uuid {
            return Err(printer::Error::UnknownCertificate {
                found: paired.fingerprint,
            });
        }
        let (used, state) = machine::with_device(&printer, cancel, |p| {
            let mut context = printing::PrintContext {
                cancel: cancel.clone(),
                follows,
                state: &mut |s| tell(s),
                timeouts: printing::Timeouts::default(),
            };
            printing::print(p, r, &mut context).map(|s| (p.clone(), s))
        })?;
        printer = used;
        Ok(state)
    })
}

/// Calls `one` for every copy, with `true` from the second one on. After a problem nothing more is printed, and the
/// message says how many copies are done.
fn each_copy(
    copies: u32,
    cancel: &CancelToken,
    mut one: impl FnMut(bool) -> Result<JobState, printer::Error>,
) -> Result<(), String> {
    for done in 0..copies {
        let problem = if cancel.is_cancelled() {
            t("print-cancelled").to_owned()
        } else {
            match one(done > 0) {
                Ok(JobState::Done) => continue,
                Ok(JobState::Cancelled) | Err(printer::Error::Cancelled) => t("print-cancelled").into(),
                Ok(JobState::Failed) => t("print-failed").into(),
                Ok(_) => t("print-unknown").into(),
                Err(e) => {
                    config::log(&format!("print: {e}"));
                    if e == printer::Error::ReplyLost {
                        t("print-unknown").into()
                    } else {
                        i18n::printer_error(&e)
                    }
                }
            }
        };
        return Err(if done > 0 {
            let (n, total) = (done.to_string(), copies.to_string());
            tf("print-partly", &[("n", &n), ("total", &total), ("reason", &problem)])
        } else {
            problem
        });
    }
    Ok(())
}

/// Draws the first sheet small, the same way as for the printer.
fn first_sheet(source: &Source, password: &str, colour: bool) -> document::Result<Preview> {
    const DPI: u32 = 72;
    let (w, h) = paper().pixels();
    let small = |v: usize| v as u32 * DPI / printing::DPI;
    let sheet = (small(w), small(h));
    let (i, pages, file) = match source {
        Source::File(path) => {
            let data = document::files::read_limited(path, rendering::MAX_FILE)?;
            let digest = Sha256::digest(&data).into();
            let f = rendering::Source::read(data, Some(password).filter(|p| !p.is_empty()))?;
            (f.sheet(0, sheet)?, f.pages()?, Some(digest))
        }
        Source::Session(set) => (
            super::editor::sheet_preview(set, sheet, DPI)?,
            set.pages.len() as u32,
            None,
        ),
        Source::Images(_) | Source::Card(..) => return Err(document::Error::NotFound),
    };
    let i = image::DynamicImage::ImageRgb8(i);
    let i = if colour {
        i
    } else {
        image::DynamicImage::ImageLuma8(i.to_luma8())
    };
    Ok(Preview {
        image: EncodedImage::new(imaging::encode_jpeg(&i, 85)?),
        pages,
        file,
    })
}

impl Main {
    /// Draws the sheet anew when something changed that is visible on it.
    pub(super) fn preview_sheet(&mut self, c: &Ctx) {
        self.print.sheet.reset();
        self.draw_latest(c);
    }

    fn draw_latest(&mut self, c: &Ctx) {
        if self.print.rendering.is_some() || self.print.sheet.timer.is_some() || self.tab != Tab::Print {
            return;
        }
        let Some(source) = self.print.source.clone() else {
            return;
        };
        let number = self.print.sheet.number;
        self.print.rendering = Some(number);
        let (password, colour) = (self.print.password.clone(), self.print.colour);
        c.spawn_background(move |_| {
            careful(Msg::Sheet(number, document_broken()), || {
                Msg::Sheet(number, first_sheet(&source, &password, colour))
            })
        });
    }

    pub(super) fn sheet_ready(&mut self, number: u64, picture: document::Result<Preview>, c: &Ctx) {
        if self.print.rendering != Some(number) {
            return;
        }
        self.print.rendering = None;
        if !self.print.sheet.accept(number, picture) {
            self.draw_latest(c);
        }
    }

    /// Page images are immutable, editing instructions are not. Resolve again at Print.
    pub(super) fn current_source(&self, source: Source) -> Option<Source> {
        match source {
            Source::Session(old) => self
                .editor
                .as_ref()
                .filter(|e| {
                    e.session.id() == old.session && !e.session.data.needs_review && !e.session.data.pages.is_empty()
                })
                .map(|e| Source::Session(e.pages())),
            other => Some(other),
        }
    }

    pub(super) fn start_print(&mut self, source: Source, c: &Ctx) {
        let Some(source) = self.current_source(source) else {
            return self.fail(t("error-not-found"));
        };
        let Some(printer) = self.settings.printer.as_ref().and_then(Paired::printer) else {
            return self.fail(t("error-unreachable"));
        };
        if self.job.is_some() || self.scanning.is_some() || self.installing() {
            return;
        }
        self.notice = None;
        let cancel = CancelToken::new();
        self.job = Some(PrintJob::new(cancel.clone()));
        let s = PrintSettings {
            paper: paper(),
            colour: self.print.colour,
            duplex: self.print.duplex,
            high_quality: self.print.best,
        };
        let (copies, password, progress) = (
            self.print.copies.clamp(1, 99),
            self.print.password.clone(),
            c.completion(),
        );
        let expected = self.print.sheet.drawn().and_then(|p| p.file);
        c.spawn_background(move |_| {
            careful(Msg::Printed(Err(t("error-system").into())), || {
                Msg::Printed(raster(&source, &password, s, &cancel, expected).and_then(|r| {
                    print(printer, &r, copies, &cancel, |s| {
                        let _ = progress.clone().complete(Msg::PrintProgress(s));
                    })
                }))
            })
        });
    }

    /// Progress of the running print job
    pub(super) fn job_view(&self, k: &ViewContext<Self>) -> Option<View> {
        let j = self.job.as_ref()?;
        let state = match j.state {
            _ if j.stopping => t("print-stopping"),
            None => t("print-preparing"),
            Some(JobState::Stopped) => t("print-stopped"),
            Some(JobState::Waiting) => t("print-waiting"),
            _ => t("print-running"),
        };
        Some(
            row((
                ProgressRing::new().is_active(true).width(20.0).height(20.0),
                text(state).vertical_alignment(VerticalAlignment::Center),
                Button::new()
                    .content(t("cancel"))
                    .is_enabled(!j.stopping)
                    .on_click(k.callback(|()| Msg::CancelPrint)),
            ))
            .into(),
        )
    }

    pub(super) fn print_page(&self, k: &ViewContext<Self>) -> View {
        let f = &self.print;
        let set = |apply: fn(&mut Form, bool)| {
            k.callback(move |on: bool| Msg::PrintForm(Box::new(move |f: &mut Form| apply(f, on))))
        };
        let source = match &f.source {
            Some(Source::File(p)) => p.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            Some(Source::Session(s)) => {
                let name = self
                    .editor
                    .as_ref()
                    .map(|e| e.session.data.name.trim())
                    .filter(|n| !n.is_empty());
                format!(
                    "{} \u{b7} {}",
                    name.unwrap_or(t("tray-scan")),
                    tf("pages", &[("n", &s.pages.len().to_string())])
                )
            }
            _ => t("print-choose").into(),
        };
        let free = self.job.is_none() && self.scanning.is_none() && self.settings.printer.is_some();
        let names = [
            (What::Document, "\u{e749}", t("print-document")),
            (What::Copy, art::COPY, t("copy")),
            (What::Card, "\u{e8d4}", t("copy-card")),
        ];
        let tabs = SelectorBar::new()
            .items(
                names
                    .iter()
                    .map(|(what, glyph, name)| {
                        SelectorBarItem::new()
                            .text(name)
                            .icon(if *glyph == art::COPY {
                                Icon::path(*glyph)
                            } else {
                                Icon::font(*glyph)
                            })
                            .is_selected(f.what == *what)
                            .into()
                    })
                    .collect::<Vec<View>>(),
            )
            .on_selected_text_changed(k.callback(move |name: Option<std::rc::Rc<str>>| {
                let what = names.iter().find(|n| Some(n.2) == name.as_deref()).map(|n| n.0);
                Msg::PrintForm(Box::new(move |f: &mut Form| f.what = what.unwrap_or(f.what)))
            }));
        let mut v: Vec<View> = Vec::new();
        v.push(
            match f.what {
                What::Document => card(
                    "\u{e8a5}",
                    t("file"),
                    &source,
                    Button::new()
                        .content(t("choose"))
                        .on_click(k.callback(|()| Msg::Pick(Pick::Printable))),
                ),
                What::Copy => card("\u{e8fe}", t("copy-place"), t("copy-text"), Border::new()),
                What::Card => card("\u{e8fe}", t("card-place"), t("card-text"), Border::new()),
            }
            .into(),
        );
        if f.what == What::Document && matches!(f.source, Some(Source::File(_))) {
            v.push(
                PasswordBox::new()
                    .header(t("print-password"))
                    .password(&f.password)
                    .on_password_changed(k.callback(|s: std::rc::Rc<str>| {
                        let s = s.to_string();
                        Msg::PrintForm(Box::new(move |f: &mut Form| f.password = s))
                    }))
                    .into(),
            );
        }
        v.push(
            group(vec![
                line(
                    art::COPY,
                    t("copies"),
                    "",
                    NumberBox::new()
                        .automation_name(t("copies"))
                        .minimum(1.0)
                        .maximum(99.0)
                        .small_change(1.0)
                        .value(f64::from(f.copies))
                        .spin_button_placement_mode(NumberBoxSpinButtonPlacementMode::Inline)
                        .on_value_changed(k.callback(|n: Option<f64>| {
                            let n = n.filter(|n| n.is_finite()).unwrap_or(1.0).clamp(1.0, 99.0) as u32;
                            Msg::PrintForm(Box::new(move |f: &mut Form| f.copies = n))
                        })),
                ),
                line(
                    "\u{e790}",
                    t("print-colour"),
                    "",
                    switch(t("print-colour"), f.colour, set(|f, on| f.colour = on)),
                ),
                line(
                    "\u{e89a}",
                    t("duplex"),
                    t("duplex-text"),
                    switch(t("duplex"), f.duplex, set(|f, on| f.duplex = on)),
                ),
                line(
                    "\u{e734}",
                    t("print-best"),
                    t("print-best-text"),
                    switch(t("print-best"), f.best, set(|f, on| f.best = on)),
                ),
            ])
            .into(),
        );
        let width = self.page_width();
        let action: View = match self.job_view(k) {
            Some(j) => j,
            None => match f.what {
                What::Document => button("\u{e749}", t("print"))
                    .style(ButtonStyle::Accent)
                    .min_width(160.0)
                    .is_enabled(free && f.source.is_some() && f.sheet.ready())
                    .on_click(k.callback(|()| Msg::Print))
                    .into(),
                _ if self.scanning.is_some() => self.scan_button("", || Msg::CancelScan, k),
                what => button(art::COPY, t("copy"))
                    .style(ButtonStyle::Accent)
                    .min_width(160.0)
                    .is_enabled(free)
                    .on_click(k.callback(move |()| {
                        Msg::Scan(if what == What::Card {
                            Purpose::CardFront
                        } else {
                            Purpose::Copy
                        })
                    }))
                    .into(),
            },
        };
        let bar = Border::new()
            .background(ThemeBrush::CardBackground)
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
            .content(
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .width(width)
                    .margin(Thickness::xy(0.0, 14.0))
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .children((
                        text(self.summary())
                            .opacity(0.8)
                            .vertical_alignment(VerticalAlignment::Center),
                        Border::new().content(action).grid_column(1),
                    )),
            );
        Grid::new()
            .rows([GridLength::STAR, GridLength::Auto])
            .children((
                page(
                    width,
                    vec![
                        title(t("tab-print")).into(),
                        tabs.margin(Thickness::new(-12.0, 0.0, 0.0, 0.0)).into(),
                        halves(
                            width,
                            (1.2, 1.0),
                            self.sheet_view(),
                            StackPanel::new().spacing(12.0).children(v),
                        ),
                    ],
                ),
                bar.grid_row(1),
            ))
            .into()
    }

    /// Number of sheets and colour, next to the button
    fn summary(&self) -> String {
        let f = &self.print;
        let pages = match f.what {
            What::Document => f.sheet.drawn().map(|p| p.pages),
            _ => Some(1),
        };
        let colour = t(if f.colour { "mode-colour" } else { "mode-grey" });
        match pages {
            Some(p) => {
                let each = if f.duplex { p.div_ceil(2) } else { p };
                let n = each.saturating_mul(f.copies.clamp(1, 99));
                format!("{} \u{b7} {colour}", tf("sheets", &[("n", &n.to_string())]))
            }
            None => colour.into(),
        }
    }

    /// The first sheet on a stage, with more sheets behind it for several copies
    fn sheet_view(&self) -> View {
        let f = &self.print;
        let (w, h) = paper().pixels();
        let high = (self.size.height - 380.0).clamp(260.0, 460.0);
        let (w, h) = (high * w as f64 / h as f64, high);
        let behind = (f.copies.clamp(1, 3) - 1) as usize;
        let mut sheets: Vec<View> = (1..=behind)
            .rev()
            .map(|n| {
                let d = 6.0 * n as f64;
                Border::new()
                    .background(Color::rgb(236, 238, 240))
                    .border_brush(Color::rgb(176, 182, 188))
                    .border_thickness(1.0)
                    .width(w)
                    .height(h)
                    .translation(d, d)
                    .into()
            })
            .collect();
        let known = f.sheet.drawn().filter(|_| f.what == What::Document);
        let picture = match (known, f.what) {
            (Some(p), _) => Image::new()
                .source_data(p.image.clone())
                .stretch(Stretch::Fill)
                .width(w)
                .height(h),
            (None, What::Document) => drawing(art::sheet(art::Layout::Empty, f.colour, w, h), w, h),
            (None, What::Copy) => drawing(art::sheet(art::Layout::Copy, f.colour, w, h), w, h),
            (None, What::Card) => drawing(art::sheet(art::Layout::Card, f.colour, w, h), w, h),
        };
        let caption = match known {
            Some(p) if p.pages > MAX_PAGES => tf("print-too-long", &[("n", &MAX_PAGES.to_string())]),
            Some(p) => tf("export-progress", &[("n", "1"), ("total", &p.pages.to_string())]),
            None if f.what == What::Document => match &f.sheet.picture {
                Some(Err(e)) => i18n::document_error(e),
                None if f.source.is_some() => t("loading"),
                _ => t("print-choose"),
            }
            .to_owned(),
            None => t("sheet-example").to_owned(),
        };
        sheets.push(
            Border::new()
                .border_brush(Color::rgb(176, 182, 188))
                .border_thickness(1.0)
                .content(picture.automation_name(&caption))
                .into(),
        );
        stage(
            StackPanel::new()
                .spacing(18.0)
                .margin(Thickness::new(16.0, 24.0, 16.0, 14.0))
                .children((
                    Grid::new()
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .children(sheets),
                    faint(&caption),
                )),
        )
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_a_file_after_preview_requires_another_preview() {
        let path = std::env::temp_dir().join(format!("MeScan-preview-{}.jpg", std::process::id()));
        let source = Source::File(path.clone());
        let settings = PrintSettings {
            paper: Paper::A4,
            colour: true,
            duplex: false,
            high_quality: false,
        };
        let image = |v| {
            imaging::encode_jpeg(
                &image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(100, 100, image::Rgb([v; 3]))),
                90,
            )
            .unwrap()
        };
        std::fs::write(&path, image(20)).unwrap();
        let preview = first_sheet(&source, "", true).unwrap();
        let prepare = || raster(&source, "", settings, &CancelToken::new(), preview.file);
        assert_eq!(prepare().unwrap().pages(), 1);
        std::fs::write(&path, image(200)).unwrap();
        assert_eq!(prepare().err().as_deref(), Some(t("print-changed")));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_password_change_clears_the_previous_sheet_and_invalidates_late_replies() {
        let mut sheet = Sheet::default();
        let old = sheet.reset();
        let preview = |pages| {
            Ok(Preview {
                image: EncodedImage::from_static(b"preview"),
                pages,
                file: None,
            })
        };
        sheet.picture = Some(preview(1));
        assert!(sheet.ready());
        assert_ne!(sheet.reset(), old);
        assert!(!sheet.accept(old, preview(1)));
        assert!(sheet.picture.is_none() && !sheet.ready());
        sheet.picture = Some(preview(MAX_PAGES + 1));
        assert!(!sheet.ready());
    }

    #[test]
    fn cancellation_during_preparation_does_not_send_the_first_copy() {
        let cancel = CancelToken::new();
        cancel.cancel();
        let result = each_copy(1, &cancel, |_| panic!("sent a cancelled copy"));
        assert_eq!(result, Err(t("print-cancelled").into()));
    }

    #[test]
    fn a_problem_tells_how_many_copies_are_done() {
        let cancel = CancelToken::new();
        let run = |results: &[Result<JobState, printer::Error>]| {
            let (mut calls, mut left) = (Vec::new(), results.iter().cloned());
            let r = each_copy(3, &cancel, |follows| {
                calls.push(follows);
                left.next().unwrap()
            });
            (r, calls)
        };
        let done = Ok(JobState::Done);
        assert_eq!(
            run(&[done.clone(), done.clone(), done.clone()]),
            (Ok(()), vec![false, true, true])
        );
        let (r, calls) = run(&[done.clone(), done, Err(printer::Error::Busy)]);
        let text = r.unwrap_err();
        assert!(
            text.contains('2') && text.contains('3') && text.contains(t("error-busy")),
            "{text}"
        );
        assert_eq!(calls.len(), 3);
        assert_eq!(
            run(&[Ok(JobState::Failed)]),
            (Err(t("print-failed").into()), vec![false])
        );
        assert_eq!(run(&[Err(printer::Error::ReplyLost)]).0, Err(t("print-unknown").into()));
        // The last page came out although the user cancelled: the remaining copies must not follow
        let (r, calls) = {
            let mut calls = 0;
            let r = each_copy(3, &cancel, |_| {
                calls += 1;
                cancel.cancel();
                Ok(JobState::Done)
            });
            (r, calls)
        };
        assert!(r.unwrap_err().contains('1') && calls == 1);
    }
}
