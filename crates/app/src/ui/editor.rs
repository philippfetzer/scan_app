//! Sessions, page strip, preview and tools.
use super::*;
use crate::{
    config::Profile,
    correct::{self, Switch, Wish},
    format,
};
use document::{
    export::finished,
    imaging::{self, Findings, Frame, Mode, Steps},
    session::{Page, Session},
};
use std::{collections::HashMap, sync::Arc};

const STRIP: f64 = 132.0;
const INSPECTOR: f64 = 304.0;

/// Which edges a grip moves: -1 left/top, 1 right/bottom, 0 none. (0, 0) moves the whole frame.
type Grip = (i8, i8);

const MIN: f32 = 0.02;
const PAUSE: u8 = 8;

pub enum Edit {
    Name(String),
    Select(usize),
    Reorder(Vec<usize>),
    Remove,
    Undo,
    Change(Change<Steps>),
    ToAll,
    Tool(Option<bool>),
    Apply,
    Press(Grip, PointerEventInfo),
    Drag(PointerEventInfo),
    Release,
    Nudge(Grip, f32, f32),
    HandsFree(bool),
    /// Straighten or cut to size
    Correct(Switch),
    Original(bool),
    Zoom(f64),
    /// The newest picture is on screen, the one below can go
    Opened,
    Previewed(u64, u64, String, Option<Preview>),
    Thumb(u64, String, Steps, Vec<u8>),
    /// A new page was examined in the background. Comes with the reduced scan, so the preview need not read it again.
    Examined(u64, String, Found, Option<Arc<image::RgbImage>>),
}

pub struct Preview {
    base: Arc<image::RgbImage>,
    jpeg: Vec<u8>,
    size: (u32, u32),
}

struct Shown {
    page: String,
    picture: EncodedImage,
    size: (u32, u32),
    number: u64,
}

#[derive(Clone)]
pub struct Target {
    pub purpose: Purpose,
    pub session: Option<String>,
    pub page: Option<String>,
    pub dpi: u32,
    pub wish: Wish,
}

/// Result of a look at a new page, `None` if there is nothing to correct
type Found = Option<(Findings, Steps)>;

pub struct Editor {
    pub instance: u64,
    pub tick_id: u64,
    pub dirty: bool,
    loading_thumb: bool,
    pub session: Session,
    /// New pages that are stored, but not straightened and cropped yet
    examining: HashMap<String, Wish>,
    store: Store,
    selected: usize,
    /// Reduced original of the page shown last, so that changes appear at once
    base: Option<(String, Arc<image::RgbImage>)>,
    shown: Option<Shown>,
    /// Stays visible until the next picture is decoded, otherwise the preview would flicker
    before: Option<Shown>,
    thumbs: HashMap<String, (Steps, EncodedImage)>,
    generation: u64,
    running: bool,
    preview_failed: bool,
    /// `true` cuts, `false` blackens
    tool: Option<(bool, Frame)>,
    /// The frame was placed by the user, not just offered
    placed: bool,
    /// Page on the screen when the scan started
    watched: Option<String>,
    drag: Option<(Grip, f64, f64, Frame)>,
    undo: Option<(usize, Page)>,
    pub hands_free: bool,
    /// Shows the scan without any changes
    original: bool,
    /// 1 fits the window
    zoom: f64,
    pub countdown: Option<u8>,
    timer: Option<ComponentTimer>,
    saver: Option<ComponentTimer>,
}

impl Editor {
    pub fn new(session: Session, store: Store) -> Self {
        Self {
            instance: ticket(),
            tick_id: ticket(),
            loading_thumb: false,
            dirty: false,
            session,
            examining: HashMap::new(),
            store,
            selected: 0,
            base: None,
            shown: None,
            before: None,
            thumbs: HashMap::new(),
            generation: 0,
            running: false,
            preview_failed: false,
            tool: None,
            placed: false,
            watched: None,
            drag: None,
            undo: None,
            hands_free: false,
            original: false,
            zoom: 1.0,
            countdown: None,
            timer: None,
            saver: None,
        }
    }

    fn preview_ready(&self) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|s| s.number == self.generation && self.page().is_some_and(|p| p.id == s.page))
    }

    /// Reduced original of this page, if it is the one that is loaded
    fn base_of(&self, page: &str) -> Option<Arc<image::RgbImage>> {
        self.base.as_ref().filter(|b| b.0 == page).map(|b| b.1.clone())
    }

    pub fn page(&self) -> Option<&Page> {
        self.session.data.pages.get(self.selected)
    }

    pub fn last_is_blank(&self) -> bool {
        self.session.data.pages.last().is_some_and(|p| p.blank)
    }

    /// New pages still have to be corrected before the window may close.
    pub fn is_examining(&self) -> bool {
        !self.examining.is_empty()
    }

    pub fn is_cutting(&self) -> bool {
        matches!(self.tool, Some((true, _)))
    }

    /// The user has placed a frame or black box and might think that it already counts.
    pub fn unconfirmed(&self) -> bool {
        self.tool.is_some() && self.placed
    }

    /// Whether this edit would drop the open frame without the user having said so
    pub fn leaves_frame(&self, edit: &Edit) -> bool {
        match edit {
            Edit::Remove | Edit::Tool(Some(_)) => true,
            Edit::Select(n) => *n != self.selected && *n < self.session.data.pages.len(),
            // "Cancel" for a frame is clear, "Done" for a black box is not
            Edit::Tool(None) => !self.is_cutting(),
            _ => false,
        }
    }

    /// Applies the open frame.
    pub fn apply(&mut self) -> document::Result<()> {
        self.finish();
        let n = self.selected;
        if let (Some((cut, f)), Some(p)) = (self.tool, self.session.data.pages.get_mut(n)) {
            if cut {
                p.steps.crop = (f != [0.0, 0.0, 1.0, 1.0]).then_some(f);
                self.tool = None;
            } else {
                // The tool stays open for the next place
                if p.steps.redact.is_empty() {
                    p.steps.mask_angle = p.steps.angle;
                }
                p.steps.redact.push(f);
                // Never keep a frame without this mask on screen while rendering its replacement.
                self.shown = None;
                self.before = None;
                self.original = false;
                self.tool = Some((false, moved(f, (0, 0), 0.0, f[3] - f[1] + 0.02)));
            }
            self.placed = false;
            self.dirty = true;
            self.session.data.exported = false;
        }
        self.flush()
    }

    pub fn open_frame(&mut self, cut: bool) {
        let crop = self.page().and_then(|p| p.steps.crop);
        self.tool = Some(if cut {
            (true, crop.unwrap_or([0.0, 0.0, 1.0, 1.0]))
        } else {
            (false, [0.3, 0.4, 0.7, 0.46])
        });
        // The first black box already covers something, so it counts as placed
        self.placed = !cut;
    }

    pub fn confirm(&mut self, c: &Ctx) -> document::Result<()> {
        let r = self.apply();
        self.refresh(c);
        r
    }

    pub fn discard_frame(&mut self, c: &Ctx) {
        self.tool = None;
        self.refresh(c);
    }

    pub fn scan_started(&mut self) {
        self.watched = self.page().map(|p| p.id.clone());
    }

    /// Everything needed to read the pages outside of the window's thread. Nothing leaves the window uncorrected only
    /// because it was fast.
    pub fn pages(&self) -> PageSet {
        let mut pages = self.session.data.pages.clone();
        for p in &mut pages {
            if let Some(wish) = self.examining.get(&p.id) {
                correct_page(p, self.examine(&p.id, *wish, p.dpi));
            }
        }
        PageSet {
            store: self.store.clone(),
            session: self.session.id(),
            pages,
        }
    }

    fn examine(&self, page: &str, wish: Wish, dpi: u32) -> Found {
        wish.examine(&self.session.original(page).ok()?, dpi)
    }

    /// Takes over the result for a new page. Without effect if the page was finished in another way before.
    fn examined(&mut self, page: &str, found: Found) {
        if self.examining.remove(page).is_some()
            && let Some(p) = self.session.data.pages.iter_mut().find(|p| p.id == page)
        {
            self.dirty |= correct_page(p, found);
        }
    }

    /// Does what is left to do for new pages now. Without this, a change by the user would meet a page that is corrected
    /// a moment later.
    fn finish(&mut self) {
        let left: Vec<(String, u32)> = self
            .session
            .data
            .pages
            .iter()
            .filter(|p| self.examining.contains_key(&p.id))
            .map(|p| (p.id.clone(), p.dpi))
            .collect();
        for (id, dpi) in left {
            let found = self.examining.get(&id).and_then(|w| self.examine(&id, *w, dpi));
            self.examined(&id, found);
        }
    }

    pub fn stop_timer(&mut self) {
        self.countdown = None;
        self.timer = None;
        self.tick_id = ticket();
    }

    pub fn flush(&mut self) -> document::Result<()> {
        self.finish();
        self.write()
    }

    /// Stores the changes so far. New pages that are still being examined follow with their own result.
    pub fn write(&mut self) -> document::Result<()> {
        if self.dirty {
            self.session.touch()?;
            self.dirty = false;
        }
        Ok(())
    }

    pub fn insert_scan(&mut self, target: &Target, jpeg: &[u8]) -> document::Result<usize> {
        if target.session.as_deref() != Some(self.session.id().as_str()) {
            return Err(document::Error::NotFound);
        }
        let at = if target.purpose == Purpose::Replace {
            self.session
                .data
                .pages
                .iter()
                .position(|p| Some(&p.id) == target.page.as_ref())
                .ok_or(document::Error::NotFound)?
        } else {
            self.session.data.pages.len()
        };
        let page = self.session.insert(at, jpeg, target.dpi, target.page.as_deref())?;
        if let Some(old) = &target.page {
            self.thumbs.remove(old);
            self.examining.remove(old);
        }
        self.examining.insert(page.id, target.wish);
        self.dirty = false;
        Ok(at)
    }

    pub fn add(&mut self, scan: &Scan, target: &Target, can_continue: bool, c: &Ctx) -> document::Result<()> {
        // Whoever has gone to another page or opened a frame meanwhile is not disturbed
        let watching = self.tool.is_none() && self.page().map(|p| &p.id) == self.watched.as_ref();
        let at = self.insert_scan(target, &scan.jpeg)?;
        let at = at.min(self.session.data.pages.len().saturating_sub(1));
        if watching {
            self.selected = at;
            self.original = false;
        }
        if let Some(p) = self.session.data.pages.get(at) {
            let (store, session, instance) = (self.store.clone(), self.session.id(), self.instance);
            let (id, dpi, wish) = (p.id.clone(), p.dpi, target.wish);
            c.spawn_background(move |_| {
                careful(Msg::Edit(Edit::Examined(instance, id.clone(), None, None)), || {
                    let look = store.original(&session, &id).ok().and_then(|j| wish.look(&j, dpi));
                    let (found, base) = look.map(|(f, b)| (f, Arc::new(b))).unzip();
                    Msg::Edit(Edit::Examined(instance, id, found, base))
                })
            });
        }
        if self.hands_free && can_continue && target.purpose != Purpose::Replace {
            self.tick_id = ticket();
            self.countdown = Some(PAUSE);
            self.timer = Some(c.set_timeout(Duration::from_secs(1), Msg::Tick(self.tick_id)));
        }
        self.refresh(c);
        Ok(())
    }

    /// Counts down. `true` when the next scan is due.
    pub fn tick(&mut self, c: &Ctx) -> bool {
        match self.countdown {
            Some(n) if n > 1 => {
                self.countdown = Some(n - 1);
                self.timer = Some(c.set_timeout(Duration::from_secs(1), Msg::Tick(self.tick_id)));
                false
            }
            Some(_) => {
                self.countdown = None;
                true
            }
            None => false,
        }
    }

    /// Renders the preview and missing thumbnails in the background.
    pub fn refresh(&mut self, c: &Ctx) {
        self.generation += 1;
        self.preview_failed = false;
        if self.running {
            return;
        }
        let Some(mut p) = self.page().cloned() else {
            self.shown = None;
            self.before = None;
            self.base = None;
            return;
        };
        // Follows as soon as the page is straight, otherwise it would jump
        if self.examining.contains_key(&p.id) {
            return;
        }
        if self.original {
            // Quarter turns stay, otherwise the comparison would be hard to read.
            p.steps = Steps {
                turns: p.steps.turns,
                ..Steps::default()
            };
        }
        self.running = true;
        let base = self.base_of(&p.id);
        let instance = self.instance;
        let (generation, store, session, crop) = (
            self.generation,
            self.store.clone(),
            self.session.id(),
            self.tool.is_none(),
        );
        c.spawn_background(move |_| {
            let work = || -> document::Result<Preview> {
                let base = match base {
                    Some(b) => b,
                    None => Arc::new(imaging::decode_reduced(
                        &store.original(&session, &p.id)?,
                        correct::REDUCED,
                    )?),
                };
                let i = imaging::render(hidden((*base).clone(), &p), &p.steps, crop);
                let size = i.dimensions();
                let jpeg = imaging::encode_jpeg(&image::DynamicImage::ImageRgb8(i), 88)?;
                Ok(Preview { base, jpeg, size })
            };
            let r = careful(document_broken(), work);
            Msg::Edit(Edit::Previewed(instance, generation, p.id, r.ok()))
        });
    }

    fn thumbnails(&mut self, c: &Ctx) {
        if self.loading_thumb || self.running {
            return;
        }
        // One after the other, the page on the screen comes first
        let Some(p) = self
            .session
            .data
            .pages
            .iter()
            .find(|p| !self.examining.contains_key(&p.id) && self.thumbs.get(&p.id).is_none_or(|t| t.0 != p.steps))
            .cloned()
        else {
            return;
        };
        self.loading_thumb = true;
        let base = self.base_of(&p.id);
        let (store, session, instance) = (self.store.clone(), self.session.id(), self.instance);
        c.spawn_background(move |_| {
            let jpeg = careful(document_broken(), || match base {
                Some(base) => thumbnail(imaging::reduced(&base, 480), &p),
                None => store
                    .original(&session, &p.id)
                    .and_then(|o| thumbnail(imaging::decode_reduced(&o, 480)?, &p)),
            });
            Msg::Edit(Edit::Thumb(instance, p.id, p.steps, jpeg.unwrap_or_default()))
        });
    }

    fn save_soon(&mut self, c: &Ctx) {
        self.dirty = true;
        self.session.data.exported = false;
        self.saver = Some(c.set_timeout(Duration::from_millis(700), Msg::Save));
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        if let Err(e) = self.flush() {
            config::log(&format!("closing editor: {e}"))
        }
    }
}

/// `true` if the page is different now. Steps that are already there stay.
fn correct_page(p: &mut Page, found: Found) -> bool {
    let Some((findings, steps)) = found else { return false };
    (p.skew, p.blank) = (findings.angle, findings.blank);
    if p.steps.is_original() {
        p.steps = steps;
    }
    true
}

/// One white pixel as PNG
const EMPTY: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8,
    0, 0, 0, 0, 0x3a, 0x7e, 0x9b, 0x55, 0, 0, 0, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0x0f, 0, 1, 1,
    1, 0, 0x1b, 0xb6, 0xee, 0x56, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// Around black areas the preview shows the same paper as the finished page
fn hidden(mut small: image::RgbImage, p: &Page) -> image::RgbImage {
    imaging::hide_reduced(&mut small, &p.steps, (p.width, p.height));
    small
}

fn thumbnail(small: image::RgbImage, p: &Page) -> document::Result<Vec<u8>> {
    let i = imaging::shrink(imaging::render(hidden(small, p), &p.steps, true), 200);
    imaging::encode_jpeg(&image::DynamicImage::ImageRgb8(i), 80)
}

/// Small picture of the first page for the list of scans
pub fn cover(store: &Store, session: &str, p: &Page) -> document::Result<Vec<u8>> {
    thumbnail(imaging::decode_reduced(&store.original(session, &p.id)?, 480)?, p)
}

/// Picture of the sheet as it will be printed, small enough for the screen
pub fn sheet_preview(set: &PageSet, sheet: (u32, u32), dpi: u32) -> document::Result<image::RgbImage> {
    let p = set.pages.first().ok_or(document::Error::NotFound)?;
    let full = set.original(p)?;
    let (w, _) = imaging::size(&full)?;
    let small = imaging::decode_reduced(&full, 1000)?;
    let real = (f64::from(p.dpi) * f64::from(small.width()) / f64::from(w.max(1)))
        .round()
        .max(1.0) as u32;
    let i = imaging::render(hidden(small, p), &p.steps, true);
    let i = if i.width() > i.height() {
        image::imageops::rotate90(&i)
    } else {
        i
    };
    Ok(imaging::compose(sheet, &[(i, real)], dpi))
}

#[derive(Clone)]
pub struct PageSet {
    store: Store,
    pub session: String,
    pub pages: Vec<Page>,
}

impl PageSet {
    pub fn original(&self, p: &Page) -> document::Result<Vec<u8>> {
        self.store.original(&self.session, &p.id)
    }
    pub fn finished(&self, p: &Page) -> document::Result<image::RgbImage> {
        finished(&self.original(p)?, &p.steps)
    }
}

/// Size of the finished page, with the name of the paper if there is one
fn measure(p: &Page) -> String {
    let (mut w, mut h) = (p.width as f32, p.height as f32);
    if p.steps.turns % 2 == 1 {
        (w, h) = (h, w);
    }
    let room = 2.0 * p.steps.margin * w.max(h);
    let [l, t, r, b] = p.steps.crop.unwrap_or([0.0, 0.0, 1.0, 1.0]);
    let inch = |v: f32| f64::from(v) / f64::from(p.dpi.max(1));
    let (w, h) = (inch((r - l) * (w + room)), inch((b - t) * (h + room)));
    let known = [
        ("A4", 210.0, 297.0),
        ("A5", 148.0, 210.0),
        ("A6", 105.0, 148.0),
        ("Letter", 215.9, 279.4),
        ("Legal", 215.9, 355.6),
    ]
    .iter()
    .find(|(_, a, b)| {
        let near = |x: f64, y: f64| (x * 25.4 - y).abs() < 3.5;
        (near(w, *a) && near(h, *b)) || (near(w, *b) && near(h, *a))
    });
    let size = if format::letter_paper() {
        format!("{} \u{d7} {} in", format::decimal(w), format::decimal(h))
    } else {
        format!("{:.0} \u{d7} {:.0} mm", w * 25.4, h * 25.4)
    };
    known.map_or(size.clone(), |k| format!("{} \u{b7} {size}", k.0))
}

fn moved(f: Frame, g: Grip, dx: f32, dy: f32) -> Frame {
    let [l, t, r, b] = f;
    if g == (0, 0) {
        let (dx, dy) = (dx.clamp(-l, 1.0 - r), dy.clamp(-t, 1.0 - b));
        return [l + dx, t + dy, r + dx, b + dy];
    }
    [
        if g.0 < 0 {
            (l + dx).clamp(0.0, (r - MIN).max(0.0))
        } else {
            l
        },
        if g.1 < 0 {
            (t + dy).clamp(0.0, (b - MIN).max(0.0))
        } else {
            t
        },
        if g.0 > 0 {
            (r + dx).clamp((l + MIN).min(1.0), 1.0)
        } else {
            r
        },
        if g.1 > 0 {
            (b + dy).clamp((t + MIN).min(1.0), 1.0)
        } else {
            b
        },
    ]
}

impl Main {
    pub(super) fn edit(&mut self, edit: Edit, c: &Ctx) {
        let area = self.preview_area();
        if matches!(
            edit,
            Edit::Remove
                | Edit::Reorder(_)
                | Edit::Name(_)
                | Edit::Undo
                | Edit::Change(_)
                | Edit::Correct(..)
                | Edit::ToAll
                | Edit::Apply
        ) {
            self.invalidate_print();
        }
        let Some(e) = &mut self.editor else { return };
        let mut problem = None;
        if matches!(
            edit,
            Edit::Remove
                | Edit::Change(_)
                | Edit::Correct(..)
                | Edit::ToAll
                | Edit::Tool(Some(_))
                | Edit::Apply
                | Edit::Original(_)
        ) {
            e.finish();
        }
        match edit {
            Edit::Name(n) => {
                if e.session.data.name != n {
                    e.session.data.name = n;
                    e.save_soon(c);
                }
            }
            Edit::Select(n) => {
                if n != e.selected && n < e.session.data.pages.len() {
                    e.selected = n;
                    e.tool = None;
                    e.original = false;
                    e.refresh(c);
                }
            }
            Edit::Reorder(order) => {
                let old = e.session.data.pages.clone();
                let new: Vec<Page> = order.iter().filter_map(|n| old.get(*n).cloned()).collect();
                if new.len() == old.len()
                    && new != old
                    && order.iter().collect::<std::collections::HashSet<_>>().len() == old.len()
                {
                    let id = e.page().map(|p| p.id.clone());
                    e.selected = new.iter().position(|p| Some(&p.id) == id.as_ref()).unwrap_or(0);
                    e.session.data.pages = new;
                    e.dirty = true;
                    e.session.data.exported = false;
                    problem = e.flush().err();
                }
            }
            Edit::Remove => {
                if let Some(id) = e.page().map(|p| p.id.clone()) {
                    e.tool = None;
                    match e.session.remove(&id) {
                        Ok(gone) => {
                            e.thumbs.remove(&id);
                            e.undo = gone;
                            e.original = false;
                            e.dirty = false;
                            e.selected = e.selected.min(e.session.data.pages.len().saturating_sub(1));
                            e.refresh(c);
                            self.say(InfoBarSeverity::Informational, t("page-removed"), Some(Action::Undo));
                            return;
                        }
                        Err(x) => problem = Some(x),
                    }
                }
            }
            Edit::Undo => {
                if let Some((at, page)) = e.undo.clone() {
                    problem = e.session.restore(at, page).err();
                    if problem.is_none() {
                        e.undo = None;
                        e.original = false;
                        e.selected = at.min(e.session.data.pages.len().saturating_sub(1));
                        e.refresh(c);
                    }
                }
            }
            Edit::Change(change) => {
                let n = e.selected;
                if let Some(p) = e.session.data.pages.get_mut(n) {
                    let old = p.steps.clone();
                    change(&mut p.steps);
                    if p.steps != old {
                        e.session.data.exported = false;
                        e.save_soon(c);
                        e.refresh(c);
                    }
                }
            }
            Edit::ToAll => {
                if let Some(s) = e.page().map(|p| p.steps.clone()) {
                    for p in &mut e.session.data.pages {
                        p.steps.clean = s.clean;
                        p.steps.brightness = s.brightness;
                        p.steps.contrast = s.contrast;
                        p.steps.mode = s.mode;
                    }
                    e.dirty = true;
                    e.session.data.exported = false;
                    problem = e.flush().err();
                    e.refresh(c);
                }
            }
            Edit::Tool(tool) => {
                e.original = false;
                e.zoom = 1.0;
                match tool {
                    Some(cut) => e.open_frame(cut),
                    None => e.tool = None,
                }
                e.refresh(c);
            }
            Edit::Apply => {
                if !e.preview_ready() {
                    return;
                }
                problem = e.confirm(c).err();
            }
            Edit::Press(g, i) => {
                if let (Some(true), Some((_, f))) = (i.capture_succeeded, e.tool) {
                    e.drag = Some((g, i.window_x, i.window_y, f));
                    e.placed |= !e.is_cutting();
                }
            }
            Edit::Drag(i) => {
                let size = e.shown.as_ref().map_or((1, 1), |s| s.size);
                if let (Some((g, x, y, f)), Some(tool)) = (e.drag, &mut e.tool) {
                    let (w, h) = fit(size, area);
                    let new = moved(f, g, ((i.window_x - x) / w) as f32, ((i.window_y - y) / h) as f32);
                    e.placed |= new != tool.1;
                    tool.1 = new;
                }
            }
            Edit::Release => e.drag = None,
            Edit::Nudge(g, x, y) => {
                if let Some(tool) = &mut e.tool {
                    tool.1 = moved(tool.1, g, x, y);
                    e.placed = true;
                }
            }
            Edit::HandsFree(on) => {
                e.hands_free = on;
                if !on {
                    e.stop_timer();
                }
            }
            Edit::Original(on) => {
                if e.original != on {
                    e.original = on;
                    if !on && e.page().is_some_and(|p| !p.steps.redact.is_empty()) {
                        e.shown = None;
                        e.before = None;
                    }
                    e.refresh(c);
                }
            }
            Edit::Zoom(z) => e.zoom = z.clamp(1.0, 4.0),
            Edit::Correct(what) => {
                // The picture of another page may still be loaded
                let base = e.page().and_then(|p| e.base_of(&p.id));
                let on = matches!(what, Switch::Straighten(true) | Switch::Crop(true));
                let n = e.selected;
                let Some(p) = e.session.data.pages.get_mut(n).filter(|_| !on || base.is_some()) else {
                    return;
                };
                let old = p.steps.clone();
                let done = correct::switch(p, what, base.as_deref());
                if !done && what == Switch::Crop(true) {
                    self.say(InfoBarSeverity::Informational, t("auto-none"), None);
                } else if p.steps != old {
                    e.original = false;
                    e.save_soon(c);
                    e.refresh(c);
                }
            }
            Edit::Opened => e.before = None,
            Edit::Previewed(instance, generation, id, preview) => {
                if e.instance != instance {
                    return;
                }
                e.running = false;
                if generation != e.generation || e.page().is_none_or(|p| p.id != id) {
                    e.refresh(c);
                    return;
                }
                match preview {
                    Some(p) => {
                        e.base = Some((id.clone(), p.base));
                        e.before = e.shown.take().filter(|s| s.page == id);
                        e.shown = Some(Shown {
                            page: id,
                            picture: EncodedImage::new(p.jpeg),
                            size: p.size,
                            number: generation,
                        });
                    }
                    None => {
                        e.shown = None;
                        e.before = None;
                        e.preview_failed = true;
                        problem = Some(document::Error::Image);
                    }
                }
                e.thumbnails(c);
            }
            Edit::Thumb(instance, id, steps, jpeg) => {
                if e.instance != instance {
                    return;
                }
                e.loading_thumb = false;
                if e.session.data.pages.iter().any(|p| p.id == id && p.steps == steps) {
                    let image = if jpeg.is_empty() {
                        EncodedImage::from_static(EMPTY)
                    } else {
                        EncodedImage::new(jpeg)
                    };
                    e.thumbs.insert(id, (steps, image));
                }
                e.thumbnails(c);
            }
            Edit::Examined(instance, id, found, base) => {
                if e.instance != instance {
                    return;
                }
                e.examined(&id, found);
                problem = e.write().err();
                if e.page().is_some_and(|p| p.id == id) {
                    e.base = base.map(|b| (id, b)).or(e.base.take());
                    e.refresh(c);
                } else {
                    e.thumbnails(c);
                }
            }
        }
        if let Some(x) = problem {
            self.fail(i18n::document_error(&x));
        }
    }

    /// Room for the preview between page strip and tools
    fn preview_area(&self) -> (f64, f64) {
        let notice = if self.notice.is_some() { 64.0 } else { 0.0 };
        (
            (self.size.width - 48.0 - STRIP - INSPECTOR - 48.0).max(120.0),
            (self.size.height - 48.0 - 57.0 - 24.0 - 76.0 - notice).max(120.0),
        )
    }

    pub(super) fn scan_options(&self, k: &ViewContext<Self>) -> [View; 3] {
        const DPI: [u32; 4] = [200, 300, 600, 1200];
        let s = &self.settings;
        let profiles = [Profile::Document, Profile::Photo, Profile::Receipt];
        [
            choice(
                t("profile"),
                vec![
                    t("profile-document").into(),
                    t("profile-photo").into(),
                    t("profile-receipt").into(),
                ],
                profiles.iter().position(|p| *p == s.profile),
                k.callback(move |n: Option<usize>| {
                    let p = n.and_then(|n| profiles.get(n)).copied().unwrap_or_default();
                    Msg::Set(Box::new(move |s| s.profile = p))
                }),
            )
            .into(),
            choice(
                t("resolution"),
                DPI.iter().map(|d| format!("{d} dpi")).collect(),
                DPI.iter().position(|d| *d == s.dpi),
                k.callback(|n: Option<usize>| {
                    let d = n.and_then(|n| DPI.get(n)).copied().unwrap_or(300);
                    Msg::Set(Box::new(move |s| s.dpi = d))
                }),
            )
            .into(),
            choice(
                t("colour-mode"),
                vec![t("mode-colour").into(), t("mode-grey").into()],
                Some(usize::from(!s.colour)),
                k.callback(|n: Option<usize>| Msg::Set(Box::new(move |s| s.colour = n != Some(1)))),
            )
            .into(),
        ]
    }

    /// The options of the next scan in one line
    fn scan_summary(&self) -> String {
        let s = &self.settings;
        format!(
            "{} \u{b7} {} dpi \u{b7} {}",
            t(match s.profile {
                Profile::Document => "profile-document",
                Profile::Photo => "profile-photo",
                Profile::Receipt => "profile-receipt",
            }),
            s.dpi,
            t(if s.colour { "mode-colour" } else { "mode-grey" })
        )
    }

    /// Scan button or progress with a way to stop
    pub(super) fn scan_button(&self, label: &str, message: impl Fn() -> Msg + 'static, k: &ViewContext<Self>) -> View {
        match &self.scanning {
            Some((_, phase)) => row((
                ProgressRing::new().is_active(true).width(20.0).height(20.0),
                text(match phase {
                    Phase::Waiting => t("phase-waiting"),
                    Phase::Scanning => t("phase-scanning"),
                    Phase::Checking => t("phase-checking"),
                })
                .vertical_alignment(VerticalAlignment::Center),
                Button::new()
                    .content(t("cancel"))
                    .on_click(k.callback(|()| Msg::CancelScan)),
            ))
            .into(),
            None => button("\u{e8fe}", label)
                .style(ButtonStyle::Accent)
                .min_width(140.0)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .is_enabled(self.job.is_none())
                .on_click(k.callback(move |()| message()))
                .into(),
        }
    }

    pub(super) fn sessions_page(&self, k: &ViewContext<Self>) -> View {
        let mut v: Vec<View> = vec![
            title(t("tab-scan")).into(),
            surface(
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .column_spacing(16.0)
                    .margin(16.0)
                    .children((
                        StackPanel::new().spacing(10.0).children((
                            row(self.scan_options(k).into_iter().collect::<Vec<_>>()),
                            faint(t("scan-hint")),
                        )),
                        Border::new()
                            .vertical_alignment(VerticalAlignment::Top)
                            .grid_column(1)
                            .content(self.scan_button(t("scan"), || Msg::New, k)),
                    )),
            )
            .into(),
            section(t("sessions"), Border::new()),
        ];
        if self.sessions.is_empty() {
            v.push(faint(t("sessions-none")).into());
        } else {
            let columns = (self.page_width() / 230.0).floor().clamp(2.0, 4.0) as usize;
            let most = self.covers.most();
            v.push(self.session_grid(columns, most, 136.0, k));
            if self.sessions.len() > most {
                v.push(
                    Button::new()
                        .content(t("sessions-more"))
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .on_click(k.callback(|()| Msg::Cover(sessions::Cover::More)))
                        .into(),
                );
            }
        }
        page(self.page_width(), v)
    }

    pub(super) fn editor_page(&self, e: &Editor, k: &ViewContext<Self>) -> View {
        let count = e.session.data.pages.len();
        let page = e.page().is_some() && e.tool.is_none();
        let free = self.scanning.is_none() && self.unsaved.is_none();
        let labels = self.size.width >= 1240.0;
        let command = |glyph: &str, label: &str, on: bool, message: fn() -> Msg| -> View {
            let b = Button::new()
                .style(ButtonStyle::Subtle)
                .automation_name(label)
                .is_enabled(on)
                .on_click(k.callback(move |()| message()));
            if labels {
                b.content(labelled(glyph, label)).into()
            } else {
                b.content(icon(glyph)).tooltip(label)
            }
        };
        let head = Border::new()
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
            .content(
                Grid::new()
                    .columns([
                        GridLength::Auto,
                        GridLength::Pixel(if labels { 210.0 } else { 180.0 }),
                        GridLength::STAR,
                        GridLength::Auto,
                    ])
                    .column_spacing(10.0)
                    .height(56.0)
                    .margin(Thickness::new(10.0, 0.0, 16.0, 0.0))
                    .children((
                        Button::new()
                            .style(ButtonStyle::Subtle)
                            .automation_name(t("back"))
                            .content(icon("\u{e72b}"))
                            .vertical_alignment(VerticalAlignment::Center)
                            .is_enabled(self.scanning.is_none())
                            .on_click(k.callback(|()| Msg::CloseSession)),
                        TextBox::new()
                            .automation_name(t("session-name"))
                            .placeholder_text(t("session-name"))
                            .vertical_alignment(VerticalAlignment::Center)
                            .text(&e.session.data.name)
                            .on_text_changed(k.callback(|n: std::rc::Rc<str>| Msg::Edit(Edit::Name(n.to_string()))))
                            .grid_column(1),
                        row((
                            command("\u{e7a8}", t("crop"), page, || Msg::Edit(Edit::Tool(Some(true)))),
                            command("\u{e7ad}", t("rotate"), page, || {
                                Msg::Edit(Edit::Change(Box::new(turn)))
                            }),
                            command("\u{ee56}", t("redact"), page, || Msg::Edit(Edit::Tool(Some(false)))),
                            command("\u{e8ee}", t("rescan"), page && free && self.job.is_none(), || {
                                Msg::Scan(Purpose::Replace)
                            }),
                            command("\u{e74d}", t("delete"), page && free, || Msg::Edit(Edit::Remove)),
                        ))
                        .spacing(2.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(2),
                        button("\u{e74e}", t("save-pdf"))
                            .style(ButtonStyle::Accent)
                            .vertical_alignment(VerticalAlignment::Center)
                            .is_enabled(count > 0 && !e.session.data.needs_review && free)
                            .on_click(k.callback(|()| Msg::OpenExport))
                            .grid_column(3),
                    )),
            );
        let ids: Vec<Key> = e.session.data.pages.iter().map(|p| Key::from(p.id.as_str())).collect();
        // The entries of a `ListView` cannot have a name for screen readers, those of a `GridView` can
        let strip = GridView::new()
            .automation_name(t("page-strip"))
            .margin(Thickness::new(4.0, 6.0, 0.0, 0.0))
            .can_reorder_items(true)
            .can_drag_items(true)
            .allow_drop(true)
            .selected_index((count > 0).then_some(e.selected))
            .on_selection_changed(k.callback(move |n: Option<usize>| Msg::Edit(Edit::Select(n.unwrap_or(usize::MAX)))))
            .on_reordered(k.callback(move |keys: Vec<Key>| {
                Msg::Edit(Edit::Reorder(
                    keys.iter().filter_map(|x| ids.iter().position(|i| i == x)).collect(),
                ))
            }))
            .keyed_items(e.session.data.pages.iter().enumerate().map(|(n, p)| {
                let number = (n + 1).to_string();
                let mut parts: Vec<View> = Vec::new();
                if let Some((_, i)) = e.thumbs.get(&p.id).filter(|(steps, _)| steps == &p.steps) {
                    parts.push(
                        Border::new()
                            .border_brush(Color::argb(90, 128, 128, 128))
                            .border_thickness(1.0)
                            .horizontal_alignment(HorizontalAlignment::Center)
                            .content(
                                Image::new()
                                    .source_data(i.clone())
                                    .max_width(80.0)
                                    .max_height(106.0)
                                    .stretch(Stretch::Uniform),
                            )
                            .into(),
                    );
                }
                let mut name = tf("page", &[("n", &number)]);
                let mut label = number;
                if p.blank {
                    for s in [&mut name, &mut label] {
                        s.push_str(" \u{b7} ");
                        s.push_str(t("page-blank"));
                    }
                }
                parts.push(faint(label).horizontal_alignment(HorizontalAlignment::Center).into());
                // All entries are as high as the first one, so each has room for the largest picture
                keyed(
                    p.id.as_str(),
                    GridViewItem::new().automation_name(name).content(
                        StackPanel::new()
                            .spacing(2.0)
                            .width(STRIP - 28.0)
                            .height(132.0)
                            .vertical_alignment(VerticalAlignment::Bottom)
                            .children(parts),
                    ),
                )
            }));
        let mut middle: Vec<View> = vec![self.preview(e, k)];
        if page {
            middle.push(self.viewer_bar(e, k));
        }
        Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            .columns([GridLength::Pixel(STRIP), GridLength::STAR, GridLength::Pixel(INSPECTOR)])
            .children((
                head.grid_column_span(3),
                strip.grid_row(1),
                Grid::new()
                    .background(Color::argb(30, 0, 0, 0))
                    .children(middle)
                    .grid_row(1)
                    .grid_column(1),
                Grid::new()
                    .rows([GridLength::STAR, GridLength::Auto])
                    .children((
                        ScrollViewer::new().content(self.tools(e, k)),
                        self.next_scan(e, k).grid_row(1),
                    ))
                    .grid_row(1)
                    .grid_column(2),
            ))
            .into()
    }

    /// Zoom and comparison with the unchanged scan
    fn viewer_bar(&self, e: &Editor, k: &ViewContext<Self>) -> View {
        let zoom = e.zoom;
        let step = |glyph: &str, name: &str, to: f64, on: bool| {
            Button::new()
                .style(ButtonStyle::Subtle)
                .automation_name(name)
                .content(icon(glyph))
                .is_enabled(on)
                .on_click(k.callback(move |()| Msg::Edit(Edit::Zoom(to))))
        };
        Border::new()
            .background(ThemeBrush::SolidBackground)
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(1.0)
            .corner_radius(8.0)
            .padding(4.0)
            .margin(Thickness::new(0.0, 0.0, 0.0, 14.0))
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Bottom)
            .content(
                row((
                    step("\u{e738}", t("zoom-out"), zoom / 1.25, zoom > 1.0),
                    text(format::percent((zoom * 100.0).round() as u32))
                        .font_size(12.0)
                        .width(44.0)
                        .vertical_alignment(VerticalAlignment::Center),
                    step("\u{e710}", t("zoom-in"), zoom * 1.25, zoom < 4.0),
                    ToggleButton::new()
                        .automation_name(t("original"))
                        .is_checked(e.original)
                        .content(labelled("\u{e7b3}", t("original")))
                        .on_is_checked_changed(
                            k.callback(|on: Option<bool>| Msg::Edit(Edit::Original(on == Some(true)))),
                        ),
                ))
                .spacing(4.0),
            )
            .into()
    }

    /// Always visible: the way to the next page
    fn next_scan(&self, e: &Editor, k: &ViewContext<Self>) -> Border {
        let mut v: Vec<View> = vec![
            Button::new()
                .style(ButtonStyle::Subtle)
                .automation_name(format!("{}: {}", t("next-page"), self.scan_summary()))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .is_enabled(self.scanning.is_none())
                .content(Grid::new().columns([GridLength::STAR, GridLength::Auto]).children((
                    one_line(self.scan_summary()).font_size(12.0),
                    sized_icon("\u{e70d}", 10.0).grid_column(1),
                )))
                .flyout_with(Flyout::rich(
                    StackPanel::new()
                        .spacing(8.0)
                        .children(self.scan_options(k).into_iter().collect::<Vec<_>>()),
                )),
            CheckBox::new()
                .content(text(t("hands-free")).width(230.0))
                .is_checked(e.hands_free)
                .on_is_checked_changed(k.callback(|on: Option<bool>| Msg::Edit(Edit::HandsFree(on == Some(true)))))
                .into(),
        ];
        if let Some(n) = e.countdown {
            v.push(
                row((
                    text(tf("next-in", &[("n", &n.to_string())])).vertical_alignment(VerticalAlignment::Center),
                    Button::new()
                        .content(t("stop"))
                        .on_click(k.callback(|()| Msg::CancelScan)),
                ))
                .into(),
            );
        }
        v.push(self.scan_button(t("scan-next"), || Msg::Scan(Purpose::NewPage), k));
        Border::new()
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
            .padding(Thickness::new(16.0, 10.0, 16.0, 16.0))
            .content(StackPanel::new().spacing(8.0).children(v))
    }

    fn preview(&self, e: &Editor, k: &ViewContext<Self>) -> View {
        let Some(shown) = e.shown.as_ref().filter(|s| e.page().is_some_and(|p| p.id == s.page)) else {
            let hint = if e.session.data.pages.is_empty() {
                t("no-pages")
            } else if e.preview_failed {
                t("error-image")
            } else {
                t("loading")
            };
            return text(hint)
                .opacity(0.7)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .into();
        };
        let (w, h) = fit(shown.size, self.preview_area());
        let (w, h) = (w * e.zoom, h * e.zoom);
        let mut parts: Vec<KeyedView> = e
            .before
            .iter()
            .chain([shown])
            .map(|s| {
                keyed(
                    s.number,
                    Image::new()
                        .automation_name(tf("page", &[("n", &(e.selected + 1).to_string())]))
                        .source_data(s.picture.clone())
                        .width(w)
                        .height(h)
                        .stretch(Stretch::Fill)
                        .on_opened(k.callback(|()| Msg::Edit(Edit::Opened))),
                )
            })
            .collect();
        if let Some((cut, f)) = e.tool
            && e.preview_ready()
        {
            parts.push(keyed(
                "frame",
                Canvas::new().width(w).height(h).children(frame_views(cut, f, w, h, k)),
            ));
        }
        let sheet = Grid::new()
            .width(w)
            .height(h)
            .margin(Thickness::new(24.0, 24.0, 24.0, 76.0))
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .keyed_children(parts);
        ScrollViewer::new()
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(sheet)
            .into()
    }

    fn tools(&self, e: &Editor, k: &ViewContext<Self>) -> View {
        let change = |f: fn(&mut Steps)| k.callback(move |()| Msg::Edit(Edit::Change(Box::new(f))));
        let mut v: Vec<View> = Vec::new();
        if e.session.data.needs_review {
            if e.session.missing > 0 {
                v.push(text(tf("pages-missing", &[("n", &e.session.missing.to_string())])).into());
            }
            v.push(text(t("review-warning")).into());
            v.push(
                Button::new()
                    .content(t("review-confirm"))
                    .on_click(k.callback(|()| Msg::Reviewed))
                    .into(),
            );
        }
        if let Some((cut, _)) = e.tool {
            v.extend([
                text(if cut { t("crop-hint") } else { t("redact-hint") }).into(),
                row((
                    button("\u{e8fb}", if cut { t("apply") } else { t("redact-here") })
                        .style(ButtonStyle::Accent)
                        .is_enabled(e.preview_ready())
                        .on_click(k.callback(|()| Msg::Edit(Edit::Apply))),
                    Button::new()
                        .content(if cut { t("cancel") } else { t("done") })
                        .on_click(k.callback(|()| Msg::Edit(Edit::Tool(None)))),
                ))
                .into(),
            ]);
        } else if let Some(p) = e.page() {
            let s = &p.steps;
            let slider = |label: &str, value: f64, range: f64, step: f64, set: fn(&mut Steps, f64)| -> View {
                Slider::new()
                    .automation_name(label)
                    .header(if step < 1.0 {
                        format!("{label}: {}", format::decimal(value))
                    } else {
                        format!("{label}: {value}")
                    })
                    .minimum(-range)
                    .maximum(range)
                    .step_frequency(step)
                    .value(value)
                    .on_value_changed(k.callback(move |v: f64| Msg::Edit(Edit::Change(Box::new(move |s| set(s, v))))))
                    .into()
            };
            let modes = [
                (Mode::Colour, t("mode-colour")),
                (Mode::Grey, t("mode-grey")),
                (Mode::BlackWhite, t("mode-bw")),
            ];
            let locked = !s.redact.is_empty();
            let already = s.angle == 0.0 && p.skew == 0.0;
            // Switching something on needs the picture of this page
            let loaded = e.base_of(&p.id).is_some();
            v.push(section(t("auto-corrected"), Border::new()));
            v.push(
                group(vec![
                    line(
                        "\u{e7ad}",
                        t("auto-straighten"),
                        &if s.angle != 0.0 {
                            tf("auto-turned", &[("n", &format::decimal(f64::from(s.angle.abs())))])
                        } else if already {
                            t("auto-already").to_owned()
                        } else {
                            t("off").to_owned()
                        },
                        small_switch(
                            t("auto-straighten"),
                            s.angle != 0.0 || already,
                            k.callback(|on: bool| Msg::Edit(Edit::Correct(Switch::Straighten(on)))),
                        )
                        .is_enabled(!locked && !already && (loaded || s.angle != 0.0)),
                    ),
                    line(
                        "\u{e9a6}",
                        t("auto-crop"),
                        &measure(p),
                        small_switch(
                            t("auto-crop"),
                            s.crop.is_some(),
                            k.callback(|on: bool| Msg::Edit(Edit::Correct(Switch::Crop(on)))),
                        )
                        .is_enabled(!locked && (loaded || s.crop.is_some())),
                    ),
                ])
                .into(),
            );
            v.push(if locked {
                faint(t("angle-locked")).into()
            } else {
                slider(
                    t("straighten"),
                    (f64::from(s.angle) * 10.0).round() / 10.0,
                    // Leaves room around what the automatic correction has found
                    if s.angle.abs() > 14.0 { 45.0 } else { 15.0 },
                    0.1,
                    |s, v| {
                        // Ignore the rounding of the display
                        if s.redact.is_empty() && (f64::from(s.angle) - v).abs() > 0.051 {
                            s.angle = v as f32;
                        }
                    },
                )
            });
            v.push(section(t("image"), Border::new()));
            v.push(
                Grid::new()
                    .columns(vec![GridLength::STAR; modes.len()])
                    .column_spacing(4.0)
                    .children(
                        modes
                            .iter()
                            .enumerate()
                            .map(|(n, (mode, name))| {
                                let mode = *mode;
                                let on = s.mode == mode;
                                Button::new()
                                    .automation_name(format!("{name}: {}", t(if on { "on" } else { "off" })))
                                    .style(if on { ButtonStyle::Default } else { ButtonStyle::Subtle })
                                    .padding(Thickness::xy(4.0, 6.0))
                                    .horizontal_alignment(HorizontalAlignment::Stretch)
                                    .content(one_line(name).font_size(12.0))
                                    .on_click(
                                        k.callback(move |()| Msg::Edit(Edit::Change(Box::new(move |s| s.mode = mode)))),
                                    )
                                    .grid_column(n as i32)
                                    .into()
                            })
                            .collect::<Vec<View>>(),
                    )
                    .into(),
            );
            v.push(
                surface(line(
                    "\u{e793}",
                    t("clean"),
                    "",
                    small_switch(
                        t("clean"),
                        s.clean,
                        k.callback(|on: bool| Msg::Edit(Edit::Change(Box::new(move |s| s.clean = on)))),
                    ),
                ))
                .into(),
            );
            v.push(slider(t("brightness"), f64::from(s.brightness), 100.0, 1.0, |s, v| {
                s.brightness = v as i32
            }));
            v.push(slider(t("contrast"), f64::from(s.contrast), 100.0, 1.0, |s, v| {
                s.contrast = v as i32
            }));
            v.push(
                StackPanel::new()
                    .spacing(6.0)
                    .children((
                        Button::new()
                            .content(t("to-all"))
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .is_enabled(e.session.data.pages.len() > 1)
                            .on_click(k.callback(|()| Msg::Edit(Edit::ToAll))),
                        Button::new()
                            .content(t("reset"))
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .is_enabled(!s.is_original())
                            .on_click(change(|s| *s = Steps::default())),
                    ))
                    .into(),
            );
        }
        StackPanel::new()
            .spacing(10.0)
            .margin(Thickness::new(16.0, 8.0, 16.0, 16.0))
            .children(v)
            .into()
    }
}

/// A quarter turn takes the frames along.
fn turn(s: &mut Steps) {
    let turned = |[l, t, r, b]: Frame| [1.0 - b, l, 1.0 - t, r];
    s.turns = (s.turns % 4 + 1) % 4;
    s.crop = s.crop.map(turned);
    s.redact.iter_mut().for_each(|f| *f = turned(*f));
}

fn fit(size: (u32, u32), area: (f64, f64)) -> (f64, f64) {
    let (w, h) = (f64::from(size.0.max(1)), f64::from(size.1.max(1)));
    let k = (area.0 / w).min(area.1 / h);
    (w * k, h * k)
}

fn grip_name(g: Grip) -> &'static str {
    t(match g {
        (-1, -1) => "frame-top-left",
        (0, -1) => "frame-top",
        (1, -1) => "frame-top-right",
        (-1, 0) => "frame-left",
        (1, 0) => "frame-right",
        (-1, 1) => "frame-bottom-left",
        (0, 1) => "frame-bottom",
        (1, 1) => "frame-bottom-right",
        _ => "frame-move",
    })
}

/// Frame with grips for mouse, touch and arrow keys
fn frame_views(cut: bool, f: Frame, w: f64, h: f64, k: &ViewContext<Main>) -> Vec<View> {
    let [l, t0, r, b] = f.map(f64::from);
    let blue = Color::rgb(0, 95, 184);
    let grip = |g: Grip, name: &str| {
        let sender = k.sender();
        let keys = RoutedCallback::new(move |i: KeyEventInfo| {
            let d = if i.modifiers.contains(InputModifiers::SHIFT) {
                0.02
            } else {
                0.0025
            };
            let (x, y) = match i.key.0 {
                0x25 => (-d, 0.0),
                0x26 => (0.0, -d),
                0x27 => (d, 0.0),
                0x28 => (0.0, d),
                _ => return false,
            };
            let _ = sender.send(Msg::Edit(Edit::Nudge(g, x, y)));
            true
        });
        Border::new()
            .automation_name(name)
            .is_tab_stop(true)
            .capture_pointer_on_press(true)
            .pointer_cursor(match g {
                (0, 0) => InputSystemCursorShape::SizeAll,
                (0, _) => InputSystemCursorShape::SizeNorthSouth,
                (_, 0) => InputSystemCursorShape::SizeWestEast,
                (x, y) if x == y => InputSystemCursorShape::SizeNorthwestSoutheast,
                _ => InputSystemCursorShape::SizeNortheastSouthwest,
            })
            .on_pointer_pressed(k.callback(move |i| Msg::Edit(Edit::Press(g, i))))
            .on_pointer_moved(k.callback(|i| Msg::Edit(Edit::Drag(i))))
            .on_pointer_released(k.callback(|_| Msg::Edit(Edit::Release)))
            .on_pointer_capture_lost(k.callback(|()| Msg::Edit(Edit::Release)))
            .on_pointer_canceled(k.callback(|()| Msg::Edit(Edit::Release)))
            .on_preview_key_down(keys)
    };
    let mut v: Vec<View> = Vec::new();
    if cut {
        let mut shade = |x: f64, y: f64, x2: f64, y2: f64| {
            v.push(
                Border::new()
                    .background(Color::rgb(0, 0, 0))
                    .opacity(0.45)
                    .is_hit_test_visible(false)
                    .canvas_left(x * w)
                    .canvas_top(y * h)
                    .width(((x2 - x) * w).max(0.0))
                    .height(((y2 - y) * h).max(0.0))
                    .into(),
            );
        };
        shade(0.0, 0.0, 1.0, t0);
        shade(0.0, b, 1.0, 1.0);
        shade(0.0, t0, l, b);
        shade(r, t0, 1.0, b);
    }
    v.push(
        grip((0, 0), t("frame-move"))
            .background(if cut {
                Color::argb(1, 255, 255, 255)
            } else {
                Color::argb(200, 0, 0, 0)
            })
            .border_brush(blue)
            .border_thickness(2.0)
            .canvas_left(l * w)
            .canvas_top(t0 * h)
            .width((r - l) * w)
            .height((b - t0) * h)
            .into(),
    );
    for x in -1i8..=1 {
        for y in -1i8..=1 {
            if (x, y) == (0, 0) {
                continue;
            }
            let at = |g: i8, a: f64, b: f64| match g {
                -1 => a,
                0 => f64::midpoint(a, b),
                _ => b,
            };
            // Large invisible area, small visible grip
            v.push(
                grip((x, y), grip_name((x, y)))
                    .width(28.0)
                    .height(28.0)
                    .background(Color::argb(1, 255, 255, 255))
                    .canvas_left(at(x, l, r) * w - 14.0)
                    .canvas_top(at(y, t0, b) * h - 14.0)
                    .content(
                        Border::new()
                            .width(12.0)
                            .height(12.0)
                            .corner_radius(6.0)
                            .background(Color::rgb(255, 255, 255))
                            .border_brush(blue)
                            .border_thickness(2.0),
                    )
                    .into(),
            );
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_never_leave_the_page() {
        let f = [0.2, 0.2, 0.8, 0.8];
        for x in -1i8..=1 {
            for y in -1i8..=1 {
                for d in [-5.0f32, -0.1, 0.1, 5.0] {
                    let [l, t, r, b] = moved(f, (x, y), d, d);
                    assert!(l >= 0.0 && t >= 0.0 && r <= 1.0 && b <= 1.0 && l < r && t < b);
                }
            }
        }
    }

    #[test]
    fn new_pages_are_corrected_in_time_and_only_once() {
        let folder = std::env::temp_dir().join(format!("MeScan-editor-{}", std::process::id()));
        let store = Store::new(&folder).unwrap();
        let mut e = Editor::new(store.create("").unwrap(), store.clone());
        // A coloured card in the middle of the glass
        let scan = image::RgbImage::from_fn(620, 877, |x, y| {
            let card = (150..400).contains(&x) && (200..360).contains(&y);
            image::Rgb(if card { [40, 60, 120] } else { [250; 3] })
        });
        let jpeg = imaging::encode_jpeg(&image::DynamicImage::ImageRgb8(scan), 90).unwrap();
        let target = Target {
            purpose: Purpose::NewPage,
            session: Some(e.session.id()),
            page: None,
            dpi: 75,
            wish: Wish {
                profile: Profile::Photo,
                straighten: true,
                crop: true,
            },
        };
        for n in 0..3 {
            assert_eq!(e.insert_scan(&target, &jpeg).unwrap(), n);
        }
        let ids: Vec<String> = e.session.data.pages.iter().map(|p| p.id.clone()).collect();
        // Stored without changes, but handed out with them
        assert!(e.session.data.pages.iter().all(|p| p.steps.is_original()));
        assert!(e.pages().pages.iter().all(|p| p.steps.crop.is_some()));
        // Steps that are already there stay
        e.session.data.pages[1].steps.turns = 1;
        e.examined(&ids[1], e.examine(&ids[1], target.wish, 75));
        assert!(e.session.data.pages[1].steps.crop.is_none());
        // A failed look leaves the page as it is
        e.examined(&ids[2], None);
        e.flush().unwrap();
        assert!(e.session.data.pages[0].steps.crop.is_some() && e.session.data.pages[2].steps.is_original());
        // Removed by the user, then the result of the background arrives
        e.session.data.pages[0].steps = Steps::default();
        e.examined(&ids[0], e.examine(&ids[0], target.wish, 75));
        assert!(e.session.data.pages[0].steps.is_original() && !e.dirty);
        drop(e);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn four_turns_change_nothing() {
        let start = Steps {
            crop: Some([0.125, 0.25, 0.5, 0.75]),
            ..Steps::default()
        };
        let mut s = start.clone();
        (0..4).for_each(|_| turn(&mut s));
        assert_eq!(s, start);
        s.turns = u8::MAX;
        turn(&mut s);
        assert_eq!(s.turns, 0);
    }
}
