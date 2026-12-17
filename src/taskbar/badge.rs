//! The unread badge drawn over the taskbar button (Windows): a red disc with the mention count in
//! white, like the Dock badge on macOS. Pure Rust, no font: the digits are stroked paths, so the
//! pixels are the same on every machine and can be tested anywhere.

/// Badge red (the Dock badge color).
const RED: [u8; 3] = [0xE5, 0x39, 0x35];

/// A glyph: polylines in a 10 × 16 box (x right, y down).
type Glyph = Vec<Vec<(f32, f32)>>;

/// Points on an ellipse from `from` to `to` degrees (0° = right, 90° = down).
fn arc(cx: f32, cy: f32, rx: f32, ry: f32, from: f32, to: f32) -> Vec<(f32, f32)> {
    let steps = (((to - from).abs() / 10.0).ceil() as usize).max(2);
    (0..=steps)
        .map(|i| {
            let a = (from + (to - from) * i as f32 / steps as f32).to_radians();
            (cx + rx * a.cos(), cy + ry * a.sin())
        })
        .collect()
}

fn glyph(c: char) -> Option<Glyph> {
    let six = || -> Glyph { vec![arc(5.0, 10.5, 3.9, 4.0, 0.0, 360.0), arc(8.6, 10.5, 7.5, 9.0, 180.0, 258.0)] };
    Some(match c {
        '0' => vec![arc(5.0, 8.0, 4.0, 6.5, 0.0, 360.0)],
        '1' => vec![vec![(2.4, 4.0), (5.8, 1.5), (5.8, 14.5)]],
        '2' => {
            let mut top = arc(5.0, 5.2, 3.8, 3.7, 180.0, 390.0);
            top.extend([(1.2, 14.5), (9.0, 14.5)]);
            vec![top]
        }
        '3' => vec![arc(5.0, 4.7, 3.6, 3.2, 200.0, 450.0), arc(5.0, 11.1, 4.0, 3.4, 270.0, 520.0)],
        '4' => vec![vec![(7.0, 14.5), (7.0, 1.5), (1.0, 10.5), (9.6, 10.5)]],
        '5' => {
            let mut stroke = vec![(8.8, 1.5), (2.2, 1.5), (1.8, 7.3)];
            stroke.extend(arc(5.0, 10.3, 4.0, 4.2, 235.0, 510.0));
            vec![stroke]
        }
        '6' => six(),
        '7' => vec![vec![(1.2, 1.5), (8.8, 1.5), (3.8, 14.5)]],
        '8' => vec![arc(5.0, 4.6, 3.4, 3.1, 0.0, 360.0), arc(5.0, 11.1, 3.9, 3.4, 0.0, 360.0)],
        '9' => six().into_iter().map(|line| line.into_iter().map(|(x, y)| (10.0 - x, 16.0 - y)).collect()).collect(),
        '+' => vec![vec![(2.0, 8.0), (8.0, 8.0)], vec![(5.0, 5.0), (5.0, 11.0)]],
        _ => return None,
    })
}

fn segment_distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx * dx + dy * dy;
    let t = if len == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len).clamp(0.0, 1.0) };
    let (x, y) = (a.0 + t * dx - p.0, a.1 + t * dy - p.1);
    (x * x + y * y).sqrt()
}

/// What the badge says: the mention count (1–9, then "9+"), or nothing (a plain red disc) for
/// unread messages without mentions. `text` is [`crate::notify::badge_text`]'s output.
pub fn label(text: &str) -> String {
    match text.parse::<u32>() {
        Ok(n) if n <= 9 => n.to_string(),
        Ok(_) => "9+".into(),
        Err(_) if text.ends_with('+') => "9+".into(),
        Err(_) => String::new(),
    }
}

/// `size` × `size` straight-alpha RGBA pixels, rows top to bottom.
pub fn render(label: &str, size: u32) -> Vec<u8> {
    let s = size as f32;
    let glyphs: Vec<Glyph> = label.chars().filter_map(glyph).collect();
    // Glyph boxes are 10 wide with 1.5 apart, 16 high; the text fills about 60% of the disc.
    let height = s * if glyphs.len() > 1 { 0.46 } else { 0.58 };
    let scale = height / 16.0;
    let width = (glyphs.len() as f32 * 10.0 + glyphs.len().saturating_sub(1) as f32 * 1.5) * scale;
    let origin = ((s - width) / 2.0, (s - height) / 2.0);
    let half_stroke = (2.7 * scale).max(0.75) / 2.0;
    let lines: Vec<((f32, f32), (f32, f32))> = glyphs
        .iter()
        .enumerate()
        .flat_map(|(i, g)| {
            let dx = origin.0 + i as f32 * 11.5 * scale;
            g.iter().flat_map(move |line| {
                line.windows(2).map(move |w| {
                    let at = |(x, y): (f32, f32)| (dx + x * scale, origin.1 + y * scale);
                    (at(w[0]), at(w[1]))
                })
            })
        })
        .collect();

    let radius = s / 2.0;
    let mut out = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            let d = ((p.0 - radius).powi(2) + (p.1 - radius).powi(2)).sqrt();
            let disc = (radius - d + 0.5).clamp(0.0, 1.0);
            if disc == 0.0 {
                continue;
            }
            let near = lines.iter().map(|&(a, b)| segment_distance(p, a, b)).fold(f32::MAX, f32::min);
            let ink = (half_stroke - near + 0.5).clamp(0.0, 1.0);
            let ix = ((y * size + x) * 4) as usize;
            for c in 0..3 {
                out[ix + c] = (RED[c] as f32 * (1.0 - ink) + 255.0 * ink).round() as u8;
            }
            out[ix + 3] = (disc * 255.0).round() as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(label("3"), "3");
        assert_eq!(label("12"), "9+");
        assert_eq!(label("99+"), "9+");
        assert_eq!(label("•"), "");
    }

    #[test]
    fn every_label_draws_white_ink_inside_a_red_disc() {
        for text in ["1", "2", "3", "4", "5", "6", "7", "8", "9", "9+"] {
            let px = render(text, 32);
            let white = px.chunks(4).filter(|p| p[0] > 240 && p[1] > 240 && p[3] == 255).count();
            assert!(white > 12, "{text}: {white} white pixels");
            assert_eq!(&px[0..4], &[0, 0, 0, 0], "corners stay transparent");
        }
        let dot = render("", 16);
        assert!(dot.chunks(4).all(|p| p[3] == 0 || (p[0], p[1], p[2]) == (RED[0], RED[1], RED[2])));
    }

    /// `RUSTYMATTER_BADGE_PNG=/tmp/badges.png cargo test badge` writes a contact sheet to look at.
    #[test]
    fn contact_sheet() {
        let Some(path) = std::env::var_os("RUSTYMATTER_BADGE_PNG") else { return };
        let labels = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "9+", ""];
        let mut sheet = image::RgbaImage::from_pixel(labels.len() as u32 * 40, 80, image::Rgba([40, 40, 40, 255]));
        for (i, l) in labels.iter().enumerate() {
            for (row, size) in [(0u32, 32u32), (1, 16)] {
                let px = render(l, size);
                for y in 0..size {
                    for x in 0..size {
                        let ix = ((y * size + x) * 4) as usize;
                        let a = px[ix + 3] as f32 / 255.0;
                        let dst = sheet.get_pixel_mut(i as u32 * 40 + 4 + x, row * 40 + 4 + y);
                        for c in 0..3 {
                            dst[c] = (px[ix + c] as f32 * a + dst[c] as f32 * (1.0 - a)) as u8;
                        }
                    }
                }
            }
        }
        sheet.save(path).unwrap();
    }
}
