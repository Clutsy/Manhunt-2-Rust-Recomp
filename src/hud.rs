//! Minimal software HUD/menu layer: built-in 5x7 bitmap font drawn into the
//! RGBA frame (no textures or system fonts needed).

use crate::raster::{Frame, Texture};

/// 5x7 glyph rows (bit 4 = left pixel), ASCII 32..=90 subset.
fn glyph(c: char) -> Option<[u8; 7]> {
    let g: [u8; 7] = match c.to_ascii_uppercase() {
        ' ' => [0, 0, 0, 0, 0, 0, 0],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '.' => [0, 0, 0, 0, 0, 0x0C, 0x0C],
        ',' => [0, 0, 0, 0, 0x0C, 0x04, 0x08],
        ':' => [0, 0x0C, 0x0C, 0, 0x0C, 0x0C, 0],
        '-' => [0, 0, 0, 0x1F, 0, 0, 0],
        '_' => [0, 0, 0, 0, 0, 0, 0x1F],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0, 0x04],
        '+' => [0, 0x04, 0x04, 0x1F, 0x04, 0x04, 0],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '=' => [0, 0, 0x1F, 0, 0x1F, 0, 0],
        '*' => [0, 0x04, 0x15, 0x0E, 0x15, 0x04, 0],
        '>' => [0x10, 0x08, 0x04, 0x02, 0x04, 0x08, 0x10],
        '<' => [0x01, 0x02, 0x04, 0x08, 0x04, 0x02, 0x01],
        _ => return None,
    };
    Some(g)
}

fn set_pixel(frame: &mut Frame, x: i32, y: i32, color: [u8; 3]) {
    if x < 0 || y < 0 || x >= frame.width as i32 || y >= frame.height as i32 {
        return;
    }
    let o = (y as usize * frame.width as usize + x as usize) * 4;
    frame.rgba[o] = color[0];
    frame.rgba[o + 1] = color[1];
    frame.rgba[o + 2] = color[2];
    frame.rgba[o + 3] = 255;
}

pub fn fill_rect(frame: &mut Frame, x: i32, y: i32, w: i32, h: i32, color: [u8; 3]) {
    for py in y.max(0)..(y + h).min(frame.height as i32) {
        for px in x.max(0)..(x + w).min(frame.width as i32) {
            set_pixel(frame, px, py, color);
        }
    }
}

pub fn text_width(text: &str, scale: i32) -> i32 {
    (text.chars().count() as i32) * 6 * scale
}

/// Draw `text` with the built-in font (scale 1 = 5x7 pixels + 1 pixel gap).
pub fn draw_text(frame: &mut Frame, x: i32, y: i32, scale: i32, text: &str, color: [u8; 3]) {
    let scale = scale.max(1);
    let mut cx = x;
    for ch in text.chars() {
        if let Some(g) = glyph(ch) {
            for (row, bits) in g.iter().enumerate() {
                for col in 0..5 {
                    if bits & (1 << (4 - col)) != 0 {
                        fill_rect(
                            frame,
                            cx + col * scale,
                            y + row as i32 * scale,
                            scale,
                            scale,
                            color,
                        );
                    }
                }
            }
        }
        cx += 6 * scale;
    }
}

/// Text with a one-pixel dark shadow for readability over 3D views.
pub fn draw_text_shadow(frame: &mut Frame, x: i32, y: i32, scale: i32, text: &str, color: [u8; 3]) {
    draw_text(frame, x + scale, y + scale, scale, text, [0, 0, 0]);
    draw_text(frame, x, y, scale, text, color);
}

/// Dark panel with a title line and a body line in the top-left corner.
pub fn draw_panel(frame: &mut Frame, title: &str, lines: &[&str], scale: i32) {
    let scale = scale.max(1);
    let pad = 4 * scale;
    let line_h = 10 * scale;
    let mut max_chars = title.chars().count();
    for l in lines {
        max_chars = max_chars.max(l.chars().count());
    }
    let w = (max_chars as i32) * 6 * scale + pad * 2;
    let h = (1 + lines.len() as i32) * line_h + pad * 2 - 2 * scale;
    fill_rect(frame, 6, 6, w, h, [10, 12, 16]);
    draw_text(frame, 6 + pad, 6 + pad, scale, title, [235, 220, 120]);
    for (i, l) in lines.iter().enumerate() {
        draw_text(
            frame,
            6 + pad,
            6 + pad + line_h * (i as i32 + 1),
            scale,
            l,
            [225, 225, 225],
        );
    }
}

/// Blit `tex` scaled to `w`x`h` at (x, y) with nearest sampling and alpha
/// blending. Pixels with alpha below `cutoff` are skipped (`cutoff = 1`
/// skips fully transparent pixels, `cutoff = 128` is a cut-out mask).
pub fn draw_image(frame: &mut Frame, x: i32, y: i32, w: i32, h: i32, tex: &Texture, cutoff: u8) {
    if tex.width == 0 || tex.height == 0 || w <= 0 || h <= 0 {
        return;
    }
    for py in 0..h {
        let fy = y + py;
        if fy < 0 || fy >= frame.height as i32 {
            continue;
        }
        let sy = ((py as u32 * tex.height) / h as u32).min(tex.height - 1);
        for px in 0..w {
            let fx = x + px;
            if fx < 0 || fx >= frame.width as i32 {
                continue;
            }
            let sx = ((px as u32 * tex.width) / w as u32).min(tex.width - 1);
            let p = tex.pixels[(sy * tex.width + sx) as usize];
            let r = (p & 255) as u32;
            let g = ((p >> 8) & 255) as u32;
            let b = ((p >> 16) & 255) as u32;
            let a = (p >> 24) & 255;
            if a < cutoff as u32 {
                continue;
            }
            let o = (fy as usize * frame.width as usize + fx as usize) * 4;
            if a >= 255 {
                frame.rgba[o] = r as u8;
                frame.rgba[o + 1] = g as u8;
                frame.rgba[o + 2] = b as u8;
                frame.rgba[o + 3] = 255;
            } else {
                for (k, c) in [r, g, b].iter().enumerate() {
                    let dst = frame.rgba[o + k] as u32;
                    frame.rgba[o + k] = ((c * a + dst * (255 - a)) / 255) as u8;
                }
                frame.rgba[o + 3] = 255;
            }
        }
    }
}

/// Vertical HP bar. Uses the original `hs_bar` (frame) and `hs_barfill` (fill)
/// textures from `gui_pc.tex` when present, otherwise plain rectangles.
pub fn draw_hp_bar(frame: &mut Frame, x: i32, y: i32, w: i32, h: i32, frac: f32, bar: Option<&Texture>, fill: Option<&Texture>) {
    let frac = frac.clamp(0.0, 1.0);
    fill_rect(frame, x - 1, y - 1, w + 2, h + 2, [8, 8, 10]);
    match (bar, fill) {
        (Some(bar), Some(fill)) => {
            draw_image(frame, x, y, w, h, bar, 1);
            let fh = ((h as f32) * frac).round() as i32;
            if fh > 0 && fill.width > 0 && fill.height > 0 {
                let crop_h = (((fill.height as f32) * frac).round() as u32).clamp(1, fill.height);
                let crop = Texture {
                    width: fill.width,
                    height: crop_h,
                    pixels: fill.pixels[..(fill.width * crop_h) as usize].to_vec(),
                };
                draw_image(frame, x, y + (h - fh), w, fh, &crop, 1);
            }
        }
        _ => {
            let fh = ((h as f32) * frac).round() as i32;
            fill_rect(frame, x + 2, y + h - fh, w - 4, fh, if frac > 0.5 { [190, 40, 40] } else { [220, 150, 30] });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_text_pixels() {
        let mut f = Frame { width: 64, height: 24, rgba: vec![0; 64 * 24 * 4] };
        draw_text(&mut f, 2, 2, 1, "A01", [255, 255, 255]);
        let lit = f.rgba.chunks_exact(4).filter(|p| p[0] == 255).count();
        assert!(lit > 20, "lit pixels {lit}");
        assert_eq!(text_width("ABC", 2), 36);
    }

    #[test]
    fn blits_texture_and_hp_bar() {
        let mut f = Frame { width: 32, height: 32, rgba: vec![0; 32 * 32 * 4] };
        let tex = Texture {
            width: 2,
            height: 2,
            pixels: vec![u32::from_le_bytes([255, 0, 0, 255]); 4],
        };
        draw_image(&mut f, 4, 4, 8, 8, &tex, 1);
        assert_eq!(&f.rgba[(8 * 32 + 8) * 4..(8 * 32 + 8) * 4 + 3], &[255, 0, 0]);
        let clear = Texture { width: 1, height: 1, pixels: vec![0] };
        draw_image(&mut f, 20, 20, 4, 4, &clear, 1);
        assert_eq!(f.rgba[(21 * 32 + 21) * 4], 0);
        draw_hp_bar(&mut f, 2, 2, 12, 24, 0.75, None, None);
        let lit = f.rgba.chunks_exact(4).filter(|p| p[0] > 150 && p[1] < 80).count();
        assert!(lit > 50, "bar pixels {lit}");
    }
}
