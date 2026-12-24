use crate::{config::Profile, icons};
use anyhow::{Context, Result, anyhow, ensure};
use fontdue::Font;
use image::{Rgb, RgbImage, RgbaImage};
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
const ICON_ONLY: u32 = 88;
const ICON_WITH_LABEL: u32 = 70;
const LABEL_SIZES: [f32; 7] = [15., 14., 13., 12., 11., 10., 9.];
/// Wraps `title` into at most `max_lines` lines of `max_w` px. Above the
/// smallest size, a word that doesn't fit or too many lines is a failure, so
/// the caller can try a smaller size; at 9 px the text is cut instead.
fn wrap(f: Fonts, title: &str, size: f32, max_w: f32, max_lines: usize) -> Option<Vec<String>> {
    let mut lines = vec![String::new()];
    let mut len = 0.;
    for word in title.split_whitespace() {
        let w = width(f, word, size);
        if w > max_w && size > 9. {
            return None;
        }
        if len > 0. {
            let gap = width(f, " ", size);
            if len + w + gap > max_w {
                lines.push(String::new());
                len = 0.;
            } else {
                lines.last_mut()?.push(' ');
                len += gap;
            }
        }
        for c in word.chars() {
            let advance = f.pick(c).metrics(c, size).advance_width;
            if len + advance > max_w {
                lines.push(String::new());
                len = 0.;
            }
            if lines.len() > max_lines {
                if size > 9. {
                    return None;
                }
                lines.truncate(max_lines);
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
                blend(px, fg, a);
            }
        }
        x += m.advance_width;
    }
}
fn blend(px: &mut Rgb<u8>, color: [u8; 3], a: u8) {
    for (b, c) in px.0.iter_mut().zip(color) {
        *b = ((u16::from(*b) * (255 - u16::from(a)) + u16::from(c) * u16::from(a)) / 255) as u8;
    }
}
fn is_dark(rgb: [u8; 3]) -> bool {
    let [r, g, b] = rgb.map(f32::from);
    0.299 * r + 0.587 * g + 0.114 * b < 128.
}
/// An image icon in a `b`-px box, with the key's title as a label of up to
/// two lines under it, sized on its own.
fn image_tile(f: Fonts, profile: &Profile, icon: &RgbaImage, title: &str, b: u32) -> RgbImage {
    let mut img = RgbImage::from_pixel(118, 118, Rgb(profile.bg_color));
    let (lines, size) = if title.is_empty() {
        (vec![], 0.)
    } else {
        LABEL_SIZES
            .iter()
            .find_map(|&s| wrap(f, title, s, 110., 2).map(|l| (l, s)))
            .unwrap_or_default()
    };
    let label = if lines.is_empty() {
        0
    } else {
        6 + (size as i32 + 3) * lines.len() as i32 - 3
    };
    // Lay out against the full square box, not the image's own height, so a
    // wide image is centred in its slot and its label lines up with the
    // labels on square-icon keys.
    let top = (118 - (b as i32 + label)) / 2;
    let x0 = (118 - icon.width() as i32) / 2;
    let y0 = top + (b as i32 - icon.height() as i32) / 2;
    for (x, y, p) in icon.enumerate_pixels() {
        let [r, g, bl, a] = p.0;
        if let Some(px) = img.get_pixel_mut_checked((x0 + x as i32) as u32, (y0 + y as i32) as u32)
        {
            blend(px, [r, g, bl], a);
        }
    }
    let mut baseline = top + b as i32 + 6 + (size * 0.82) as i32;
    for line in lines {
        draw(&mut img, f, &line, size, baseline, profile.fg_color);
        baseline += size as i32 + 3;
    }
    img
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
fn tile_images(profile: &Profile, page: usize) -> Result<Vec<RgbImage>> {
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
    let dark = is_dark(profile.bg_color);
    let keys: Vec<_> = (0..9)
        .map(|i| {
            let (title, icon) = profile
                .page(page)
                .get(&format!("GRID_{i}"))
                .map_or(("", ""), |b| (b.title.as_str(), b.icon.trim()));
            let b = if title.trim().is_empty() {
                ICON_ONLY
            } else {
                ICON_WITH_LABEL
            };
            let kind = icons::kind(icon);
            let image = (kind != icons::Kind::Glyphs)
                .then(|| icons::load(icon, b, dark))
                .flatten()
                .map(|img| (img, b));
            // A missing image file falls back to a text key; an icon name
            // no theme has is drawn as glyphs.
            let glyphs = if kind == icons::Kind::Path || image.is_some() {
                ""
            } else {
                icon
            };
            (title, glyphs, image)
        })
        .collect();
    // Text keys share one font size, so the page looks even; image keys size
    // their labels on their own.
    let (size, layouts) = [20., 18., 16., 14., 12., 11., 10., 9.]
        .into_iter()
        .find_map(|s| {
            keys.iter()
                .map(|(t, _, image)| match image {
                    Some(_) => Some(vec![]),
                    None => wrap(text, t, s, 106., 3),
                })
                .collect::<Option<Vec<_>>>()
                .map(|l| (s, l))
        })
        .context("layout failed")?;
    Ok(layouts
        .into_iter()
        .zip(&keys)
        .map(|(mut lines, (title, icon, image))| {
            if let Some((image, b)) = image {
                return image_tile(text, profile, image, title.trim(), *b);
            }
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
            img
        })
        .collect())
}

#[cfg(any(feature = "gui", test))]
pub fn tiles(profile: &Profile, page: usize) -> Result<Vec<Vec<u8>>> {
    Ok(tile_images(profile, page)?
        .iter()
        .map(logilinux::encode)
        .collect::<std::io::Result<_>>()?)
}

pub fn screen_frame(profile: &Profile, page: usize) -> Result<Vec<u8>> {
    use logilinux::Region;
    let Region(left, top, width, height) = Region::SCREEN;
    let mut frame = RgbImage::from_pixel(width.into(), height.into(), Rgb(profile.bg_color));
    for (i, tile) in tile_images(profile, page)?.iter().enumerate() {
        let Region(x, y, _, _) = Region::key(i as u8)?;
        image::imageops::replace(&mut frame, tile, (x - left).into(), (y - top).into());
    }
    encode_frame(&frame)
}

fn encode_frame(frame: &RgbImage) -> Result<Vec<u8>> {
    // The image length in the keypad header is a 16-bit field.
    let mut jpeg = Vec::new();
    for quality in [85, 70, 50, 30, 10, 1] {
        jpeg.clear();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
            .encode_image(frame)?;
        if jpeg.len() <= usize::from(u16::MAX) {
            return Ok(jpeg);
        }
    }
    anyhow::bail!("keypad frame exceeds the 65535-byte image limit")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_frame_positions_and_blanking() -> Result<()> {
        use logilinux::Region;
        let mut p = Profile {
            bg_color: [0; 3],
            fg_color: [255; 3],
            ..Profile::default()
        };
        for i in 0..9 {
            p.keys.entry(format!("GRID_{i}")).or_default().title = format!("Slot {i}");
        }
        p.extra_pages.push(Default::default());
        let tiles = tile_images(&p, 0)?;
        let frame = image::load_from_memory(&screen_frame(&p, 0)?)?.to_rgb8();
        assert_eq!(frame.dimensions(), (434, 434));
        let Region(left, top, _, _) = Region::SCREEN;
        for (i, tile) in tiles.iter().enumerate() {
            let Region(x, y, _, _) = Region::key(i as u8)?;
            for (dx, dy, original) in tile.enumerate_pixels() {
                let pixel = frame.get_pixel(u32::from(x - left) + dx, u32::from(y - top) + dy);
                assert!(pixel[0].abs_diff(original[0]) < 40, "misplaced tile {i}");
            }
        }
        let empty = image::load_from_memory(&screen_frame(&p, 1)?)?.to_rgb8();
        assert!(empty.pixels().all(|p| p[0] < 5));
        Ok(())
    }

    #[test]
    fn detailed_frame_fits_the_hardware_length_field() -> Result<()> {
        let mut seed = 1u32;
        let noise = RgbImage::from_fn(434, 434, |_, _| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let [r, g, b, _] = seed.to_be_bytes();
            Rgb([r, g, b])
        });
        assert!(logilinux::encode(&noise)?.len() > usize::from(u16::MAX));
        let encoded = encode_frame(&noise)?;
        assert!(encoded.len() <= usize::from(u16::MAX));
        assert_eq!(image::load_from_memory(&encoded)?.width(), 434);
        Ok(())
    }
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
        assert!(wrap(f, "Fullscreen", 20., 106., 3).is_none());
        assert_eq!(
            wrap(f, "Fullscreen", 12., 106., 3),
            Some(vec!["Fullscreen".to_owned()])
        );
        assert!(wrap(f, &"W".repeat(512), 9., 106., 3).is_some_and(|l| l.len() == 3));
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
    fn image_icons_and_fallback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let svg = dir.path().join("dot.svg");
        std::fs::write(
            &svg,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><circle cx="5" cy="5" r="5" fill="#0f0"/></svg>"##,
        )?;
        let mut p = Profile::default();
        let mut set = |key: &str, title: &str, icon: String| {
            let b = p.keys.entry(key.into()).or_default();
            b.title = title.into();
            b.icon = icon;
        };
        set("GRID_0", "", svg.display().to_string());
        set("GRID_1", "Play", svg.display().to_string());
        set(
            "GRID_2",
            "Play",
            dir.path().join("missing.png").display().to_string(),
        );
        set("GRID_3", "Play", String::new());
        set("GRID_4", "Play", "no-such-icon-name".into());
        let t = tiles(&p, 0)?;
        assert_eq!(t[2], t[3], "a missing image falls back to the text key");
        assert_ne!(t[4], t[3], "an unknown icon name is drawn as glyphs");
        assert_ne!(t[1], t[3]);
        let green = |tile: &[u8]| -> Result<usize> {
            let img = image::load_from_memory(tile)?.to_rgb8();
            Ok(img.pixels().filter(|p| p.0[1] > 200 && p.0[0] < 80).count())
        };
        // 88 px icon alone, 70 px with a label (JPEG blurs the edges).
        let (alone, labelled) = (green(&t[0])?, green(&t[1])?);
        assert!(
            alone > 5000 && labelled > 3000 && alone > labelled,
            "{alone} {labelled}"
        );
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
