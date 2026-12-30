//! Small panel above the tray: state, ink and shortcuts. Closes when it loses the focus.
use super::{art, home::*, parts::*, place};
use crate::{
    device::{self as machine, Condition},
    i18n::{self, t},
    shell,
};
use printer::CancelToken;
use std::time::Duration;
use windows_reactor::*;
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

const WIDTH: f64 = 388.0;
const HEIGHT: f64 = 448.0;

pub enum Msg {
    Condition(Result<Condition, printer::Error>),
    Open(&'static str),
    Watch,
    Focus(bool),
}

struct Panel {
    condition: Option<Result<Condition, String>>,
    was_active: bool,
    timer: Option<ComponentTimer>,
    placement: WindowPlacement,
}

/// Larger for large text. Whatever still does not fit can be scrolled.
fn placement() -> WindowPlacement {
    let more = place::text_scale() - 1.0;
    place::Room::primary().corner(WIDTH * (1.0 + 0.6 * more), HEIGHT * (1.0 + 0.5 * more), 12.0)
}

pub fn run() -> i32 {
    if !shell::claim("Panel") {
        return 0;
    }
    i32::from(App::run_component::<Panel>(()).is_err())
}

impl Component for Panel {
    type Input = ();
    type Message = Msg;

    fn create(_: &(), c: &ComponentContext<Self>) -> Self {
        c.spawn_background(|_| {
            super::careful(Msg::Condition(super::printer_broken()), || {
                Msg::Condition(machine::condition(&CancelToken::new()))
            })
        });
        Self {
            condition: None,
            was_active: false,
            timer: Some(c.set_timeout(Duration::from_millis(300), Msg::Watch)),
            placement: placement(),
        }
    }

    fn update(&mut self, m: Msg, c: &ComponentContext<Self>) {
        match m {
            Msg::Condition(r) => self.condition = Some(r.map_err(|e| i18n::printer_error(&e))),
            Msg::Open(what) => {
                shell::start(&[what]);
                let _ = c.close_window();
            }
            Msg::Watch => {
                // SAFETY: only compares two handles.
                let _ = c.run_window(|w| Msg::Focus(unsafe { GetForegroundWindow() } == w.as_raw()));
                self.timer = Some(c.set_timeout(Duration::from_millis(300), Msg::Watch));
            }
            Msg::Focus(active) => {
                if self.was_active && !active {
                    let _ = c.close_window();
                }
                self.was_active |= active;
            }
        }
    }

    fn view(&self, _: &(), k: &mut ViewContext<Self>) -> View {
        k.window_visuals(
            WindowVisuals::new()
                .initial_placement(self.placement)
                .minimizable(false)
                .maximizable(false)
                .always_on_top(true)
                .backdrop(SystemBackdrop::Mica),
        );
        let quick = |n: i32, what: &'static str, glyph: &str, label: &str, accent: bool| {
            Button::new()
                .automation_name(label)
                .style(if accent {
                    ButtonStyle::Accent
                } else {
                    ButtonStyle::Default
                })
                .padding(Thickness::xy(4.0, 12.0))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .resource_overrides(ResourceOverrides::new().set("ControlCornerRadius", CornerRadius::uniform(6.0)))
                .content(
                    StackPanel::new().spacing(8.0).children((
                        sized_icon(glyph, 20.0).horizontal_alignment(HorizontalAlignment::Center),
                        text(label)
                            .font_size(12.0)
                            .horizontal_alignment(HorizontalAlignment::Center),
                    )),
                )
                .on_click(k.callback(move |()| Msg::Open(what)))
                .grid_column(n)
        };
        let small = |n: i32, what: &'static str, glyph: &str, label: &str| {
            Button::new()
                .style(ButtonStyle::Subtle)
                .automation_name(label)
                .content(icon(glyph))
                .on_click(k.callback(move |()| Msg::Open(what)))
                .grid_column(n)
                .tooltip(label)
        };
        let (dot, state, ink): (Color, String, View) = match &self.condition {
            None => (
                UNKNOWN,
                t("checking").into(),
                ProgressRing::new().is_active(true).into(),
            ),
            Some(Err(e)) => (BAD, e.clone(), Border::new().into()),
            Some(Ok(c)) => (
                if needs_attention(c) { WARNING } else { GOOD },
                condition_text(c),
                tanks(c, 50.0, 122.0),
            ),
        };
        let main = Grid::new()
            .rows([GridLength::Auto, GridLength::Auto, GridLength::Auto, GridLength::Auto])
            .children((
                Grid::new()
                    .columns([GridLength::Auto, GridLength::STAR])
                    .column_spacing(14.0)
                    .margin(Thickness::new(20.0, 4.0, 20.0, 16.0))
                    .children((
                        drawing(art::logo(), 44.0, 44.0),
                        StackPanel::new()
                            .spacing(2.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .grid_column(1)
                            .children((
                                text("EPSON ET-2950").font_size(16.0).font_weight(FontWeight::SEMI_BOLD),
                                dotted(dot, text(state).font_size(12.0)),
                            )),
                    )),
                Grid::new()
                    .columns([GridLength::STAR, GridLength::STAR, GridLength::STAR])
                    .column_spacing(8.0)
                    .margin(Thickness::xy(20.0, 0.0))
                    .grid_row(1)
                    .children((
                        quick(0, "scan", "\u{e8fe}", t("scan"), true),
                        quick(1, "copy", art::COPY, t("copy"), false),
                        quick(2, "print", "\u{e749}", t("print"), false),
                    )),
                divider().margin(Thickness::new(20.0, 18.0, 20.0, 18.0)).grid_row(2),
                Border::new()
                    .content(ink)
                    .margin(Thickness::new(16.0, 0.0, 16.0, 16.0))
                    .grid_row(3),
            ));
        let content = Grid::new()
            .rows([GridLength::Auto, GridLength::STAR, GridLength::Auto])
            .children((
                TitleBar::new().title(""),
                ScrollViewer::new().content(main).grid_row(1),
                Border::new()
                    .background(ThemeBrush::CardBackground)
                    .padding(Thickness::new(20.0, 8.0, 12.0, 8.0))
                    .grid_row(2)
                    .content(
                        Grid::new()
                            .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
                            .children((
                                faint("Me.Scan").vertical_alignment(VerticalAlignment::Center),
                                small(1, "", "\u{e8a7}", t("tray-open")),
                                small(2, "settings", "\u{e713}", t("tab-settings")),
                            )),
                    ),
            ));
        // The name is for screen readers and the window list, the panel itself does not show it
        k.window_title("Me.Scan");
        content.into()
    }
}
