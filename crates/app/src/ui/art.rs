//! Drawn pictures: ink tanks, print layouts and icons that the Windows font does not have.
use windows_reactor::EncodedImage;

/// Two sheets with a folded corner, the sign on copiers. The Windows font only has the one for the clipboard.
pub const COPY: &str = "M8 2h5.2L17 5.8v7.700a1 1 0 0 1-1 1H8a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1z\
    M8.200 3.200v10.100h7.600V6.900h-3.700V3.200zM13.300 3.800v1.900h1.900z\
    M9.500 8.700h5v1.100h-5zM9.500 11h5v1.100h-5z\
    M5.800 5H4.500a1 1 0 0 0-1 1v11a1 1 0 0 0 1 1h8.300a1 1 0 0 0 1-1v-1.300h-1.200v1.100H4.700V6.200h1.100z";

/// Dark ink, bright ink and light edge
type Shades = [&'static str; 3];

fn shades(name: &str) -> Shades {
    let n = name.to_ascii_lowercase();
    if n.contains("cyan") {
        ["#005f9e", "#0092d1", "#4cc3f4"]
    } else if n.contains("magenta") {
        ["#8d1557", "#cf2a7f", "#f26bae"]
    } else if n.contains("yellow") {
        ["#c98f00", "#efbf00", "#ffe066"]
    } else {
        ["#23272c", "#50565d", "#8d959d"]
    }
}

fn picture(svg: String) -> EncodedImage {
    EncodedImage::new(svg.into_bytes())
}

pub fn logo() -> EncodedImage {
    EncodedImage::from_static(include_bytes!("../../../../docs/logo/app.svg"))
}

/// Glass tank with coloured cap, scale and level. The glass is half transparent and fits light and dark.
pub fn tank(ink: &str, percent: Option<f64>, w: f64, h: f64) -> EncodedImage {
    let [deep, bright, edge] = shades(ink);
    let (neck, cap) = ((w * 0.46).round(), (h * 0.055).round().max(8.0));
    let (top, middle, r) = (cap + 5.0, w / 2.0, (w * 0.2).min(12.0));
    let (x0, x1, y0, y1) = (4.5, w - 4.5, top + 4.0, h - 5.0);
    let at = |p: f64| y1 - (y1 - y0) * p / 100.0;
    let inner = r - 3.0;
    let mut s = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}"><defs><linearGradient id="i" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{bright}"/><stop offset="1" stop-color="{deep}"/></linearGradient><linearGradient id="g" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#fff" stop-opacity=".34"/><stop offset=".28" stop-color="#fff" stop-opacity=".04"/><stop offset=".8" stop-color="#fff" stop-opacity="0"/><stop offset="1" stop-color="#fff" stop-opacity=".14"/></linearGradient></defs><rect x="{}" y="0" width="{neck}" height="{cap}" rx="{}" fill="{}"/><rect x="{}" y="{cap}" width="{}" height="5" fill="#7b838b"/><rect x=".75" y="{top}" width="{}" height="{}" rx="{r}" fill="#808a94" fill-opacity=".16" stroke="#808a94" stroke-opacity=".75" stroke-width="1.5"/>"##,
        middle - neck / 2.0,
        (cap / 2.4).min(4.0),
        if edge == "#8d959d" { "#6b737b" } else { bright },
        middle - neck / 2.0 + 3.0,
        neck - 6.0,
        w - 1.5,
        h - 1.0 - top,
    );
    if let Some(p) = percent.map(|p| p.clamp(0.0, 100.0)).filter(|p| *p > 0.0) {
        // Near both ends there is no room for the wave.
        let wave = (w * 0.045).min(y1 - at(p)).min(at(p) - y0).max(0.0);
        let y = at(p);
        let round = inner.min((y1 - y).max(0.0));
        let (a, b) = (x0 + (x1 - x0) * 0.28, x0 + (x1 - x0) * 0.78);
        let line = |up: f64| {
            format!(
                "M{x0} {y}C{a} {} {a} {} {middle} {y}S{b} {} {x1} {y}",
                y - up,
                y - up,
                y + up
            )
        };
        let front = line(wave * 1.6);
        s += &format!(
            r##"<path d="{}V{}H{x0}Z" fill="{edge}" fill-opacity=".6"/><path d="{front}V{}A{round} {round} 0 0 1 {} {y1}H{}A{round} {round} 0 0 1 {x0} {}Z" fill="url(#i)"/><path d="{front}" fill="none" stroke="{edge}" stroke-width="1.6"/>"##,
            line(-wave * 1.6),
            (y + wave * 1.5).min(y1),
            y1 - round,
            x1 - round,
            x0 + round,
            y1 - round,
        );
    }
    s += &format!(
        r##"<rect x="{x0}" y="{y0}" width="{}" height="{}" rx="{inner}" fill="url(#g)"/><rect x="{}" y="{}" width="{}" height="{}" rx="1.4" fill="#fff" fill-opacity=".3"/>"##,
        x1 - x0,
        y1 - y0,
        x0 + w * 0.09,
        y0 + h * 0.06,
        (w * 0.055).max(2.5),
        h * 0.5,
    );
    for (p, length) in [(25.0, 0.12), (50.0, 0.2), (75.0, 0.12)] {
        // White on ink, grey on empty glass
        let colour = if percent.is_some_and(|x| x > p) {
            "#fff"
        } else {
            "#808a94"
        };
        let (y, end) = (at(p), x1 - 1.0 - w * length);
        s += &format!(
            r##"<path d="M{} {y}H{end}" fill="none" stroke="{colour}" stroke-opacity=".75" stroke-width="1.3"/>"##,
            x1 - 1.0
        );
    }
    // Time to refill
    s += &format!(
        r##"<path d="M{} {y}H{}" fill="none" stroke="{}" stroke-opacity=".75" stroke-width="1.3" stroke-dasharray="3 3"/>"##,
        x0 + 2.0,
        x1 - 2.0,
        if percent.is_some_and(|x| x > 10.0) {
            "#fff"
        } else {
            "#808a94"
        },
        y = at(10.0),
    );
    picture(s + "</svg>")
}

/// What the print page shows before the content is known
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Empty,
    Copy,
    Card,
}

/// Sheet of paper with a sketch of what will be on it
pub fn sheet(layout: Layout, colour: bool, w: f64, h: f64) -> EncodedImage {
    let [head, tint] = if colour {
        ["#0f6cbd", "#cfe4f7"]
    } else {
        ["#4a4f55", "#dcdfe2"]
    };
    let mut s = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 210 {}"><rect width="210" height="{0}" fill="#fff"/>"##,
        210.0 * h / w
    );
    let mut bar = |x: f64, y: f64, w: f64, h: f64, fill: &str| {
        s += &format!(r##"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="1.2" fill="{fill}"/>"##);
    };
    match layout {
        Layout::Empty => {}
        Layout::Copy => {
            bar(22.0, 26.0, 78.0, 9.0, head);
            bar(22.0, 41.0, 52.0, 4.0, "#c4c9ce");
            bar(158.0, 24.0, 30.0, 24.0, tint);
            for (n, w) in [166.0, 158.0, 162.0, 120.0, 0.0, 166.0, 150.0, 164.0, 160.0, 88.0]
                .into_iter()
                .enumerate()
            {
                bar(22.0, 72.0 + 13.0 * n as f64, w, 4.0, "#c4c9ce");
            }
        }
        Layout::Card => {
            let part = 210.0 * h / w / 2.0;
            for n in 0..2 {
                let (x, y) = (62.0, part * f64::from(n) + (part - 54.0) / 2.0);
                s += &format!(
                    r##"<rect x="{x}" y="{y}" width="86" height="54" rx="4" fill="{}" stroke="#aeb4ba" stroke-width="1"/>"##,
                    if n == 0 { tint } else { "#eef0f2" }
                );
                let mut bar = |x: f64, y: f64, w: f64, h: f64, fill: &str| {
                    s += &format!(r##"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="1.2" fill="{fill}"/>"##);
                };
                if n == 0 {
                    bar(x + 7.0, y + 14.0, 20.0, 27.0, head);
                    for (line, w) in [44.0, 34.0, 40.0, 26.0].into_iter().enumerate() {
                        bar(x + 34.0, y + 15.0 + 7.0 * line as f64, w, 2.6, "#7d868f");
                    }
                } else {
                    for line in 0..5 {
                        bar(x + 7.0, y + 9.0 + 8.0 * f64::from(line), 72.0, 2.6, "#9aa2aa");
                    }
                }
            }
        }
    }
    picture(s + "</svg>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_level_gives_a_valid_picture() {
        for p in [None, Some(0.0), Some(1.0), Some(50.0), Some(100.0), Some(f64::MAX)] {
            for name in ["Cyan", "magenta", "Yellow ink", "Black", ""] {
                let s = svg_text(&tank(name, p, 52.0, 128.0));
                assert!(!s.contains("NaN") && !s.contains("inf"), "{s}");
            }
        }
    }

    fn svg_text(i: &EncodedImage) -> String {
        String::from_utf8_lossy(i.as_bytes()).into_owned()
    }
}
