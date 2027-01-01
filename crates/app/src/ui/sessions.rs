//! Saved scans as pictures.
use super::*;
use crate::format;
use document::session::{Page, Summary};

/// Pictures of the first pages. Loaded one after the other, only for sessions on the screen.
#[derive(Default)]
pub struct Covers {
    ready: std::collections::HashMap<String, (Page, Option<EncodedImage>)>,
    loading: bool,
    /// Sessions in the list beyond the first [`SHOWN`]
    more: usize,
}

/// Every tile costs time whenever the page is drawn, and the list grows for years.
const SHOWN: usize = 48;

impl Covers {
    fn current(&self, s: &Summary) -> Option<&Option<EncodedImage>> {
        let (page, picture) = self.ready.get(&s.id)?;
        (s.first.as_ref() == Some(page)).then_some(picture)
    }

    pub(super) fn retain_current(&mut self, sessions: &[Summary]) {
        let visible: std::collections::HashMap<_, _> = sessions
            .iter()
            .take(self.most())
            .filter_map(|s| Some((&s.id, s.first.as_ref()?)))
            .collect();
        self.ready
            .retain(|id, (page, _)| visible.get(id).copied() == Some(page));
    }

    /// Number of sessions in the list
    pub fn most(&self) -> usize {
        SHOWN + self.more
    }
}

pub enum Cover {
    Loaded(String, Box<Page>, Option<EncodedImage>),
    /// Show more of the list
    More,
}

#[test]
fn a_redaction_invalidates_cached_and_in_flight_covers() {
    let (mut m, st) = super::review_checks::main_state("cover");
    m.reload_sessions();
    let id = m.sessions[0].id.clone();
    let page = m.sessions[0].first.clone().unwrap();
    let old = || {
        Cover::Loaded(
            id.clone(),
            Box::new(page.clone()),
            Some(EncodedImage::from_static(b"old")),
        )
    };
    m.covered(old());
    assert!(m.covers.current(&m.sessions[0]).is_some());
    let s = &mut m.editor.as_mut().unwrap().session;
    s.data.pages[0].steps.redact.push([0., 0., 1., 1.]);
    s.touch().unwrap();
    m.reload_sessions();
    m.covered(old());
    assert!(m.covers.ready.is_empty());
    drop(m);
    std::fs::remove_dir_all(st.folder()).unwrap();
}

impl Main {
    /// Number of sessions the current page shows
    fn visible(&self) -> usize {
        match self.tab {
            Tab::Home if self.settings.printer.is_some() => {
                if self.page_width() < 700.0 {
                    3
                } else {
                    4
                }
            }
            Tab::Scan if self.editor.is_none() => self.covers.most(),
            _ => 0,
        }
    }

    pub(super) fn load_covers(&mut self, c: &Ctx) {
        let Some(store) = self.store.clone().filter(|_| !self.covers.loading) else {
            return;
        };
        let next = self.sessions.iter().take(self.visible()).find_map(|s| {
            let p = s.first.as_ref()?;
            self.covers.current(s).is_none().then(|| (s.id.clone(), p.clone()))
        });
        let Some((id, p)) = next else { return };
        self.covers.loading = true;
        c.spawn_background(move |_| {
            let broken = Msg::Cover(Cover::Loaded(id.clone(), Box::new(p.clone()), None));
            super::careful(broken, || {
                let picture = editor::cover(&store, &id, &p).ok().map(EncodedImage::new);
                Msg::Cover(Cover::Loaded(id, Box::new(p), picture))
            })
        });
    }

    pub(super) fn covered(&mut self, m: Cover) {
        let Cover::Loaded(id, page, picture) = m else {
            self.covers.more += SHOWN;
            return;
        };
        self.covers.loading = false;
        if self
            .sessions
            .iter()
            .take(self.covers.most())
            .any(|s| s.id == id && s.first.as_ref() == Some(&page))
        {
            self.covers.ready.insert(id, (*page, picture));
        }
    }

    pub(super) fn session_grid(&self, columns: usize, most: usize, height: f64, k: &ViewContext<Self>) -> View {
        let shown: Vec<&Summary> = self.sessions.iter().take(most).collect();
        let cells: Vec<View> = shown
            .iter()
            .enumerate()
            .map(|(n, s)| {
                self.session_tile(s, height, k)
                    .grid_row((n / columns) as i32)
                    .grid_column((n % columns) as i32)
                    .into()
            })
            .collect();
        Grid::new()
            .columns(vec![GridLength::STAR; columns])
            .rows(vec![GridLength::Auto; shown.len().div_ceil(columns)])
            .column_spacing(12.0)
            .row_spacing(12.0)
            .children(cells)
            .into()
    }

    fn session_tile(&self, s: &Summary, height: f64, k: &ViewContext<Self>) -> Grid {
        let time = format::date_time(s.changed, s.changed_offset);
        let name = if s.name.trim().is_empty() {
            tf("session-from", &[("time", &time)])
        } else {
            s.name.clone()
        };
        let mut info = match &s.problem {
            Some(e) => i18n::document_error(e).to_owned(),
            None => format!("{} \u{b7} {time}", tf("pages", &[("n", &s.pages.to_string())])),
        };
        if s.exported {
            info = format!("{info} \u{b7} {}", t("saved"));
        }
        // A reason has to be readable completely
        let details = if s.problem.is_some() {
            text(&info)
        } else {
            one_line(&info)
        };
        let picture: View = match self.covers.current(s).and_then(Clone::clone) {
            Some(i) => Image::new()
                .source_data(i)
                .stretch(Stretch::Uniform)
                .max_height(height - 24.0)
                .margin(12.0)
                .into(),
            None => sized_icon("\u{e8a5}", 28.0)
                .opacity(0.4)
                .horizontal_alignment(HorizontalAlignment::Center)
                .into(),
        };
        let (id, gone, label) = (s.id.clone(), s.id.clone(), name.clone());
        let open = Button::new()
            .automation_name(format!("{name}, {info}"))
            .padding(Thickness::uniform(0.0))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .resource_overrides(ResourceOverrides::new().set("ControlCornerRadius", CornerRadius::uniform(8.0)))
            .on_click(k.callback(move |()| Msg::Request(format!("session {id}"))))
            .content(
                StackPanel::new().children((
                    stage(picture)
                        .height(height)
                        .corner_radius(CornerRadius::new(7.0, 7.0, 0.0, 0.0)),
                    StackPanel::new()
                        .margin(Thickness::new(12.0, 10.0, 44.0, 12.0))
                        .children((one_line(&name), details.font_size(12.0).opacity(0.7))),
                )),
            );
        Grid::new().vertical_alignment(VerticalAlignment::Top).children((
            open,
            Button::new()
                .style(ButtonStyle::Subtle)
                .automation_name(format!("{} {label}", t("delete")))
                .content(icon("\u{e74d}"))
                .margin(Thickness::new(0.0, 0.0, 6.0, 10.0))
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Bottom)
                .on_click(k.callback(move |()| Msg::AskDelete(gone.clone(), label.clone()))),
        ))
    }
}
