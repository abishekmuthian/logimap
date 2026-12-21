//! Resolve and rasterize key icons.
//!
//! A key's `icon` is a path to an image file (PNG, JPEG, WebP, GIF or SVG), a
//! freedesktop icon name such as `firefox` or `media-playback-start`, or
//! glyphs drawn with the profile's icon font (see [`kind`]). Icon names are
//! looked up in the installed icon themes, Flatpak app icons included.
//! Inside a distrobox or toolbox container the host's themes under
//! `/run/host` are searched too. Animated images show their first frame.
use image::{Rgba, RgbaImage, imageops::FilterType};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::SystemTime,
};

/// Symbolic icons are drawn in one colour, so prefer the theme variant that
/// contrasts with the key background.
const DARK_BG_THEMES: &[&str] = &[
    "breeze-dark",
    "breeze",
    "hicolor",
    "Adwaita",
    "AdwaitaLegacy",
    "oxygen",
];
const LIGHT_BG_THEMES: &[&str] = &[
    "breeze",
    "breeze-dark",
    "hicolor",
    "Adwaita",
    "AdwaitaLegacy",
    "oxygen",
];
const EXTS: &[&str] = &["svg", "png", "jpg", "jpeg", "webp", "gif"];
/// Theme trees are shallow; this only guards against symlink loops.
const MAX_DEPTH: usize = 8;
/// Image files bigger than this are not loaded. Icons are drawn at most
/// 88x88 pixels, so this leaves plenty of room for photos and large SVGs.
const MAX_FILE_BYTES: u64 = 16 << 20;
/// Bitmaps wider or taller than this are not decoded: a small, highly
/// compressed file can otherwise need gigabytes of memory once decoded.
/// 4096x4096 still fits a 12-megapixel photo and needs at most 64 MiB.
const MAX_DIMENSION: u32 = 4096;

#[derive(Default)]
struct Caches {
    /// Each theme's folders. Icons are found by checking `folder/name.ext`
    /// in them, so no per-icon index is kept (Breeze alone has ~20,000).
    dirs: HashMap<PathBuf, Arc<Vec<PathBuf>>>,
    names: HashMap<(String, bool), Option<PathBuf>>,
    images: HashMap<(PathBuf, Option<SystemTime>, u32), Option<Arc<RgbaImage>>>,
    warned: HashSet<String>,
}

fn caches() -> MutexGuard<'static, Caches> {
    static CACHES: OnceLock<Mutex<Caches>> = OnceLock::new();
    let lock = CACHES.get_or_init(Default::default);
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Forget theme folders and lookups, e.g. after an app or icon theme was
/// installed. The daemon calls this on every config reload.
pub fn clear_caches() {
    *caches() = Caches::default();
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn has_image_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/// What a key's `icon` value refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An image file: it contains `/` or has an image extension.
    Path,
    /// A word of ASCII letters, digits and `-_.+`, such as `firefox`: a
    /// theme icon name, or glyphs when no theme has it.
    Name,
    /// Glyphs to draw with the icon font, such as a Nerd Font symbol.
    Glyphs,
}

pub fn kind(icon: &str) -> Kind {
    let icon = icon.trim();
    if icon.contains('/') || icon == "~" || has_image_ext(Path::new(icon)) {
        Kind::Path
    } else if icon.len() > 1
        && icon.bytes().any(|c| c.is_ascii_alphabetic())
        && icon
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.+".contains(&c))
    {
        Kind::Name
    } else {
        Kind::Glyphs
    }
}

/// The longest `icon` value: file paths may be long, glyphs and names not.
pub fn max_len(icon: &str) -> usize {
    if kind(icon) == Kind::Path { 4096 } else { 64 }
}

fn base_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![];
    if let Some(h) = home() {
        dirs.push(h.join(".local/share/icons"));
        dirs.push(h.join(".icons"));
    }
    dirs.push("/usr/share/icons".into());
    dirs.push("/run/host/usr/share/icons".into());
    if let Some(h) = home() {
        dirs.push(h.join(".local/share/flatpak/exports/share/icons"));
    }
    dirs.push("/var/lib/flatpak/exports/share/icons".into());
    dirs.push("/run/host/var/lib/flatpak/exports/share/icons".into());
    let mut seen = HashSet::new();
    dirs.into_iter()
        .filter(|d| d.is_dir() && fs::canonicalize(d).is_ok_and(|real| seen.insert(real)))
        .collect()
}

fn walk(dir: &Path, depth: usize, dirs: &mut Vec<PathBuf>) {
    dirs.push(dir.to_owned());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        // Breeze's "16@2x"-style dirs are symlinks to the base size, so
        // skipping them loses no names.
        if depth < MAX_DEPTH
            && !entry.file_name().to_string_lossy().contains('@')
            // fs::metadata follows symlinks, as icon themes rely on them.
            && fs::metadata(entry.path()).is_ok_and(|m| m.is_dir())
        {
            walk(&entry.path(), depth + 1, dirs);
        }
    }
}

fn theme_dirs(theme: &Path) -> Arc<Vec<PathBuf>> {
    if let Some(dirs) = caches().dirs.get(theme) {
        return dirs.clone();
    }
    let mut dirs = vec![];
    walk(theme, 0, &mut dirs);
    let dirs = Arc::new(dirs);
    caches().dirs.insert(theme.to_owned(), dirs.clone());
    dirs
}

/// Bigger is better: prefer the largest size directory (small sizes are
/// simplified, pixel-hinted drawings), then SVG over bitmaps.
fn size_score(path: &Path) -> (u32, bool) {
    let svg = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
    let mut size = 0;
    for part in path.iter().filter_map(|p| p.to_str()) {
        if part == "scalable" {
            return (512, svg);
        }
        // "48", "48x48" and "48@2x" (the same drawing as 48) all mean 48.
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        let rest = &part[digits.len()..];
        if !digits.is_empty() && (rest.is_empty() || rest.starts_with(['x', '@'])) {
            size = digits.parse().unwrap_or(0);
        }
    }
    (size, svg)
}

fn expand(icon: &str) -> Option<PathBuf> {
    let path = if icon == "~" {
        home()?
    } else if let Some(rest) = icon.strip_prefix("~/") {
        home()?.join(rest)
    } else {
        PathBuf::from(icon)
    };
    // Anchor relative paths at $HOME, so the editor and the daemon (which
    // may have different working directories) agree.
    if path.is_absolute() {
        Some(path)
    } else {
        Some(home()?.join(path))
    }
}

/// Return an image file for `icon` (a path or a theme icon name). `dark`
/// means the icon will sit on a dark background.
pub fn resolve(icon: &str, dark: bool) -> Option<PathBuf> {
    let icon = icon.trim();
    match kind(icon) {
        Kind::Glyphs => return None,
        // Not cached: the file may be created or replaced while running.
        Kind::Path => return expand(icon).filter(|p| p.is_file()),
        Kind::Name => {}
    }
    let key = (icon.to_owned(), dark);
    if let Some(found) = caches().names.get(&key) {
        return found.clone();
    }
    let found = resolve_name(icon, dark);
    caches().names.insert(key, found.clone());
    found
}

fn resolve_name(icon: &str, dark: bool) -> Option<PathBuf> {
    find_in_themes(icon, dark, &base_dirs()).or_else(|| {
        ["/usr/share/pixmaps", "/run/host/usr/share/pixmaps"]
            .into_iter()
            .flat_map(|d| {
                EXTS.iter()
                    .map(move |e| Path::new(d).join(format!("{icon}.{e}")))
            })
            .find(|p| p.is_file())
    })
}

fn find_in_themes(icon: &str, dark: bool, bases: &[PathBuf]) -> Option<PathBuf> {
    let themes = if dark {
        DARK_BG_THEMES
    } else {
        LIGHT_BG_THEMES
    };
    // The best match in the first theme folder that has any.
    let lookup = |candidates: &dyn Fn(&Path) -> Vec<PathBuf>| {
        for theme in themes {
            for base in bases {
                let theme = base.join(theme);
                if !theme.is_dir() {
                    continue;
                }
                let best = theme_dirs(&theme)
                    .iter()
                    .flat_map(|d| candidates(d))
                    .max_by_key(|p| size_score(p));
                if best.is_some() {
                    return best;
                }
            }
        }
        None
    };
    let low = icon.to_lowercase();
    lookup(&|dir| {
        EXTS.iter()
            .map(|e| dir.join(format!("{icon}.{e}")))
            .filter(|p| p.is_file())
            .collect()
    })
    // Flatpak/reverse-DNS app IDs: "firefox" -> org.mozilla.firefox,
    // "spotify" -> com.spotify.Client, "dolphin" -> org.kde.dolphin. This
    // lists the folders, so it only runs when the exact name isn't found.
    .or_else(|| {
        lookup(&|dir| {
            let Ok(entries) = fs::read_dir(dir) else {
                return vec![];
            };
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    has_image_ext(p)
                        && p.file_stem()
                            .and_then(|s| s.to_str())
                            .is_some_and(|s| s.to_lowercase().split('.').skip(1).any(|p| p == low))
                        && p.is_file()
                })
                .collect()
        })
    })
}

/// Load `icon` as an RGBA image that fits in a `size`x`size` box, or None
/// if it is glyphs or can't be found or decoded.
pub fn load(icon: &str, size: u32, dark: bool) -> Option<Arc<RgbaImage>> {
    let Some(path) = resolve(icon, dark) else {
        let icon = icon.trim();
        let kind = kind(icon);
        if kind != Kind::Glyphs && caches().warned.insert(icon.to_owned()) {
            if kind == Kind::Name {
                diagnostic!("Icon not found: {icon:?}; drawing it as text");
            } else {
                diagnostic!("Icon not found: {icon:?}");
            }
        }
        return None;
    };
    let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
    let key = (path, mtime, size);
    if let Some(img) = caches().images.get(&key) {
        return img.clone();
    }
    let img = match decode(&key.0, size) {
        Ok(img) => Some(Arc::new(img)),
        Err(e) => {
            diagnostic!("Cannot load icon {}: {e:#}", key.0.display());
            None
        }
    };
    let mut c = caches();
    if c.images.len() >= 256 {
        c.images.clear();
    }
    c.images.insert(key, img.clone());
    img
}

fn decode(path: &Path, size: u32) -> anyhow::Result<RgbaImage> {
    let bytes = fs::metadata(path)?.len();
    anyhow::ensure!(
        bytes <= MAX_FILE_BYTES,
        "file is {} MiB, the limit is {} MiB",
        bytes >> 20,
        MAX_FILE_BYTES >> 20
    );
    let svg = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
    if svg {
        return rasterize_svg(path, size);
    }
    let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    reader.limits(limits);
    // Animated GIFs and WebPs decode to their first frame.
    let img = reader.decode()?;
    let (w, h) = fit(img.width(), img.height(), size);
    Ok(img.resize_exact(w, h, FilterType::Lanczos3).to_rgba8())
}

/// Scale (w, h) to fit a `size` box, keeping the aspect ratio.
fn fit(w: u32, h: u32, size: u32) -> (u32, u32) {
    let scale = size as f32 / w.max(h).max(1) as f32;
    (
        ((w as f32 * scale).round() as u32).clamp(1, size),
        ((h as f32 * scale).round() as u32).clamp(1, size),
    )
}

fn rasterize_svg(path: &Path, size: u32) -> anyhow::Result<RgbaImage> {
    use resvg::{tiny_skia, usvg};
    let data = fs::read(path)?;
    let opt = usvg::Options {
        resources_dir: path.parent().map(Path::to_path_buf),
        ..Default::default()
    };
    let tree = usvg::Tree::from_data(&data, &opt)?;
    let s = tree.size();
    let scale = size as f32 / s.width().max(s.height());
    let (w, h) = fit(s.width().ceil() as u32, s.height().ceil() as u32, size);
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or_else(|| anyhow::anyhow!("empty SVG"))?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok(RgbaImage::from_fn(w, h, |x, y| {
        pixmap.pixel(x, y).map_or(Rgba([0; 4]), |p| {
            let c = p.demultiply();
            Rgba([c.red(), c.green(), c.blue(), c.alpha()])
        })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_scores() {
        let p = |s: &str| size_score(Path::new(s));
        assert_eq!(p("/i/breeze/apps/48/firefox.svg"), (48, true));
        assert_eq!(p("/i/hicolor/256x256/apps/firefox.png"), (256, false));
        assert_eq!(p("/i/hicolor/32x32@2/apps/firefox.png"), (32, false));
        assert_eq!(p("/i/hicolor/scalable/apps/firefox.svg"), (512, true));
    }

    #[test]
    fn theme_lookup() -> anyhow::Result<()> {
        let base = tempfile::tempdir()?;
        let file = |rel: &str| -> anyhow::Result<PathBuf> {
            let p = base.path().join(rel);
            fs::create_dir_all(p.parent().ok_or_else(|| anyhow::anyhow!("parent"))?)?;
            fs::write(&p, "")?;
            Ok(p)
        };
        let dark48 = file("breeze-dark/apps/48/kate.svg")?;
        file("breeze-dark/apps/16/kate.svg")?;
        let light = file("breeze/apps/48/kate.svg")?;
        let big = file("hicolor/256x256/apps/com.spotify.Client.png")?;
        file("hicolor/32x32/apps/com.spotify.Client.png")?;
        file("hicolor/48x48@2/apps/com.spotify.Client.png")?;
        let bases = [base.path().to_owned()];
        clear_caches();
        assert_eq!(find_in_themes("kate", true, &bases), Some(dark48));
        assert_eq!(find_in_themes("kate", false, &bases), Some(light));
        assert_eq!(find_in_themes("spotify", true, &bases), Some(big));
        assert_eq!(find_in_themes("nosuchicon", true, &bases), None);
        Ok(())
    }

    #[test]
    fn kinds() {
        for path in ["~/icons/play.png", "/usr/share/a.svg", "logo.PNG", "~"] {
            assert_eq!(kind(path), Kind::Path, "{path}");
        }
        for name in ["firefox", "org.kde.dolphin", "media-playback-start", "F1"] {
            assert_eq!(kind(name), Kind::Name, "{name}");
        }
        for glyph in ["\u{e62b}", "★", "", "+", "A", "12", "a b"] {
            assert_eq!(kind(glyph), Kind::Glyphs, "{glyph}");
        }
        assert_eq!(max_len("/a.png"), 4096);
        assert_eq!(max_len("\u{e62b}"), 64);
    }

    #[test]
    fn fits_box() {
        assert_eq!(fit(140, 106, 70), (70, 53));
        assert_eq!(fit(16, 16, 88), (88, 88));
    }

    #[test]
    fn files_and_svg() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let svg = dir.path().join("wide.svg");
        fs::write(
            &svg,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="#f00"/></svg>"##,
        )?;
        let name = svg.to_str().ok_or_else(|| anyhow::anyhow!("path"))?;
        let img = load(name, 70, true).ok_or_else(|| anyhow::anyhow!("no icon"))?;
        assert_eq!(img.dimensions(), (70, 35));
        assert_eq!(img.get_pixel(35, 17).0, [255, 0, 0, 255]);
        assert!(load(&format!("{name}.missing.png"), 70, true).is_none());
        Ok(())
    }

    #[test]
    fn rejects_huge_images() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let ok = dir.path().join("ok.png");
        let huge = dir.path().join("huge.png");
        RgbaImage::new(MAX_DIMENSION, 1).save(&ok)?;
        RgbaImage::new(MAX_DIMENSION + 1, 1).save(&huge)?;
        assert!(decode(&ok, 70).is_ok());
        assert!(decode(&huge, 70).is_err());
        Ok(())
    }
}
