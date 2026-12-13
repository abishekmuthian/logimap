use crate::config::Profile;
use anyhow::{Context, Result};
use fontdue::Font;
use image::{Rgb, RgbImage};
use std::sync::OnceLock;
static FONT: OnceLock<Font> = OnceLock::new();
fn font() -> Result<&'static Font> {
    if let Some(f) = FONT.get() {
        return Ok(f);
    }
    for dir in ["dejavu-sans-fonts", "dejavu", "truetype/dejavu"] {
        if let Ok(bytes) = std::fs::read(format!("/usr/share/fonts/{dir}/DejaVuSans-Bold.ttf"))
            && let Ok(f) = Font::from_bytes(bytes, Default::default())
        {
            return Ok(FONT.get_or_init(|| f));
        }
    }
    anyhow::bail!("install DejaVu Sans Bold")
}
fn width(f: &Font, s: &str, size: f32) -> f32 {
    s.chars().map(|c| f.metrics(c, size).advance_width).sum()
}
fn wrap(f: &Font, title: &str, size: f32) -> Option<Vec<String>> {
    let mut lines = vec![String::new()];
    let mut len = 0.;
    for word in title.split_whitespace() {
        let w = width(f, word, size);
        if w > 106. && size > 9. {
            return None;
        }
        if len > 0. {
            let gap = width(f, " ", size);
            if len + w + gap > 106. {
                lines.push(String::new());
                len = 0.;
            } else {
                lines.last_mut()?.push(' ');
                len += gap;
            }
        }
        for c in word.chars() {
            let advance = f.metrics(c, size).advance_width;
            if len + advance > 106. {
                lines.push(String::new());
                len = 0.;
            }
            if lines.len() > 3 {
                if size > 9. {
                    return None;
                }
                lines.truncate(3);
                return Some(lines);
            }
            lines.last_mut()?.push(c);
            len += advance;
        }
    }
    Some(lines)
}
pub fn tiles(profile: &Profile, page: usize) -> Result<Vec<Vec<u8>>> {
    let f = font()?;
    let titles: Vec<_> = (0..9)
        .map(|i| {
            profile
                .page(page)
                .get(&format!("GRID_{i}"))
                .map_or("", |b| b.title.as_str())
        })
        .collect();
    let (size, layouts) = [20., 18., 16., 14., 12., 11., 10., 9.]
        .into_iter()
        .find_map(|s| {
            titles
                .iter()
                .map(|t| wrap(f, t, s))
                .collect::<Option<Vec<_>>>()
                .map(|l| (s, l))
        })
        .context("layout failed")?;
    layouts
        .into_iter()
        .map(|lines| {
            let mut img = RgbImage::from_pixel(118, 118, Rgb(profile.bg_color));
            let mut baseline =
                (118 - (size as i32 + 3) * lines.len() as i32 + 3) / 2 + (size * 0.82) as i32;
            for line in lines {
                let mut x = (118. - width(f, &line, size)) / 2.;
                for ch in line.chars() {
                    let (m, mask) = f.rasterize(ch, size);
                    for (i, a) in mask.into_iter().enumerate() {
                        let u = (x.round() as i32 + m.xmin + (i % m.width) as i32) as u32;
                        let v = (baseline - m.ymin - m.height as i32 + (i / m.width) as i32) as u32;
                        if let Some(px) = img.get_pixel_mut_checked(u, v) {
                            for (b, fg) in px.0.iter_mut().zip(profile.fg_color) {
                                *b = ((u16::from(*b) * (255 - a as u16) + u16::from(fg) * a as u16)
                                    / 255) as u8;
                            }
                        }
                    }
                    x += m.advance_width;
                }
                baseline += size as i32 + 3;
            }
            Ok(logilinux::encode(&img)?)
        })
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lcd_dimensions_and_blanking() -> Result<()> {
        let mut p = Profile::default();
        p.keys.entry("GRID_4".into()).or_default().title = "Full Screen".into();
        p.extra_pages.push(Default::default());
        let a = tiles(&p, 0)?;
        let b = tiles(&p, 1)?;
        assert_eq!(a.len(), 9);
        assert_ne!(a[4], b[4]);
        for (i, tile) in b.iter().enumerate() {
            assert_eq!(tile, &a[0]);
            if i != 4 {
                assert_eq!(tile, &a[i]);
            }
            let img = image::load_from_memory(tile)?;
            assert_eq!((img.width(), img.height()), (118, 118));
        }
        Ok(())
    }
    #[test]
    fn whole_words() -> Result<()> {
        let f = font()?;
        assert!(wrap(f, "Fullscreen", 20.).is_none());
        assert_eq!(
            wrap(f, "Fullscreen", 12.),
            Some(vec!["Fullscreen".to_owned()])
        );
        assert!(wrap(f, &"W".repeat(512), 9.).is_some_and(|l| l.len() == 3));
        Ok(())
    }
}
