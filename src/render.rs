use crate::config::Profile;
use anyhow::{Context, Result, anyhow, ensure};
use fontdue::Font;
use image::{Rgb, RgbImage};
use std::{
    collections::BTreeMap,
    io::Read,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};
const MAX_FONT: u64 = 32 * 1024 * 1024;
static CACHE: Mutex<BTreeMap<(PathBuf, u32), Arc<Font>>> = Mutex::new(BTreeMap::new());
static SYSTEM: OnceLock<Vec<SystemFont>> = OnceLock::new();
/// An installed font face, named like "DejaVu Sans Bold".
pub struct SystemFont {
    pub name: String,
    path: PathBuf,
    index: u32,
}
fn face_name(f: &fontdb::FaceInfo) -> Option<String> {
    use fontdb::{Stretch, Style};
    let mut name = f.families.first()?.0.clone();
    if f.stretch != Stretch::Normal {
        name += &format!(" {:?}", f.stretch);
    }
    let weight = match f.weight.0 {
        0..=149 => "Thin",
        150..=249 => "ExtraLight",
        250..=349 => "Light",
        350..=449 => "Regular",
        450..=549 => "Medium",
        550..=649 => "SemiBold",
        650..=749 => "Bold",
        750..=849 => "ExtraBold",
        _ => "Black",
    };
    if weight != "Regular" || (f.style == Style::Normal && f.stretch == Stretch::Normal) {
        name = format!("{name} {weight}");
    }
    match f.style {
        Style::Normal => {}
        Style::Italic => name += " Italic",
        Style::Oblique => name += " Oblique",
    }
    Some(name)
}
/// Installed font faces from the fontconfig directories, sorted by name.
/// The list is scanned once per process.
pub fn system_fonts() -> &'static [SystemFont] {
    SYSTEM.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let mut fonts: Vec<_> = db
            .faces()
            .filter_map(|f| match &f.source {
                fontdb::Source::File(path) => Some(SystemFont {
                    name: face_name(f)?,
                    path: path.clone(),
                    index: f.index,
                }),
                _ => None,
            })
            .collect();
        fonts.sort_by(|a, b| {
            (a.name.to_lowercase(), &a.name, &a.path).cmp(&(
                b.name.to_lowercase(),
                &b.name,
                &b.path,
            ))
        });
        fonts.dedup_by(|a, b| a.name == b.name);
        fonts
    })
}
pub fn default_font_path() -> Result<PathBuf> {
    ["dejavu-sans-fonts", "dejavu", "truetype/dejavu"]
        .into_iter()
        .map(|dir| PathBuf::from(format!("/usr/share/fonts/{dir}/DejaVuSans-Bold.ttf")))
        .find(|p| p.is_file())
        // A copy elsewhere in the fontconfig directories, e.g. under
        // ~/.local/share/fonts on an immutable system such as Silverblue.
        // The font list is scanned once, so this stays cheap per redraw.
        .or_else(|| {
            system_fonts()
                .iter()
                .find(|f| f.name == "DejaVu Sans Bold")
                .map(|f| f.path.clone())
        })
        .context("install DejaVu Sans Bold")
}
fn resolve(path: &str) -> Result<PathBuf> {
    let path = path.trim();
    let p = match path.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME").context("missing HOME")?).join(rest),
        None => PathBuf::from(path),
    };
    ensure!(
        p.is_absolute(),
        "font path must be absolute or start with ~/"
    );
    Ok(p)
}
/// Loads an installed font by face name (see [`system_fonts`]), or a font file
/// when `font` starts with `/` or `~/`. `None` loads DejaVu Sans Bold.
/// Fonts are cached by file and face index.
pub fn load_font(font: Option<&str>) -> Result<Arc<Font>> {
    let (path, index) = match font.map(str::trim) {
        None => (default_font_path()?, 0),
        Some(p) if p.starts_with('/') || p.starts_with("~/") => (resolve(p)?, 0),
        Some(name) => system_fonts()
            .iter()
            .find(|f| f.name == name)
            .map(|f| (f.path.clone(), f.index))
            .with_context(|| format!("font {name:?} is not installed"))?,
    };
    let mut cache = CACHE.lock().map_err(|_| anyhow!("font cache poisoned"))?;
    let key = (path, index);
    if let Some(f) = cache.get(&key) {
        return Ok(f.clone());
    }
    let path = &key.0;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("cannot open font {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "font path must be a regular file"
    );
    let mut data = vec![];
    file.take(MAX_FONT + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= MAX_FONT, "font exceeds 32 MiB");
    let settings = fontdue::FontSettings {
        collection_index: key.1,
        ..Default::default()
    };
    let font = Arc::new(
        Font::from_bytes(data, settings)
            .map_err(|e| anyhow!("cannot parse font {}: {e}", path.display()))?,
    );
    cache.insert(key, font.clone());
    Ok(font)
}
/// A primary font with a per-glyph fallback for characters it lacks.
#[derive(Clone, Copy)]
struct Fonts<'a> {
    primary: &'a Font,
    fallback: &'a Font,
}
impl<'a> Fonts<'a> {
    fn pick(self, c: char) -> &'a Font {
        if self.primary.lookup_glyph_index(c) == 0 && self.fallback.lookup_glyph_index(c) != 0 {
            self.fallback
        } else {
            self.primary
        }
    }
}
fn width(f: Fonts, s: &str, size: f32) -> f32 {
    s.chars()
        .map(|c| f.pick(c).metrics(c, size).advance_width)
        .sum()
}
fn wrap(f: Fonts, title: &str, size: f32) -> Option<Vec<String>> {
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
            let advance = f.pick(c).metrics(c, size).advance_width;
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
/// Draws one horizontally centred line with its baseline at `baseline`.
fn draw(img: &mut RgbImage, f: Fonts, line: &str, size: f32, baseline: i32, fg: [u8; 3]) {
    let mut x = (118. - width(f, line, size)) / 2.;
    for ch in line.chars() {
        let (m, mask) = f.pick(ch).rasterize(ch, size);
        for (i, a) in mask.into_iter().enumerate() {
            let u = (x.round() as i32 + m.xmin + (i % m.width) as i32) as u32;
            let v = (baseline - m.ymin - m.height as i32 + (i / m.width) as i32) as u32;
            if let Some(px) = img.get_pixel_mut_checked(u, v) {
                for (b, fg) in px.0.iter_mut().zip(fg) {
                    *b =
                        ((u16::from(*b) * (255 - a as u16) + u16::from(fg) * a as u16) / 255) as u8;
                }
            }
        }
        x += m.advance_width;
    }
}
/// Picks an icon size that fits the tile width and returns it with the glyph
/// extents above (`top`) and below (`bottom`, negative) the baseline.
fn icon_layout(f: Fonts, icon: &str, mut size: f32) -> (f32, i32, i32) {
    while size > 9. && width(f, icon, size) > 106. {
        size -= 2.;
    }
    let (top, bottom) = icon
        .chars()
        .map(|c| f.pick(c).metrics(c, size))
        .filter(|m| m.height > 0)
        .fold((i32::MIN, i32::MAX), |(t, b), m| {
            (t.max(m.ymin + m.height as i32), b.min(m.ymin))
        });
    if top < bottom {
        (size, (size * 0.82) as i32, 0)
    } else {
        (size, top, bottom)
    }
}
pub fn tiles(profile: &Profile, page: usize) -> Result<Vec<Vec<u8>>> {
    let title_font = load_font(profile.title_font.as_deref())?;
    let icon_font = match &profile.icon_font {
        Some(p) => load_font(Some(p))?,
        None => title_font.clone(),
    };
    let text = Fonts {
        primary: &title_font,
        fallback: &icon_font,
    };
    let icons = Fonts {
        primary: &icon_font,
        fallback: &title_font,
    };
    let keys: Vec<_> = (0..9)
        .map(|i| {
            profile
                .page(page)
                .get(&format!("GRID_{i}"))
                .map_or(("", ""), |b| (b.title.as_str(), b.icon.trim()))
        })
        .collect();
    let (size, layouts) = [20., 18., 16., 14., 12., 11., 10., 9.]
        .into_iter()
        .find_map(|s| {
            keys.iter()
                .map(|(t, _)| wrap(text, t, s))
                .collect::<Option<Vec<_>>>()
                .map(|l| (s, l))
        })
        .context("layout failed")?;
    layouts
        .into_iter()
        .zip(&keys)
        .map(|(mut lines, (_, icon))| {
            let mut img = RgbImage::from_pixel(118, 118, Rgb(profile.bg_color));
            let fg = profile.fg_color;
            let mut baseline = if icon.is_empty() {
                (118 - (size as i32 + 3) * lines.len() as i32 + 3) / 2 + (size * 0.82) as i32
            } else {
                lines.retain(|l| !l.is_empty());
                let start = if lines.is_empty() { 64. } else { 40. };
                let (isize, top, bottom) = icon_layout(icons, icon, start);
                let title_h = if lines.is_empty() {
                    0
                } else {
                    6 + (size as i32 + 3) * lines.len() as i32 - 3
                };
                let y = (118 - (top - bottom) - title_h) / 2;
                draw(&mut img, icons, icon, isize, y + top, fg);
                y + (top - bottom) + 6 + (size * 0.82) as i32
            };
            for line in lines {
                draw(&mut img, text, &line, size, baseline, fg);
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
        let f = load_font(None)?;
        let f = Fonts {
            primary: &f,
            fallback: &f,
        };
        assert!(wrap(f, "Fullscreen", 20.).is_none());
        assert_eq!(
            wrap(f, "Fullscreen", 12.),
            Some(vec!["Fullscreen".to_owned()])
        );
        assert!(wrap(f, &"W".repeat(512), 9.).is_some_and(|l| l.len() == 3));
        Ok(())
    }
    #[test]
    fn icons() -> Result<()> {
        let mut p = Profile::default();
        p.keys.entry("GRID_0".into()).or_default().title = "Save".into();
        let plain = tiles(&p, 0)?;
        p.keys.entry("GRID_0".into()).or_default().icon = "★".into();
        p.keys.entry("GRID_1".into()).or_default().icon = "★".into();
        let with_icon = tiles(&p, 0)?;
        assert_ne!(plain[0], with_icon[0]);
        assert_ne!(plain[1], with_icon[1]);
        assert_ne!(with_icon[0], with_icon[1]);
        assert_eq!(plain[2], with_icon[2]);
        let img = image::load_from_memory(&with_icon[1])?;
        assert_eq!((img.width(), img.height()), (118, 118));
        p.keys.entry("GRID_1".into()).or_default().icon = "★".repeat(64 / 3);
        tiles(&p, 0)?;
        Ok(())
    }
    #[test]
    fn font_loading_and_fallback() -> Result<()> {
        let default = default_font_path()?;
        let a = load_font(Some(&default.to_string_lossy()))?;
        let b = load_font(Some(&default.to_string_lossy()))?;
        assert!(Arc::ptr_eq(&a, &b));
        assert!(load_font(Some("relative.ttf")).is_err());
        assert!(load_font(Some("No Such Font Bold")).is_err());
        let fonts = system_fonts();
        assert!(fonts.windows(2).all(|w| w[0].name != w[1].name));
        if fonts.iter().any(|f| f.name == "DejaVu Sans Bold") {
            let named = load_font(Some("DejaVu Sans Bold"))?;
            assert!(named.lookup_glyph_index('A') != 0);
            assert!(fonts.iter().any(|f| f.name == "DejaVu Sans Regular"));
        }
        assert!(load_font(Some("/nonexistent/font.ttf")).is_err());
        assert!(load_font(Some("/")).is_err());
        let f = load_font(None)?;
        // U+E62B is a Nerd Font private-use glyph absent from DejaVu.
        assert_eq!(f.lookup_glyph_index('\u{e62b}'), 0);
        let fonts = Fonts {
            primary: &f,
            fallback: &f,
        };
        assert!(std::ptr::eq(fonts.pick('\u{e62b}'), &*f));
        let nerd = "/usr/lib64/kitty/fonts/SymbolsNerdFont-Regular.ttf";
        if std::path::Path::new(nerd).is_file() {
            let n = load_font(Some(nerd))?;
            let text = Fonts {
                primary: &f,
                fallback: &n,
            };
            assert!(std::ptr::eq(text.pick('\u{e62b}'), &*n));
            assert!(std::ptr::eq(text.pick('A'), &*f));
        }
        let mut p = Profile {
            title_font: Some(default.to_string_lossy().into_owned()),
            ..Default::default()
        };
        p.keys.entry("GRID_0".into()).or_default().title = "Full Screen".into();
        let explicit = tiles(&p, 0)?;
        p.title_font = None;
        assert_eq!(explicit, tiles(&p, 0)?);
        Ok(())
    }
}
