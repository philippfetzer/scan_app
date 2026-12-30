//! Settings and information about the app.
use super::*;

impl Main {
    pub(super) fn settings_page(&self, k: &ViewContext<Self>) -> View {
        let s = &self.settings;
        let status = match self.rules.1 {
            None => t("checking"),
            Some(Some(true)) => t("on"),
            Some(Some(false)) => t("off"),
            Some(None) => t("firewall-check"),
        };
        let set = |apply: fn(&mut Settings, bool)| {
            k.callback(move |on: bool| Msg::Set(Box::new(move |s: &mut Settings| apply(s, on))))
        };
        let mut languages = vec![t("language-system").to_owned()];
        languages.extend(i18n::LANGUAGES.iter().map(|l| l.1.to_owned()));
        let language = s
            .language
            .as_ref()
            .and_then(|x| i18n::LANGUAGES.iter().position(|l| l.0 == x))
            .map_or(0, |n| n + 1);
        let mut readable = vec![t("language-system").to_owned()];
        readable.extend(self.text_languages.iter().cloned());
        let known = self.text_languages.clone();
        let scans = vec![
            line(
                "\u{e7ad}",
                t("auto-straighten"),
                t("auto-straighten-text"),
                switch(t("auto-straighten"), s.straighten, set(|s, on| s.straighten = on)),
            ),
            line(
                "\u{e9a6}",
                t("auto-crop"),
                t("auto-crop-text"),
                switch(t("auto-crop"), s.crop, set(|s, on| s.crop = on)),
            ),
            line(
                "\u{e8b7}",
                t("target-folder"),
                &s.target().to_string_lossy(),
                Button::new()
                    .content(t("choose"))
                    .on_click(k.callback(|()| Msg::Pick(Pick::Folder))),
            ),
            line(
                "\u{e773}",
                t("text-language"),
                if self.text_languages.is_empty() {
                    t("error-recognition")
                } else {
                    t("text-language-text")
                },
                choice(
                    t("text-language"),
                    readable,
                    Some(
                        s.text_language
                            .as_ref()
                            .and_then(|x| self.text_languages.iter().position(|l| l == x))
                            .map_or(0, |n| n + 1),
                    ),
                    k.callback(move |n: Option<usize>| {
                        let tag = n.and_then(|n| known.get(n.checked_sub(1)?)).cloned();
                        Msg::Set(Box::new(move |s: &mut Settings| s.text_language = tag))
                    }),
                ),
            ),
        ];
        let general = vec![
            line(
                "\u{f2b7}",
                t("language"),
                "",
                choice(
                    t("language"),
                    languages,
                    Some(language),
                    k.callback(|n: Option<usize>| {
                        let tag = n
                            .and_then(|n| i18n::LANGUAGES.get(n.checked_sub(1)?))
                            .map(|l| l.0.to_owned());
                        Msg::Set(Box::new(move |s: &mut Settings| s.language = tag))
                    }),
                ),
            ),
            line(
                "\u{e7e8}",
                t("autostart"),
                t("autostart-text"),
                switch(t("autostart"), shell::autostart(), k.callback(Msg::Autostart)),
            ),
            line(
                "\u{ea8f}",
                t("warnings"),
                t("warnings-text"),
                switch(t("warnings"), s.warnings, set(|s, on| s.warnings = on)),
            ),
        ];
        let panel = vec![
            line(
                "\u{e815}",
                t("panel-button"),
                &format!(
                    "{}\n{}\n{}",
                    t("panel-button-text"),
                    t("panel-privacy"),
                    s.target().display()
                ),
                switch(t("panel-button"), s.panel_button, set(|s, on| s.panel_button = on)),
            ),
            line(
                "\u{e7f4}",
                t("pc-name"),
                t("pc-name-text"),
                TextBox::new()
                    .automation_name(t("pc-name"))
                    .width(180.0)
                    .placeholder_text(printer::push_scan::clean_name(&s.name()))
                    .text(self.pc_name.as_ref().or(s.pc_name.as_ref()).map_or("", String::as_str))
                    .on_text_changed(k.callback(|n: std::rc::Rc<str>| Msg::Name(n.to_string()))),
            ),
            line(
                "\u{e83d}",
                t("firewall"),
                &format!("{}\n{}", status, t("firewall-text")),
                Button::new()
                    .is_enabled(self.rules.1.is_some() && (s.panel_button || self.rules.1 != Some(Some(false))))
                    .content(t(if s.panel_button { "allow" } else { "delete" }))
                    .on_click(k.callback(|()| Msg::Firewall)),
            ),
            line(
                "\u{e968}",
                t("network"),
                t("network-text"),
                Button::new()
                    .content(t("open-folder"))
                    .automation_name(t("network"))
                    .on_click(k.callback(|()| Msg::Network)),
            ),
        ];
        let part = |name: &str, lines: Vec<View>| -> View {
            StackPanel::new()
                .spacing(4.0)
                .children((section(name, Border::new()), group(lines)))
                .into()
        };
        let mut left = vec![part(t("new-scans"), scans)];
        if let Some(p) = &s.printer {
            left.push(part(
                t("tab-printer"),
                vec![line(
                    "\u{e749}",
                    &p.model,
                    &format!("{}\n{}", p.ip, tf("certificate", &[("code", &p.code())])),
                    Button::new()
                        .content(t("unpair"))
                        .is_enabled(self.job.is_none() && self.scanning.is_none() && self.print.card.is_none())
                        .on_click(k.callback(|()| Msg::AskUnpair)),
                )],
            ));
        }
        left.push(part(
            t("about"),
            vec![
                self.update_line(k),
                line(
                    "\u{e895}",
                    t("updates"),
                    t("updates-text"),
                    switch(t("updates"), s.updates, set(|s, on| s.updates = on)),
                ),
                line(
                    "\u{e946}",
                    t("data-folder"),
                    t("about-text"),
                    Button::new()
                        .content(t("open-folder"))
                        .on_click(k.callback(|()| Msg::ShowLog)),
                ),
            ],
        ));
        let right = vec![part(t("general"), general), part(t("panel-button"), panel)];
        let w = self.page_width();
        page(
            w,
            vec![
                title(t("tab-settings")).into(),
                halves(
                    w,
                    (1.0, 1.0),
                    StackPanel::new().spacing(14.0).children(left),
                    StackPanel::new().spacing(14.0).children(right),
                ),
            ],
        )
    }

    fn update_line(&self, k: &ViewContext<Self>) -> View {
        let version = format!("Me.Scan {}", updates::CURRENT);
        let button = |label: &str, m: fn() -> Msg| {
            Button::new()
                .content(label)
                .is_enabled(!matches!(
                    self.update,
                    Search::Checking | Search::Loading | Search::Installing
                ))
                .on_click(k.callback(move |()| m()))
        };
        let Some(new) = &self.offer else {
            let state = updates::State::load();
            let text = match (self.update, state.silent_since(document::session::now())) {
                (Search::Installing, _) => t("update-installing").to_owned(),
                (Search::Checking, _) => t("checking").to_owned(),
                (Search::Latest, _) if state.released > 0 => {
                    tf("update-latest-from", &[("date", &crate::format::date(state.released))])
                }
                (Search::Latest, _) => t("update-latest").to_owned(),
                (_, Some(ms)) => tf("update-silent", &[("date", &crate::format::date(ms))]),
                _ => t("update-text").to_owned(),
            };
            return line(
                "\u{e777}",
                &version,
                &text,
                button(t("update-check"), || Msg::CheckUpdate),
            );
        };
        let text = match self.update {
            Search::Loading => t("update-loading").to_owned(),
            Search::Installing => t("update-installing").to_owned(),
            _ => tf("update-available", &[("version", new)]),
        };
        line(
            "\u{e777}",
            &version,
            &text,
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    button(t("update-skip"), || Msg::SkipUpdate),
                    button(t("install"), || Msg::Update).style(ButtonStyle::Accent),
                )),
        )
    }
}
