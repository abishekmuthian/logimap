use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
pub fn path() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .context("missing HOME")?;
    Ok(base.join("logimap/profiles.json"))
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Binding {
    pub title: String,
    pub shortcut: String,
    /// Glyphs, an image path or a freedesktop icon name; see `icons::kind`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icon: String,
}
pub type Page = BTreeMap<String, Binding>;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub wm_class: String,
    pub title_regex: Option<String>,
    #[serde(skip)]
    pub compiled: Option<Regex>,
}
impl Default for Rule {
    fn default() -> Self {
        Self {
            wm_class: "*".into(),
            title_regex: None,
            compiled: None,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    #[serde(rename = "match")]
    pub rule: Rule,
    pub bg_color: [u8; 3],
    pub fg_color: [u8; 3],
    pub keys: Page,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extra_pages: Vec<Page>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_font: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_font: Option<String>,
}
impl Default for Profile {
    fn default() -> Self {
        Self {
            rule: Rule::default(),
            bg_color: [30; 3],
            fg_color: [255; 3],
            keys: Page::new(),
            extra_pages: vec![],
            title_font: None,
            icon_font: None,
        }
    }
}
impl Profile {
    pub fn count(&self) -> usize {
        1 + self.extra_pages.len()
    }
    pub fn page(&self, i: usize) -> &Page {
        if i == 0 {
            &self.keys
        } else {
            &self.extra_pages[i - 1]
        }
    }
    #[cfg(any(feature = "gui", test))]
    pub fn edit(&mut self, i: usize) -> &mut Page {
        if i == 0 {
            &mut self.keys
        } else {
            &mut self.extra_pages[i - 1]
        }
    }
    #[cfg(any(feature = "gui", test))]
    pub fn remove(&mut self, i: usize) {
        if self.extra_pages.is_empty() || i >= self.count() {
            return;
        }
        if i == 0 {
            self.keys = self.extra_pages.remove(0);
        } else {
            self.extra_pages.remove(i - 1);
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub default_profile: String,
    pub profiles: IndexMap<String, Profile>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            default_profile: "default".into(),
            profiles: IndexMap::from([("default".into(), Profile::default())]),
        }
    }
}
impl Config {
    pub fn validate(&mut self) -> Result<()> {
        ensure!(self.version == 1, "unsupported config version");
        self.profiles.entry("default".into()).or_default();
        ensure!(
            self.profiles.contains_key(&self.default_profile),
            "missing default profile"
        );
        for (name, p) in &mut self.profiles {
            ensure!(!name.trim().is_empty(), "empty profile name");
            p.rule.compiled = p
                .rule
                .title_regex
                .as_deref()
                .filter(|r| !r.is_empty())
                .map(|r| {
                    RegexBuilder::new(r)
                        .case_insensitive(true)
                        .size_limit(1024 * 1024)
                        .build()
                })
                .transpose()
                .with_context(|| format!("invalid title regex in {name}"))?;
            for (field, font) in [("title_font", &p.title_font), ("icon_font", &p.icon_font)] {
                if let Some(path) = font {
                    crate::render::load_font(Some(path))
                        .with_context(|| format!("invalid {field} in {name}"))?;
                }
            }
            for page in std::iter::once(&p.keys).chain(&p.extra_pages) {
                for (k, b) in page {
                    ensure!(
                        matches!(k.as_bytes(), [b'G', b'R', b'I', b'D', b'_', b'0'..=b'8']),
                        "invalid grid key"
                    );
                    ensure!(b.title.len() <= 1024, "title too long");
                    ensure!(
                        b.icon.len() <= crate::icons::max_len(&b.icon),
                        "icon too long"
                    );
                    if !b.shortcut.is_empty() {
                        crate::inject::parse(&b.shortcut)
                            .with_context(|| format!("invalid shortcut in {name} {k}"))?;
                    }
                }
            }
        }
        Ok(())
    }
    pub fn resolve(&self, class: &str, title: &str) -> &str {
        let class = class.to_lowercase();
        for (name, p) in &self.profiles {
            if name != &self.default_profile
                && (p.rule.wm_class == "*" || p.rule.wm_class.to_lowercase() == class)
                && p.rule.compiled.as_ref().is_none_or(|r| r.is_match(title))
            {
                return name;
            }
        }
        &self.default_profile
    }
    pub fn load(path: &Path) -> Result<Self> {
        let mut data = vec![];
        use std::os::unix::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;
        ensure!(
            file.metadata()?.is_file(),
            "profile path must be a regular file"
        );
        file.take(4194305).read_to_end(&mut data)?;
        ensure!(data.len() <= 4194304, "config exceeds 4 MiB");
        let mut cfg: Self = serde_json::from_slice(&data)?;
        cfg.validate()?;
        Ok(cfg)
    }
    pub fn save(&mut self, path: &Path) -> Result<()> {
        self.validate()?;
        let dir = path.parent().context("missing config directory")?;
        fs::create_dir_all(dir)?;
        let data = serde_json::to_vec_pretty(self)?;
        ensure!(data.len() <= 4194304, "config exceeds 4 MiB");
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&data)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn persistence() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("profiles.json");
        fs::write(
            &path,
            r#"{"version":1,"profiles":{"default":{"keys":{"GRID_0":{"title":"One"}}}}}"#,
        )?;
        let mut cfg = Config::load(&path)?;
        let p = &mut cfg.profiles["default"];
        p.extra_pages = vec![Page::new(), p.keys.clone()];
        p.edit(2).entry("GRID_0".into()).or_default().title = "Three".into();
        cfg.save(&path)?;
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        let mut cfg = Config::load(&path)?;
        let p = &mut cfg.profiles["default"];
        assert_eq!(p.count(), 3);
        assert_eq!(p.keys["GRID_0"].title, "One");
        p.remove(0);
        assert!(p.keys.is_empty());
        p.remove(0);
        p.remove(0);
        assert_eq!(p.count(), 1);
        assert_eq!(p.keys["GRID_0"].title, "Three");
        cfg.version = 2;
        assert!(cfg.save(&path).is_err());
        assert_eq!(Config::load(&path)?.version, 1);
        Ok(())
    }
    #[test]
    fn icons_and_fonts() -> Result<()> {
        let plain = serde_json::to_string(&Config::default())?;
        assert!(!plain.contains("icon") && !plain.contains("font"));
        let font = crate::render::default_font_path()?;
        let mut cfg: Config = serde_json::from_str(&format!(
            r#"{{"profiles":{{"default":{{"title_font":{font:?},"icon_font":{font:?},"keys":{{"GRID_0":{{"title":"Vim","icon":""}}}}}}}}}}"#,
            font = font.to_string_lossy()
        ))?;
        cfg.validate()?;
        let back: Config = serde_json::from_str(&serde_json::to_string(&cfg)?)?;
        let p = &back.profiles["default"];
        assert_eq!(p.keys["GRID_0"].icon, "\u{e62b}");
        assert_eq!(p.title_font, p.icon_font);
        assert!(p.title_font.is_some());
        cfg.profiles["default"].icon_font = Some("/nonexistent/font.ttf".into());
        assert!(cfg.validate().is_err());
        cfg.profiles["default"].icon_font = Some("relative.ttf".into());
        assert!(cfg.validate().is_err());
        cfg.profiles["default"].icon_font = None;
        cfg.profiles["default"]
            .keys
            .entry("GRID_0".into())
            .or_default()
            .icon = "x".repeat(65);
        assert!(cfg.validate().is_err());
        Ok(())
    }
    #[test]
    fn matches() -> Result<()> {
        let mut cfg: Config = serde_json::from_str(
            r#"{"profiles":{"zed":{"match":{"wm_class":"dev.zed.Zed","title_regex":"file$"}},"other":{"match":{"wm_class":"dev.zed.zed"}}}}"#,
        )?;
        cfg.validate()?;
        assert_eq!(cfg.resolve("DEV.ZED.ZED", "FILE"), "zed");
        assert_eq!(cfg.resolve("dev.zed.zed", "a"), "other");
        assert_eq!(cfg.resolve("foo", "FILE"), "default");
        cfg.profiles["zed"].rule.title_regex = Some("[".into());
        assert!(cfg.validate().is_err());
        Ok(())
    }
}
