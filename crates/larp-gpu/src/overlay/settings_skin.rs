//! F10 only. The panel grid remains the authority for slider input and text bounds.
use super::{
    Band, CELL_W, Look, Panel, Picture, Tone, painted::canvas::menu_mask, row_height, size, top,
};

type Color = [u8; 3];
const AQUA: Color = [89, 229, 214];
const WHITE: Color = [245, 249, 255];
const MUTED: Color = [172, 190, 213];
const GREEN: Color = [122, 238, 182];
const GOLD: Color = [255, 203, 128];

struct Surface {
    image: Picture,
    k: u32,
}

impl Surface {
    fn rect(&mut self, x: u32, y: u32, right: u32, bottom: u32, radius: u32, color: Color) {
        let k = self.k;
        let w = self.image.width;
        let r = radius
            .min(right.saturating_sub(x) / 2)
            .min(bottom.saturating_sub(y) / 2)
            * k;
        for j in y * k..(bottom * k).min(self.image.height) {
            let d = r.saturating_sub((j - y * k).min(bottom * k - 1 - j));
            let inset = r - (r * r - d * d).isqrt();
            let a = x * k + inset;
            let b = (right * k - inset).min(w);
            if a < b {
                self.image.pixels[(j * w + a) as usize..(j * w + b) as usize].fill(color);
            }
        }
    }

    fn label(
        &mut self,
        text: &str,
        x: u32,
        middle: u32,
        space: u32,
        em: u32,
        bold: bool,
        color: Color,
    ) -> Option<()> {
        if text.is_empty() || space == 0 {
            return Some(());
        }
        let k = self.k;
        let mask = menu_mask((em * k) as f32, if bold { 600 } else { 400 }, text)?;
        let (w, h, data) = &*mask;
        let width = (*w).min(space * k);
        let y = (middle * k + 1).saturating_sub(h / 2);
        for j in 0..(*h).min(self.image.height.saturating_sub(y)) {
            let base = (y + j) * self.image.width + x * k;
            for i in 0..width {
                let a = u32::from(data[(j * w + i * w / width) as usize]);
                if a == 0 {
                    continue;
                }
                let dest = &mut self.image.pixels[(base + i) as usize];
                for (d, c) in dest.iter_mut().zip(color) {
                    *d = ((u32::from(*d) * (255 - a) + u32::from(c) * a + 127) / 255) as u8;
                }
            }
        }
        Some(())
    }
}

pub(super) fn draw(panel: &Panel, look: &Look) -> Option<Picture> {
    let (w, h) = size(panel, look);
    let k = look.scale as u32;
    let width = w * k;
    let height = h * k;
    let mut s = Surface {
        image: Picture {
            width,
            height,
            pixels: vec![[12, 19, 32]; (width * height) as usize],
            rgba: None,
        },
        k,
    };
    let mut y = top(panel, look);
    let edge = |c: u16| look.margin + u32::from(c) * CELL_W;
    let mut section = 0;
    for (index, row) in panel.rows.iter().enumerate() {
        let rh = row_height(&row.band, look);
        let mid = y + rh / 2;
        let selected = matches!(
            row.band,
            Band::Selected | Band::Slider { selected: true, .. }
        );
        let title = row.band == Band::Title;
        match row.band {
            Band::Title => {
                s.rect(0, 0, w, y + rh, 0, [24, 39, 61]);
                s.rect(0, 0, 5, y + rh, 0, AQUA);
            }
            Band::Rule => {
                s.rect(20, mid, w - 20, mid + 1, 0, [49, 67, 90]);
                section += 1;
            }
            Band::Plain | Band::Selected | Band::Slider { .. } => {
                if selected {
                    s.rect(12, y, w - 12, y + rh, 5, [26, 74, 88]);
                    s.rect(15, y + 3, 19, y + rh - 3, 2, AQUA);
                } else if section == 1 && index % 2 == 0 {
                    s.rect(12, y, w - 12, y + rh, 4, [18, 29, 46]);
                }
            }
            _ => return None,
        }
        if let Band::Slider {
            start, end, mark, ..
        } = row.band
        {
            let (a, b) = (edge(start), edge(end));
            let x = a + (b.saturating_sub(a) * u32::from(mark)) / 65535;
            s.rect(a, mid - 2, b, mid + 2, 2, [70, 94, 119]);
            s.rect(a, mid - 2, x, mid + 2, 2, AQUA);
            s.rect(x - 6, mid - 6, x + 6, mid + 6, 6, WHITE);
        }
        for (i, span) in row.spans.iter().enumerate() {
            let mut x = edge(span.column);
            let mut end = row
                .spans
                .iter()
                .map(|v| edge(v.column))
                .filter(|&v| v > x)
                .min()
                .unwrap_or(w - look.margin);
            if let Band::Slider { start, .. } = row.band
                && x < edge(start)
            {
                end = end.min(edge(start));
            }
            let mut text = span.text.as_str();
            let mut ink = match span.tone {
                Tone::Heading => WHITE,
                Tone::Value => AQUA,
                Tone::Dim => MUTED,
                Tone::Now => GREEN,
                Tone::Fixed | Tone::Later => GOLD,
                Tone::Text => [221, 231, 245],
                Tone::Rgb(c) => c,
            };
            let mut em = if section >= 2 || index == 1 { 16 } else { 17 };
            if title && i == 0 {
                if text == "Settings" {
                    text = "LARP VR   /   Settings";
                }
                em = 18;
            } else if title {
                text = text.trim_matches([' ', '[', ']']);
                if span.tone == Tone::Value {
                    s.rect(x - 4, y + rh - 3, end.saturating_sub(8), y + rh, 1, AQUA);
                }
            } else if section == 1 && matches!(text, "now" | "restart" | "later") {
                let live = text == "now";
                ink = if live { GREEN } else { GOLD };
                s.rect(
                    x - 5,
                    mid - 10,
                    (x + if live { 44 } else { 64 }).min(end),
                    mid + 10,
                    8,
                    if live { [20, 59, 55] } else { [60, 46, 34] },
                );
                em = 14;
                x += 4;
            }
            s.label(
                text,
                x,
                mid,
                end.saturating_sub(x + 5),
                em,
                title || selected || span.tone == Tone::Value,
                ink,
            )?;
        }
        y += rh;
    }
    Some(s.image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::{Row, Span};

    #[test]
    fn f10_tabs_slider_and_long_values_fit_existing_grid() {
        let span = |column, text: &str, tone| Span {
            column,
            text: text.into(),
            tone,
        };
        let mut rows = vec![
            Row {
                band: Band::Title,
                spans: vec![
                    span(1, "Settings", Tone::Heading),
                    span(19, " Picture ", Tone::Dim),
                    span(29, " HDR & FX ", Tone::Dim),
                    span(40, " Untested ", Tone::Dim),
                    span(51, " Controls ", Tone::Dim),
                    span(62, "[VR]", Tone::Value),
                    span(67, " VR Adv ", Tone::Dim),
                ],
            },
            Row {
                band: Band::Plain,
                spans: vec![
                    span(
                        1,
                        "Live PCVR settings (auto-saved to vr_settings.ini).",
                        Tone::Dim,
                    ),
                    span(66, "2/28", Tone::Dim),
                ],
            },
            Row {
                band: Band::Rule,
                spans: vec![],
            },
        ];
        for (i, (label, value, status)) in [
            ("Resolution", "3264 x 3024", "restart"),
            (
                "Stereo Projection Mode",
                "< AER + Reconstruction + FrameGen >",
                "now",
            ),
            ("Reconstruction Framework", "AFW", "now"),
            ("Frame Generation", "DLSS FrameGen", "now"),
            ("First-person FOV", "90°", "now"),
            ("Performance Overlay", "Small", "now"),
        ]
        .iter()
        .enumerate()
        {
            let band = match i {
                1 => Band::Selected,
                4 => Band::Slider {
                    start: 34,
                    end: 57,
                    mark: 32768,
                    selected: false,
                },
                _ => Band::Plain,
            };
            rows.push(Row {
                band,
                spans: vec![
                    span(2, label, Tone::Text),
                    span(if i == 1 || i == 4 { 22 } else { 34 }, value, Tone::Value),
                    span(60, status, Tone::Now),
                ],
            });
        }
        rows.push(Row {
            band: Band::Rule,
            spans: vec![],
        });
        rows.push(Row {
            band: Band::Plain,
            spans: vec![span(
                1,
                "Up/Down move  Left/Right tab  A/Enter edit  B/Esc close  F10 hide",
                Tone::Dim,
            )],
        });
        let panel = Panel { columns: 76, rows };
        for scale in 1..=3 {
            let look = Look::menu(scale);
            let (w, h) = size(&panel, &look);
            let p = draw(&panel, &look).unwrap();
            assert_eq!((p.width, p.height), (w * scale, h * scale));
            let pixel = |x: u32, y: u32| p.pixels[((y * p.width + x) * scale) as usize];
            assert_eq!(pixel(17, 1 + 34 + 26 + 12 + 26 + 13), AQUA);
            assert_eq!(pixel(20 + 35 * 12, 1 + 34 + 26 + 12 + 4 * 26 + 13), AQUA);
            assert_eq!(
                pixel(20 + 55 * 12, 1 + 34 + 26 + 12 + 4 * 26 + 13),
                [70, 94, 119]
            );
            if scale == 1
                && let Ok(path) = std::env::var("LARP_TEST_SKIN_PREVIEW")
            {
                let mut ppm = format!("P6\n{} {}\n255\n", p.width, p.height).into_bytes();
                ppm.extend_from_slice(p.pixels.as_flattened());
                std::fs::write(path, ppm).unwrap();
            }
        }
    }
}
