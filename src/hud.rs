//! A tiny on-screen readout, drawn with the same capsules as everything else:
//! the current brush, and how far in you are ("3.2E57" means 3.2 x 10^57).

use glam::DVec2;

use crate::doc::Rgba;
use crate::scene::Scene;

/// Text and its outline, for a light and for a dark background.
const LIGHT: (Rgba, Rgba) = ([40, 40, 46, 255], [255, 255, 255, 215]);
const DARK: (Rgba, Rgba) = ([232, 232, 238, 255], [0, 0, 0, 215]);

/// Seven-segment shapes: bits a..g = top, top right, bottom right, bottom,
/// bottom left, top left, middle.
fn segments(c: char) -> u8 {
    match c {
        '0' => 0b0111111,
        '1' => 0b0000110,
        '2' => 0b1011011,
        '3' => 0b1001111,
        '4' => 0b1100110,
        '5' => 0b1101101,
        '6' => 0b1111101,
        '7' => 0b0000111,
        '8' => 0b1111111,
        '9' => 0b1101111,
        '-' => 0b1000000,
        'E' => 0b1111001,
        _ => 0,
    }
}

/// End points of each segment in a 1 x 2 box.
const LINES: [[f64; 4]; 7] = [
    [0.0, 0.0, 1.0, 0.0],
    [1.0, 0.0, 1.0, 1.0],
    [1.0, 1.0, 1.0, 2.0],
    [0.0, 2.0, 1.0, 2.0],
    [0.0, 1.0, 0.0, 2.0],
    [0.0, 0.0, 0.0, 1.0],
    [0.0, 1.0, 1.0, 1.0],
];

/// The zoom as text, from its base-10 logarithm: "1.0E0", "3.2E57", "4.1E-12".
pub fn zoom_text(log10: f64) -> String {
    let mut exp = log10.floor();
    let mut mant = (10f64.powf(log10 - exp) * 10.0).round() / 10.0;
    if mant >= 10.0 {
        mant = 1.0;
        exp += 1.0;
    }
    format!("{mant:.1}E{}", exp as i64)
}

/// Draw the readout in the bottom-left corner. `size` is the view size in pixels,
/// `ui` the display scale, `brush` the brush radius in pixels.
pub fn draw(scene: &mut Scene, size: DVec2, ui: f64, text: &str, brush: f64, color: Rgba, dark: bool) {
    let (ink, halo) = if dark { DARK } else { LIGHT };
    let unit = 7.0 * ui;
    let weight = 1.1 * ui;
    let margin = 18.0 * ui;
    let mut lines: Vec<(DVec2, DVec2)> = Vec::new();

    // Bottom-left corner of the readout, relative to the view centre.
    let mut pen = DVec2::new(-size.x * 0.5 + margin, size.y * 0.5 - margin - unit * 2.0);

    // Brush preview.
    let dot = brush.clamp(1.0, 14.0 * ui);
    let centre = pen + DVec2::new(14.0 * ui, unit);
    scene.capsule(centre, centre, dot + 1.5 * ui, if dark { DARK.0 } else { halo }, false);
    scene.capsule(centre, centre, dot, color, false);
    pen.x += 36.0 * ui;

    for c in text.chars() {
        if c == '.' {
            let p = pen + DVec2::new(0.0, unit * 2.0);
            lines.push((p, p));
            pen.x += unit * 0.9;
            continue;
        }
        let bits = segments(c);
        for (i, l) in LINES.iter().enumerate() {
            if bits >> i & 1 == 1 {
                let a = pen + DVec2::new(l[0], l[1]) * unit;
                let b = pen + DVec2::new(l[2], l[3]) * unit;
                lines.push((a, b));
            }
        }
        pen.x += unit * 1.9;
    }
    for &(a, b) in &lines {
        scene.capsule(a, b, weight + 1.6 * ui, halo, false);
    }
    for &(a, b) in &lines {
        scene.capsule(a, b, weight, ink, false);
    }
}

#[cfg(test)]
mod tests {
    use super::zoom_text;

    #[test]
    fn zoom_reads_naturally() {
        assert_eq!(zoom_text(0.0), "1.0E0");
        assert_eq!(zoom_text(57.5), "3.2E57");
        assert_eq!(zoom_text(-11.39), "4.1E-12");
        assert_eq!(zoom_text(2.9999), "1.0E3");
    }
}
