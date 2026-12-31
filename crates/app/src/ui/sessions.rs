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

impl Main {
    /// Number of sessions the current page shows
    fn visible(&self) -> usize {
        match self.tab {
            Tab::Home => 4,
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
            let known = self.covers.ready.get(&s.id).is_some_and(|k| k.0 == *p);
            (!known).then(|| (s.id.clone(), p.clone()))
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

    pub(super) fn covered(&mut self, m: Cover, c: &Ctx) {
        let Cover::Loaded(id, page, picture) = m else {
            self.covers.more += SHOWN;
            return self.load_covers(c);
        };
        self.covers.loading = false;
        self.covers.ready.insert(id, (*page, picture));
        self.covers
            .ready
            .retain(|id, _| self.sessions.iter().any(|s| s.id == *id));
        self.load_covers(c);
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
        let picture: View = match self.covers.ready.get(&s.id).and_then(|c| c.1.clone()) {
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
