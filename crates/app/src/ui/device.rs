//! Ink, maintenance and nozzle check.
use super::*;
use printer::snmp::MaintenanceBox;

impl Main {
    pub(super) fn device_page(&self, k: &ViewContext<Self>) -> View {
        if self.settings.printer.is_none() {
            return self.home(k);
        }
        let w = self.page_width();
        let mut v: Vec<View> = vec![title(t("tab-device")).into()];
        let steps = [t("refill-1"), t("refill-2"), t("refill-3"), t("refill-4")]
            .iter()
            .enumerate()
            .map(|(n, s)| step(n + 1, s))
            .collect::<Vec<View>>();
        let refill = StackPanel::new().spacing(4.0).children((
            section(t("refill"), Border::new()),
            frame(StackPanel::new().spacing(14.0).children(steps)),
        ));
        v.push(match &self.condition {
            Some(c) => halves(
                w,
                (1.0, 1.0),
                StackPanel::new()
                    .spacing(4.0)
                    .children((section(t("ink"), Border::new()), home::ink_view(c, 62.0, 190.0))),
                refill,
            ),
            None => refill.into(),
        });
        v.push(section(t("print-quality"), Border::new()));
        let mut checks: Vec<View> = vec![line(
            "\u{e9d9}",
            t("nozzle-check"),
            t("nozzle-text"),
            Button::new()
                .content(t("print"))
                .is_enabled(self.job.is_none() && self.scanning.is_none())
                .on_click(k.callback(|()| Msg::AskNozzleCheck)),
        )];
        if let Some(c) = &self.condition {
            let (dot, state) = box_state(c);
            checks.push(line(
                "\u{e7b8}",
                t("maintenance-box"),
                t("box-text"),
                dotted(dot, text(state).max_width(260.0)),
            ));
        }
        v.push(group(checks).into());
        if self.tab == Tab::Device && self.job.is_some() {
            v.extend(self.job_view(k));
        }
        match self.nozzle {
            Some(None) => v.push(
                frame(
                    StackPanel::new().spacing(8.0).children((
                        text(t("nozzle-question")),
                        row((
                            Button::new()
                                .content(t("nozzle-good"))
                                .on_click(k.callback(|()| Msg::NozzleAnswer(true))),
                            Button::new()
                                .content(t("nozzle-bad"))
                                .on_click(k.callback(|()| Msg::NozzleAnswer(false))),
                        )),
                    )),
                )
                .into(),
            ),
            Some(Some(good)) => v.push(
                InfoBar::new()
                    .is_open(true)
                    .is_closable(false)
                    .severity(if good {
                        InfoBarSeverity::Success
                    } else {
                        InfoBarSeverity::Warning
                    })
                    .message(if good { t("nozzle-fine") } else { t("nozzle-clean") })
                    .into(),
            ),
            None => {}
        }
        page(w, v)
    }
}

/// Numbered instruction
fn step(n: usize, what: &str) -> View {
    Grid::new()
        .columns([GridLength::Pixel(26.0), GridLength::STAR])
        .column_spacing(12.0)
        .children((
            Grid::new()
                .width(26.0)
                .height(26.0)
                .vertical_alignment(VerticalAlignment::Top)
                .children((
                    Border::new()
                        .corner_radius(13.0)
                        .background(ThemeBrush::Accent)
                        .opacity(0.2),
                    text(n.to_string())
                        .font_size(12.0)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .vertical_alignment(VerticalAlignment::Center),
                )),
            text(what).vertical_alignment(VerticalAlignment::Center).grid_column(1),
        ))
        .into()
}

/// Colour and text for the maintenance box
pub(super) fn box_state(c: &Condition) -> (Color, &'static str) {
    match c.maintenance {
        MaintenanceBox::Good => (GOOD, t("box-good")),
        MaintenanceBox::NearlyFull => (WARNING, t("warning-box-soon")),
        MaintenanceBox::Full => (BAD, t("warning-box-full")),
        MaintenanceBox::Unknown => (UNKNOWN, t("box-unknown")),
    }
}
