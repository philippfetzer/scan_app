//! Overview and pairing.
use super::*;
use printer::ipp::PrinterState;

impl Main {
    /// Short state for headline and tray panel
    pub(super) fn state_text(&self) -> String {
        match (&self.trouble, &self.condition) {
            (Some(e), _) => e.clone(),
            (None, Some(c)) => condition_text(c),
            _ => t("checking").into(),
        }
    }

    pub(super) fn home(&self, k: &ViewContext<Self>) -> View {
        if self.settings.printer.is_none() {
            // Without the settings nobody knows whether a printer is connected
            return if self.unreadable {
                page(
                    self.page_width(),
                    vec![
                        text(t("settings-unreadable")).into(),
                        Button::new()
                            .content(t("try-again"))
                            .on_click(k.callback(|()| Msg::Reload))
                            .into(),
                    ],
                )
            } else {
                self.pairing(k)
            };
        }
        let w = self.page_width();
        let mut v: Vec<View> = vec![
            self.printer_head(k),
            Grid::new()
                .columns([GridLength::STAR, GridLength::STAR, GridLength::STAR])
                .column_spacing(12.0)
                .children((
                    tile("\u{e8fe}", t("scan"), t("scan-tile"), true)
                        .is_enabled(self.scanning.is_none())
                        .on_click(k.callback(|()| Msg::Request("scan".into()))),
                    tile(art::COPY, t("copy"), t("copy-tile"), false)
                        .on_click(k.callback(|()| Msg::Request("copy".into())))
                        .grid_column(1),
                    tile("\u{e749}", t("print"), t("print-tile"), false)
                        .on_click(k.callback(|()| Msg::Request("print".into())))
                        .grid_column(2),
                ))
                .into(),
        ];
        let ink: Option<View> = self.condition.as_ref().map(|c| {
            StackPanel::new()
                .spacing(4.0)
                .children((
                    section(
                        t("ink"),
                        HyperlinkButton::new()
                            .content(t("refill"))
                            .on_click(k.callback(|()| Msg::Tab(Tab::Device))),
                    ),
                    ink_view(c, 60.0, 210.0),
                ))
                .into()
        });
        let recent: Option<View> = (!self.sessions.is_empty()).then(|| {
            let columns = if w < 700.0 { 3 } else { 2 };
            StackPanel::new()
                .spacing(4.0)
                .children((
                    section(
                        t("recent"),
                        HyperlinkButton::new()
                            .content(t("show-all"))
                            .on_click(k.callback(|()| Msg::Request("sessions".into()))),
                    ),
                    self.session_grid(columns, 4 - columns % 2, 112.0, k),
                ))
                .into()
        });
        match (ink, recent) {
            (Some(i), Some(r)) => v.push(halves(w, (2.0, 3.0), i, r)),
            (one, other) => v.extend(one.or(other)),
        }
        page(w, v)
    }

    pub(super) fn state_colour(&self) -> Color {
        match (&self.trouble, &self.condition) {
            (Some(_), _) => BAD,
            (None, Some(c)) if !needs_attention(c) => GOOD,
            (None, Some(_)) => WARNING,
            _ => UNKNOWN,
        }
    }

    /// Picture, name and state of the printer
    pub(super) fn printer_head(&self, k: &ViewContext<Self>) -> View {
        let mut pills: Vec<View> = vec![pill(self.state_colour(), &self.state_text()).into()];
        if let Some(c) = self.condition.as_ref().filter(|_| self.trouble.is_none()) {
            let (colour, state) = device::box_state(c);
            pills.push(pill(colour, &format!("{}: {state}", t("maintenance-box"))).into());
        }
        Grid::new()
            .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
            .column_spacing(20.0)
            .margin(Thickness::new(0.0, 0.0, 0.0, 8.0))
            .children((
                drawing(art::logo(), 72.0, 72.0),
                StackPanel::new()
                    .spacing(8.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1)
                    .children((title("EPSON ET-2950"), row(pills))),
                row((
                    ProgressRing::new().is_active(self.checking).width(20.0).height(20.0),
                    button("\u{e72c}", t("refresh"))
                        .is_enabled(!self.checking)
                        .on_click(k.callback(|()| Msg::Refresh)),
                ))
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(2),
            ))
            .into()
    }

    fn pairing(&self, k: &ViewContext<Self>) -> View {
        let mut v: Vec<View> = vec![
            title(t("pair-title")).into(),
            text(t("pair-text")).margin(Thickness::new(0.0, 0.0, 0.0, 8.0)).into(),
            row((
                button("\u{e721}", t("pair-search"))
                    .style(ButtonStyle::Accent)
                    .is_enabled(!self.searching)
                    .on_click(k.callback(|()| Msg::Search)),
                ProgressRing::new().is_active(self.searching).width(20.0).height(20.0),
            ))
            .into(),
        ];
        if let Some(found) = &self.found {
            if found.is_empty() {
                v.push(text(t("pair-none")).into());
            } else if found.len() >= printer::discovery::MAX_FOUND {
                v.push(text(t("pair-full")).into());
            } else if found.len() > 1 {
                v.push(text(t("pair-several")).into());
            }
            for s in found {
                let ip = s.ip;
                let known = s.model.contains("ET-2950");
                v.push(
                    card(
                        "\u{e749}",
                        &s.model,
                        &if known {
                            ip.to_string()
                        } else {
                            t("pair-unsupported").to_owned()
                        },
                        Button::new()
                            .content(t("pair-connect"))
                            .is_enabled(!self.searching && known)
                            .on_click(k.callback(move |()| Msg::Pair(Some(ip)))),
                    )
                    .into(),
                );
            }
        }
        v.push(heading(t("pair-manual")).into());
        v.push(faint(t("pair-manual-text")).into());
        v.push(
            row((
                TextBox::new()
                    .automation_name(t("pair-manual"))
                    .placeholder_text("192.0.2.10")
                    .width(200.0)
                    .text(&self.address)
                    .on_text_changed(k.callback(|a: std::rc::Rc<str>| Msg::Address(a.to_string()))),
                Button::new()
                    .content(t("pair-connect"))
                    .is_enabled(!self.searching)
                    .on_click(k.callback(|()| Msg::Pair(None))),
            ))
            .into(),
        );
        page(self.page_width(), v)
    }
}

pub(super) fn condition_text(c: &Condition) -> String {
    let s = &c.status;
    if let Some(r) = s
        .reasons
        .iter()
        .find(|r| *r != "none" && !r.starts_with("marker-supply-low"))
    {
        return i18n::reason(r).into();
    }
    match s.state {
        PrinterState::Idle => t("state-ready"),
        PrinterState::Busy => t("state-busy"),
        PrinterState::Stopped => t("error-panel"),
        PrinterState::Unknown => t("state-unknown"),
    }
    .into()
}

pub(super) fn needs_attention(c: &Condition) -> bool {
    c.status.state == PrinterState::Stopped || c.status.reasons.iter().any(|r| r != "none")
}

/// Four tanks with their levels
pub(super) fn tanks(c: &Condition, w: f64, h: f64) -> View {
    let tank = |(n, i): (usize, &printer::ipp::Ink)| -> View {
        let percent = i.percent.map(f64::from);
        let name = ink_name(&i.name);
        let value = i
            .percent
            .map_or("\u{2013}".into(), |p| crate::format::percent(p.into()));
        StackPanel::new()
            .horizontal_alignment(HorizontalAlignment::Center)
            .grid_column(n as i32)
            .children((
                drawing(art::tank(&i.name, percent, w, h), w, h).automation_name(format!("{name} {value}")),
                text(value)
                    .font_size(18.0)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .margin(Thickness::new(0.0, 8.0, 0.0, 0.0))
                    .horizontal_alignment(HorizontalAlignment::Center),
                faint(name).horizontal_alignment(HorizontalAlignment::Center),
            ))
            .into()
    };
    Grid::new()
        .columns(vec![GridLength::STAR; c.status.ink.len()])
        .children(c.status.ink.iter().enumerate().map(tank).collect::<Vec<_>>())
        .into()
}

pub(super) fn ink_view(c: &Condition, w: f64, h: f64) -> Border {
    surface(
        StackPanel::new()
            .spacing(14.0)
            .margin(Thickness::new(16.0, 20.0, 16.0, 16.0))
            .children((tanks(c, w, h), faint(t("ink-note")))),
    )
}
