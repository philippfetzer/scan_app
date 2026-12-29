//! Building blocks in the look of the Windows settings.
use super::art;
use crate::i18n::t;
use windows_reactor::*;

pub fn text(s: impl AsRef<str>) -> TextBlock {
    TextBlock::new().text(s).text_wrapping(TextWrapping::Wrap)
}

pub fn faint(s: impl AsRef<str>) -> TextBlock {
    text(s).font_size(12.0).opacity(0.7)
}

/// Shortened with dots instead of wrapped
pub fn one_line(s: impl AsRef<str>) -> TextBlock {
    TextBlock::new().text(s).text_trimming(TextTrimming::CharacterEllipsis)
}

pub fn title(s: impl AsRef<str>) -> TextBlock {
    text(s).font_size(28.0).font_weight(FontWeight::SEMI_BOLD)
}

pub fn heading(s: impl AsRef<str>) -> TextBlock {
    text(s)
        .font_weight(FontWeight::SEMI_BOLD)
        .margin(Thickness::new(0.0, 10.0, 0.0, 0.0))
}

/// Glyph of the Windows font or [`art::COPY`]
pub fn icon(glyph: &str) -> Border {
    sized_icon(glyph, 16.0)
}

pub fn sized_icon(glyph: &str, size: f64) -> Border {
    let drawn: View = if glyph == art::COPY {
        Viewbox::new()
            .width(size * 1.1)
            .height(size * 1.1)
            .content(PathIcon::new().data(glyph))
            .into()
    } else {
        FontIcon::new().glyph(glyph).font_size(size).into()
    };
    // The same height for both kinds, so that buttons next to each other are equally high
    Border::new()
        .height(size * 1.15)
        .vertical_alignment(VerticalAlignment::Center)
        .content(drawn)
}

pub fn row(children: impl IntoViews) -> StackPanel {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .children(children)
}

pub fn column(children: impl IntoViews) -> StackPanel {
    StackPanel::new().spacing(4.0).children(children)
}

/// Icon and label next to each other
pub fn labelled(glyph: &str, label: &str) -> StackPanel {
    row((icon(glyph), TextBlock::new().text(label)))
}

pub fn button(glyph: &str, label: &str) -> Button {
    Button::new().automation_name(label).content(labelled(glyph, label))
}

/// Surface of a card
pub fn surface(content: impl Into<View>) -> Border {
    Border::new()
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(1.0)
        .corner_radius(8.0)
        .content(content)
}

pub fn frame(content: impl Into<View>) -> Border {
    surface(content).padding(Thickness::xy(16.0, 12.0))
}

/// One setting: icon, title with explanation, control on the right
pub fn line(glyph: &str, name: &str, explanation: &str, control: impl Into<View>) -> View {
    let mut texts: Vec<View> = vec![text(name).into()];
    if !explanation.is_empty() {
        texts.push(faint(explanation).into());
    }
    Grid::new()
        .columns([GridLength::Pixel(20.0), GridLength::STAR, GridLength::Auto])
        .column_spacing(14.0)
        .min_height(56.0)
        .margin(Thickness::xy(16.0, 0.0))
        .children((
            icon(glyph),
            StackPanel::new()
                .children(texts)
                .margin(Thickness::xy(0.0, 8.0))
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1),
            Border::new()
                .content(control)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(2),
        ))
        .into()
}

/// Settings that belong together on one card, with fine lines between them
pub fn group(lines: Vec<View>) -> Border {
    let mut v: Vec<View> = Vec::with_capacity(lines.len() * 2);
    for l in lines {
        if !v.is_empty() {
            v.push(divider().margin(Thickness::new(50.0, 0.0, 0.0, 0.0)).into());
        }
        v.push(l);
    }
    surface(StackPanel::new().children(v))
}

pub fn divider() -> Border {
    Border::new().height(1.0).background(Color::argb(44, 128, 128, 128))
}

pub fn card(glyph: &str, name: &str, explanation: &str, control: impl Into<View>) -> Border {
    surface(line(glyph, name, explanation, control))
}

/// Heading with an action on the right
pub fn section(name: &str, action: impl Into<View>) -> View {
    Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .min_height(32.0)
        .children((
            text(name)
                .font_weight(FontWeight::SEMI_BOLD)
                .vertical_alignment(VerticalAlignment::Center),
            Border::new()
                .content(action)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1),
        ))
        .into()
}

/// Icon on a softly coloured square
pub fn badge(glyph: &str, accent: bool) -> Grid {
    Grid::new().width(44.0).height(44.0).children((
        Border::new()
            .corner_radius(8.0)
            .background(if accent {
                Brush::Solid(Color::argb(60, 255, 255, 255))
            } else {
                Brush::Theme(ThemeBrush::Accent)
            })
            .opacity(if accent { 1.0 } else { 0.2 }),
        sized_icon(glyph, 20.0).horizontal_alignment(HorizontalAlignment::Center),
    ))
}

/// Large button with icon, title and explanation
pub fn tile(glyph: &str, name: &str, explanation: &str, accent: bool) -> Button {
    let button = Button::new()
        .automation_name(name)
        .padding(Thickness::uniform(16.0))
        .vertical_alignment(VerticalAlignment::Stretch)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .resource_overrides(ResourceOverrides::new().set("ControlCornerRadius", CornerRadius::uniform(8.0)))
        .content(
            Grid::new()
                .columns([GridLength::Auto, GridLength::STAR])
                .column_spacing(16.0)
                .children((
                    badge(glyph, accent),
                    StackPanel::new()
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(1)
                        .children((
                            text(name).font_size(16.0).font_weight(FontWeight::SEMI_BOLD),
                            text(explanation).font_size(12.0).opacity(0.8),
                        )),
                )),
        );
    if accent {
        button.style(ButtonStyle::Accent)
    } else {
        button
    }
}

/// Small rounded label with a coloured dot
pub fn pill(dot: Color, label: &str) -> Border {
    Border::new()
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(1.0)
        .corner_radius(13.0)
        .padding(Thickness::xy(10.0, 4.0))
        .horizontal_alignment(HorizontalAlignment::Left)
        .content(dotted(
            dot,
            text(label).font_size(12.0).font_weight(FontWeight::SEMI_BOLD),
        ))
}

pub fn dotted(dot: Color, label: TextBlock) -> Grid {
    Grid::new()
        .columns([GridLength::Auto, GridLength::STAR])
        .column_spacing(8.0)
        .children((
            Ellipse::new()
                .width(8.0)
                .height(8.0)
                .fill(dot)
                .vertical_alignment(VerticalAlignment::Center),
            label.vertical_alignment(VerticalAlignment::Center).grid_column(1),
        ))
}

pub const GOOD: Color = Color::rgb(76, 175, 80);
pub const WARNING: Color = Color::rgb(240, 160, 30);
pub const UNKNOWN: Color = Color::rgb(140, 146, 152);
pub const BAD: Color = Color::rgb(220, 70, 60);

/// Two parts side by side, or below each other when the room is narrow
pub fn halves(width: f64, share: (f64, f64), left: impl Into<View>, right: impl Into<View>) -> View {
    let left = Border::new().content(left);
    let right = Border::new().content(right);
    if width < 700.0 {
        return StackPanel::new().spacing(16.0).children((left, right)).into();
    }
    Grid::new()
        .columns([GridLength::Star(share.0), GridLength::Star(share.1)])
        .column_spacing(24.0)
        .children((left, right.grid_column(1)))
        .into()
}

/// A picture drawn by us
pub fn drawing(i: EncodedImage, w: f64, h: f64) -> Image {
    Image::new().source_svg(i).width(w).height(h)
}

/// Small picture on a dark or light stage
pub fn stage(content: impl Into<View>) -> Border {
    Border::new()
        .background(Color::argb(22, 0, 0, 0))
        .corner_radius(8.0)
        .content(content)
}

pub fn switch(name: &str, on: bool, change: Callback<bool>) -> ToggleSwitch {
    ToggleSwitch::new()
        .automation_name(name)
        .is_on(on)
        .on_content(t("on"))
        .off_content(t("off"))
        .min_width(0.0)
        .on_toggled(change)
}

/// Without the words "on" and "off", for narrow places
pub fn small_switch(name: &str, on: bool, change: Callback<bool>) -> ToggleSwitch {
    switch(name, on, change).on_content("").off_content("").width(44.0)
}

pub fn choice(name: &str, items: Vec<String>, selected: Option<usize>, change: Callback<Option<usize>>) -> ComboBox {
    ComboBox::new()
        .automation_name(name)
        .items_source(items)
        .selected_index(selected)
        .min_width(180.0)
        .on_selection_changed(change)
}

/// Scrolling page with the usual margins
pub fn page(width: f64, children: Vec<View>) -> View {
    ScrollViewer::new()
        .content(
            StackPanel::new()
                .spacing(12.0)
                .width(width)
                .horizontal_alignment(HorizontalAlignment::Center)
                .margin(Thickness::new(0.0, 28.0, 0.0, 28.0))
                .children(children),
        )
        .into()
}
