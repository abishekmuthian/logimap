use crate::{
    config::{Binding, Config, Profile},
    inject, render,
};
use anyhow::{Result, ensure};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Root,
    input::{Input, InputEvent, InputState},
};
use std::{path::PathBuf, sync::Arc};

#[derive(Clone)]
struct Tile(usize);
impl Render for Tile {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .p_3()
            .rounded_md()
            .bg(rgb(0x205ec9))
            .text_color(white())
            .child(format!("Key {}", self.0 + 1))
    }
}
struct Editor {
    cfg: Config,
    path: PathBuf,
    name: String,
    page: usize,
    key: usize,
    fields: Vec<Entity<InputState>>,
    new_name: Entity<InputState>,
    status: String,
    dirty: bool,
    closing: bool,
    confirming: Option<String>,
    root: FocusHandle,
    recording: bool,
    focus: FocusHandle,
    tiles: Vec<Arc<Image>>,
    subscriptions: Vec<Subscription>,
}
fn color(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}
fn parse_color(value: &str) -> Result<[u8; 3]> {
    let hex = value.trim().trim_start_matches('#');
    ensure!(
        hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "Use #RRGGBB colors"
    );
    let [_, r, g, b] = u32::from_str_radix(hex, 16)?.to_be_bytes();
    Ok([r, g, b])
}
fn swap(profile: &mut Profile, page: usize, from: usize, to: usize) {
    let map = profile.edit(page);
    let a = format!("GRID_{from}");
    let b = format!("GRID_{to}");
    let first = map.remove(&a);
    let second = map.remove(&b);
    if let Some(v) = second {
        map.insert(a, v);
    }
    if let Some(v) = first {
        map.insert(b, v);
    }
}
fn shortcut(key: &str, m: Modifiers) -> String {
    let mut parts = vec![];
    if m.control {
        parts.push("ctrl");
    }
    if m.alt {
        parts.push("alt");
    }
    if m.shift {
        parts.push("shift");
    }
    if m.platform {
        parts.push("logo");
    }
    let key = match key {
        "," => "comma",
        "+" => {
            if !m.shift {
                parts.push("shift");
            }
            "equal"
        }
        _ => key,
    };
    parts.push(key);
    parts.join("+")
}
impl Editor {
    fn load(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.recording = false;
        self.closing = false;
        self.confirming = None;
        self.subscriptions.clear();
        let p = &self.cfg.profiles[&self.name];
        let binding = p
            .page(self.page)
            .get(&format!("GRID_{}", self.key))
            .cloned()
            .unwrap_or_default();
        self.fields = [
            binding.title,
            binding.shortcut,
            p.rule.wm_class.clone(),
            p.rule.title_regex.clone().unwrap_or_default(),
            color(p.bg_color),
            color(p.fg_color),
        ]
        .into_iter()
        .map(|v| cx.new(|cx| InputState::new(w, cx).default_value(v)))
        .collect();
        for field in &self.fields {
            self.subscriptions
                .push(cx.subscribe(field, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.dirty = true;
                        this.confirming = None;
                        this.closing = false;
                        this.status = match this.flush(cx) {
                            Ok(()) => "Unsaved changes".into(),
                            Err(e) => e.to_string(),
                        };
                        cx.notify();
                    }
                }));
        }
        self.refresh();
        cx.notify();
    }
    fn refresh(&mut self) {
        match render::tiles(&self.cfg.profiles[&self.name], self.page) {
            Ok(v) => {
                self.tiles = v
                    .into_iter()
                    .map(|data| Arc::new(Image::from_bytes(ImageFormat::Jpeg, data)))
                    .collect()
            }
            Err(e) => self.status = e.to_string(),
        }
    }
    fn flush(&mut self, cx: &App) -> Result<()> {
        let value = |i: usize| self.fields[i].read(cx).value().to_string();
        let b = Binding {
            title: value(0),
            shortcut: value(1),
        };
        ensure!(b.title.len() <= 1024, "Title too long");
        if !b.shortcut.is_empty() {
            inject::parse(&b.shortcut)?;
        }
        let bg = parse_color(&value(4))?;
        let fg = parse_color(&value(5))?;
        let p = &mut self.cfg.profiles[&self.name];
        let k = format!("GRID_{}", self.key);
        let changed = p.page(self.page).get(&k).cloned().unwrap_or_default() != b
            || p.bg_color != bg
            || p.fg_color != fg;
        if b == Binding::default() {
            p.edit(self.page).remove(&k);
        } else {
            p.edit(self.page).insert(k, b);
        }
        p.rule.wm_class = value(2);
        p.rule.title_regex = Some(value(3)).filter(|s| !s.is_empty());
        p.bg_color = bg;
        p.fg_color = fg;
        if changed {
            self.refresh();
        }
        Ok(())
    }
    fn capture(&mut self, key: &str, m: Modifiers, w: &mut Window, cx: &mut Context<Self>) {
        let text = shortcut(key, m);
        if inject::parse(&text).is_err() {
            self.status = "Unsupported shortcut".into();
            return;
        }
        self.recording = false;
        self.fields[1].update(cx, |f, cx| f.set_value(text, w, cx));
        cx.notify();
    }
    fn action(&mut self, action: &str, w: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        self.recording = false;
        let confirmed = self.confirming.take();
        if matches!(action, "Delete page" | "Delete profile")
            && confirmed.as_deref() != Some(action)
        {
            self.confirming = Some(action.to_owned());
            self.status = format!("Click {action} again to confirm");
            return Ok(());
        }
        if action == "Clear" {
            self.cfg.profiles[&self.name]
                .edit(self.page)
                .remove(&format!("GRID_{}", self.key));
            self.dirty = true;
            self.load(w, cx);
            return Ok(());
        }
        self.flush(cx)?;
        let n = self.cfg.profiles[&self.name].count();
        match action {
            "Save" => {
                self.cfg.save(&self.path)?;
                self.dirty = false;
                self.closing = false;
                self.status = "Saved".into();
                return Ok(());
            }
            "Record" => {
                self.recording = true;
                self.focus.focus(w);
                return Ok(());
            }
            "Preview on device" => {
                let tiles = render::tiles(&self.cfg.profiles[&self.name], self.page)?;
                self.status = "Sending preview…".into();
                cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { crate::paint(&mut logilinux::Keypad::open()?, &tiles) })
                        .await;
                    let _ = view.update(cx, |this, cx| {
                        this.status =
                            result.map_or_else(|e| e.to_string(), |_| "Preview sent".into());
                        cx.notify();
                    });
                })
                .detach();
                return Ok(());
            }
            "Previous" => self.page = (self.page + n - 1) % n,
            "Next" => self.page = (self.page + 1) % n,
            "Add page" => {
                self.cfg.profiles[&self.name]
                    .extra_pages
                    .push(Default::default());
                self.page = n;
                self.dirty = true;
            }
            "Delete page" => {
                ensure!(n > 1, "Keep at least one page");
                self.cfg.profiles[&self.name].remove(self.page);
                self.page = self.page.min(n - 2);
                self.dirty = true;
            }
            "New" | "Duplicate" => {
                let name = self.new_name.read(cx).value().trim().to_owned();
                ensure!(
                    !name.is_empty() && !self.cfg.profiles.contains_key(&name),
                    "Enter an unused profile name"
                );
                let p = if action == "New" {
                    Profile::default()
                } else {
                    self.cfg.profiles[&self.name].clone()
                };
                self.cfg.profiles.insert(name.clone(), p);
                self.name = name;
                self.page = 0;
                self.dirty = true;
                self.new_name.update(cx, |f, cx| f.set_value("", w, cx));
            }
            "Delete profile" => {
                ensure!(
                    self.name != "default" && self.name != self.cfg.default_profile,
                    "Cannot delete default profile"
                );
                self.cfg.profiles.shift_remove(&self.name);
                self.name = self.cfg.default_profile.clone();
                self.page = 0;
                self.dirty = true;
            }
            _ => {}
        }
        self.status = if self.dirty {
            "Unsaved changes"
        } else {
            "Ready"
        }
        .into();
        self.load(w, cx);
        Ok(())
    }
    fn button(&self, label: &'static str, cx: &Context<Self>) -> impl IntoElement {
        let accent = label == "Save";
        div()
            .id(label)
            .cursor_pointer()
            .rounded_md()
            .px_3()
            .py_2()
            .text_sm()
            .bg(if accent {
                rgb(0x205ec9).into()
            } else {
                cx.theme().secondary
            })
            .when(accent, |b| b.text_color(white()))
            .hover(|s| s.bg(rgb(0x3674ce)).text_color(white()))
            .child(label)
            .on_click(cx.listener(move |this, _, w, cx| {
                if let Err(e) = this.action(label, w, cx) {
                    this.status = format!("{e:#}");
                }
                cx.notify();
            }))
    }
}
impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = || {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .rounded_lg()
                .bg(cx.theme().muted)
        };
        let row = || div().flex().items_center().gap_2();
        let field = |i: usize, label: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .text_sm()
                .child(label)
                .child(Input::new(&self.fields[i]))
        };
        let mut profiles = panel()
            .w(px(218.))
            .child("Profiles")
            .child(Input::new(&self.new_name))
            .child(
                row()
                    .child(self.button("New", cx))
                    .child(self.button("Duplicate", cx)),
            );
        for (i, name) in self.cfg.profiles.keys().enumerate() {
            let name = name.clone();
            profiles = profiles.child(
                div()
                    .id(("profile", i))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .when(name == self.name, |d| {
                        d.bg(rgb(0x205ec9)).text_color(white())
                    })
                    .child(name.clone())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if let Err(e) = this.flush(cx) {
                            this.status = e.to_string();
                            cx.notify();
                            return;
                        }
                        this.name = name.clone();
                        this.page = 0;
                        this.key = 0;
                        this.load(w, cx);
                    })),
            );
        }
        profiles = profiles.child(self.button("Delete profile", cx));
        let count = self.cfg.profiles[&self.name].count();
        let mut grid = panel().items_center().child(
            row()
                .child(self.button("Previous", cx))
                .child(format!("Page {} / {count}", self.page + 1))
                .child(self.button("Next", cx)),
        );
        for r in 0..3 {
            let mut line = row();
            for i in r * 3..r * 3 + 3 {
                line = line.child(
                    div()
                        .id(("tile", i))
                        .size(px(124.))
                        .border_3()
                        .border_color(if self.key == i {
                            rgb(0x438eff)
                        } else {
                            rgb(0x262c34)
                        })
                        .rounded_md()
                        .overflow_hidden()
                        .cursor_pointer()
                        .when_some(self.tiles.get(i).cloned(), |d, t| {
                            d.child(img(t).size(px(118.)))
                        })
                        .on_click(cx.listener(move |this, _, w, cx| {
                            if let Err(e) = this.flush(cx) {
                                this.status = e.to_string();
                                cx.notify();
                                return;
                            }
                            this.key = i;
                            this.load(w, cx);
                        }))
                        .on_drag(Tile(i), |tile, _, _, cx| cx.new(|_| tile.clone()))
                        .on_drop(cx.listener(move |this, tile: &Tile, w, cx| {
                            if tile.0 == i || this.flush(cx).is_err() {
                                return;
                            }
                            swap(&mut this.cfg.profiles[&this.name], this.page, tile.0, i);
                            this.key = i;
                            this.dirty = true;
                            this.load(w, cx);
                        })),
                );
            }
            grid = grid.child(line);
        }
        grid = grid
            .child(
                row()
                    .child(self.button("Add page", cx))
                    .child(self.button("Delete page", cx)),
            )
            .child(self.button("Preview on device", cx));
        let mut details = panel()
            .w(px(305.))
            .child(format!("Key {}", self.key + 1))
            .child(field(0, "Title"))
            .child(field(1, "Shortcut"));
        if self.recording {
            details = details.child(
                div()
                    .track_focus(&self.focus)
                    .p_3()
                    .bg(rgb(0x205ec9))
                    .text_color(white())
                    .child("Press a key or click here")
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                        this.capture(&e.keystroke.key, e.keystroke.modifiers, w, cx);
                        cx.stop_propagation();
                    }))
                    .on_any_mouse_down(cx.listener(|this, e: &MouseDownEvent, w, cx| {
                        let key = match e.button {
                            MouseButton::Left => "mouse_left",
                            MouseButton::Right => "mouse_right",
                            MouseButton::Middle => "mouse_middle",
                            MouseButton::Navigate(NavigationDirection::Back) => "mouse_back",
                            MouseButton::Navigate(NavigationDirection::Forward) => "mouse_forward",
                        };
                        this.capture(key, e.modifiers, w, cx);
                        cx.stop_propagation();
                    })),
            );
        }
        details = details
            .child(
                row()
                    .child(self.button("Record", cx))
                    .child(self.button("Clear", cx)),
            )
            .child(field(2, "Window class"))
            .child(field(3, "Title regex"))
            .child(field(4, "Background"))
            .child(field(5, "Text color"));
        div()
            .id("editor")
            .track_focus(&self.root)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                if this.recording || !e.keystroke.modifiers.control {
                    return;
                }
                let action = match e.keystroke.key.as_str() {
                    "s" => "Save",
                    "pageup" => "Previous",
                    "pagedown" => "Next",
                    _ => return,
                };
                if let Err(err) = this.action(action, w, cx) {
                    this.status = err.to_string();
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .size_full()
            .overflow_scroll()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_5()
                    .child(
                        row()
                            .justify_between()
                            .child(div().text_xl().child(if self.dirty {
                                "Logimap •"
                            } else {
                                "Logimap"
                            }))
                            .child(self.status.clone())
                            .child(self.button("Save", cx)),
                    )
                    .child(
                        row()
                            .items_start()
                            .gap_4()
                            .child(profiles)
                            .child(grid)
                            .child(details),
                    ),
            )
    }
}
pub fn run(cfg: Config, path: PathBuf) -> Result<()> {
    Application::new().run(move |cx| {
        gpui_component::init(cx);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1070.), px(760.)), cx);
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |w, cx| {
                w.set_window_title("Logimap");
                let view = cx.new(|cx| {
                    let focus = cx.focus_handle();
                    cx.observe_window_activation(w, |this: &mut Editor, w, cx| {
                        if !w.is_window_active() {
                            this.recording = false;
                            cx.notify();
                        }
                    })
                    .detach();
                    cx.on_blur(&focus, w, |this: &mut Editor, _, cx| {
                        this.recording = false;
                        cx.notify();
                    })
                    .detach();
                    let mut editor = Editor {
                        name: cfg.default_profile.clone(),
                        cfg,
                        path,
                        page: 0,
                        key: 0,
                        fields: vec![],
                        new_name: cx
                            .new(|cx| InputState::new(w, cx).placeholder("New profile name")),
                        status: if logilinux::keypads().is_ok_and(|p| !p.is_empty()) {
                            "Keypad detected"
                        } else {
                            "Keypad offline"
                        }
                        .into(),
                        dirty: false,
                        closing: false,
                        confirming: None,
                        root: cx.focus_handle(),
                        recording: false,
                        focus,
                        tiles: vec![],
                        subscriptions: vec![],
                    };
                    editor.load(w, cx);
                    editor
                });
                let weak = view.downgrade();
                w.on_window_should_close(cx, move |_, cx| {
                    weak.update(cx, |this, cx| {
                        if !this.dirty || this.closing {
                            return true;
                        }
                        this.closing = true;
                        this.status = "Unsaved changes. Close again to discard.".into();
                        cx.notify();
                        false
                    })
                    .unwrap_or(true)
                });
                cx.new(|cx| Root::new(view, w, cx))
            },
        );
        if let Err(e) = result {
            eprintln!("Window failed: {e}");
            cx.quit();
        } else {
            cx.activate(true);
        }
    });
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::{Binding, Modifiers, Profile, shortcut, swap};
    #[test]
    fn rearrange() {
        let mut p = Profile::default();
        p.extra_pages.push(Default::default());
        for i in 0..2 {
            p.edit(1).insert(
                format!("GRID_{i}"),
                Binding {
                    title: i.to_string(),
                    shortcut: format!("f{}", i + 1),
                },
            );
        }
        swap(&mut p, 1, 0, 1);
        swap(&mut p, 1, 1, 8);
        assert_eq!(p.page(1)["GRID_0"].shortcut, "f2");
        assert_eq!(p.page(1)["GRID_8"].title, "0");
        assert!(!p.page(1).contains_key("GRID_1"));
        assert!(p.keys.is_empty());
    }
    #[test]
    fn recording() {
        assert_eq!(
            shortcut(
                "mouse_back",
                Modifiers {
                    control: true,
                    ..Default::default()
                }
            ),
            "ctrl+mouse_back"
        );
        assert_eq!(shortcut(",", Modifiers::default()), "comma");
    }
}
