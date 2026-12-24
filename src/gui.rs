use crate::{
    config::{Binding, Config, Profile},
    icons, inject, render,
};
use anyhow::{Result, ensure};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Root,
    input::{Input, InputEvent, InputState},
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
    tooltip::Tooltip,
};
use std::{cell::Cell, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

const EDGE_WIDTH: Pixels = px(16.);
const PAGE_HOVER_DELAY: Duration = Duration::from_millis(400);
/// How long typing must pause before the grid preview is redrawn. Looking up
/// an icon name no theme has scans the icon theme folders, so each keystroke
/// would otherwise start a scan for the partial name.
const PREVIEW_DELAY: Duration = Duration::from_millis(250);

#[derive(Clone, PartialEq, Eq)]
struct Tile {
    profile: String,
    page: usize,
    key: usize,
}

impl Render for Tile {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .p_3()
            .rounded_md()
            .bg(rgb(0x205ec9))
            .text_color(white())
            .child(format!("Key {}", self.key + 1))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PageEdge {
    Left,
    Right,
}

impl PageEdge {
    fn at(bounds: Bounds<Pixels>, position: Point<Pixels>) -> Option<Self> {
        if !bounds.contains(&position) {
            return None;
        }
        if position.x < bounds.left() + EDGE_WIDTH {
            Some(Self::Left)
        } else if position.x >= bounds.right() - EDGE_WIDTH {
            Some(Self::Right)
        } else {
            None
        }
    }

    fn adjacent(self, page: usize, count: usize) -> usize {
        match self {
            Self::Left => (page + count - 1) % count,
            Self::Right => (page + 1) % count,
        }
    }
}

/// An entry in a font selector. An empty value means the default font.
#[derive(Clone)]
struct FontChoice {
    label: SharedString,
    value: String,
}

impl SelectItem for FontChoice {
    type Value = String;
    fn title(&self) -> SharedString {
        self.label.clone()
    }
    fn value(&self) -> &String {
        &self.value
    }
}

type FontSelect = SelectState<SearchableVec<FontChoice>>;

fn font_choices(current: Option<&str>, default: &str) -> Vec<FontChoice> {
    let installed = render::system_fonts();
    let mut items = vec![FontChoice {
        label: default.to_owned().into(),
        value: String::new(),
    }];
    if let Some(c) = current.filter(|c| !installed.iter().any(|f| f.name == *c)) {
        items.push(FontChoice {
            label: format!("{c} (not in font list)").into(),
            value: c.to_owned(),
        });
    }
    items.extend(installed.iter().map(|f| FontChoice {
        label: f.name.clone().into(),
        value: f.name.clone(),
    }));
    items
}

fn font_select(
    current: Option<&str>,
    default: &str,
    w: &mut Window,
    cx: &mut App,
) -> Entity<FontSelect> {
    let items = SearchableVec::new(font_choices(current, default));
    let selected = current.unwrap_or_default().to_owned();
    cx.new(|cx| {
        let mut state = SelectState::new(items, None, w, cx).searchable(true);
        state.set_selected_value(&selected, w, cx);
        state
    })
}

struct TileDrag {
    source: Tile,
    can_turn_page: bool,
    edge: Option<PageEdge>,
    page_turn: Option<Task<()>>,
}

struct Editor {
    cfg: Config,
    path: PathBuf,
    name: String,
    page: usize,
    key: usize,
    fields: Vec<Entity<InputState>>,
    /// Title font and icon font selectors.
    fonts: Vec<Entity<FontSelect>>,
    new_name: Entity<InputState>,
    status: String,
    dirty: bool,
    closing: bool,
    confirming: Option<String>,
    root: FocusHandle,
    recording: bool,
    focus: FocusHandle,
    tiles: Vec<Arc<Image>>,
    /// The pending grid redraw; replacing it cancels the previous one.
    preview: Option<Task<()>>,
    grid_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    drag: Option<TileDrag>,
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
fn swap(profile: &mut Profile, from: (usize, usize), to: (usize, usize)) -> bool {
    if from == to {
        return false;
    }
    let (from_page, from_key) = from;
    let (to_page, to_key) = to;
    let a = format!("GRID_{from_key}");
    let b = format!("GRID_{to_key}");
    let first = profile.edit(from_page).remove(&a);
    let second = profile.edit(to_page).remove(&b);
    let changed = first != second;
    if let Some(v) = second {
        profile.edit(from_page).insert(a, v);
    }
    if let Some(v) = first {
        profile.edit(to_page).insert(b, v);
    }
    changed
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
    fn begin_tile_drag(&mut self, tile: &Tile, w: &mut Window, cx: &mut Context<Self>) {
        self.drag = None;
        if tile.profile != self.name || tile.page != self.page {
            return;
        }
        if let Err(err) = self.flush(cx) {
            self.status = err.to_string();
            cx.notify();
            return;
        }
        let profile = &self.cfg.profiles[&self.name];
        let can_turn_page = profile.count() > 1
            && profile
                .page(tile.page)
                .get(&format!("GRID_{}", tile.key))
                .is_some_and(|binding| *binding != Binding::default());
        self.drag = Some(TileDrag {
            source: tile.clone(),
            can_turn_page,
            edge: None,
            page_turn: None,
        });
        self.update_drag_edge(tile, w, cx);
        cx.notify();
    }

    fn update_drag_edge(&mut self, tile: &Tile, w: &Window, cx: &mut Context<Self>) {
        let edge = self
            .grid_bounds
            .get()
            .and_then(|bounds| PageEdge::at(bounds, w.mouse_position()));
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        if drag.source != *tile || !drag.can_turn_page || drag.edge == edge {
            return;
        }
        drag.edge = edge;
        drag.page_turn = edge.map(|edge| {
            cx.spawn_in(w, async move |view, cx| {
                cx.background_executor().timer(PAGE_HOVER_DELAY).await;
                let _ = cx.update(|w, cx| {
                    let _ = view.update(cx, |this, cx| this.turn_drag_page(edge, w, cx));
                });
            })
        });
        cx.notify();
    }

    fn turn_drag_page(&mut self, edge: PageEdge, w: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        if drag.edge != Some(edge)
            || !cx.has_active_drag()
            || !w.is_window_active()
            || self
                .grid_bounds
                .get()
                .and_then(|bounds| PageEdge::at(bounds, w.mouse_position()))
                != Some(edge)
        {
            return;
        }
        if let Err(err) = self.flush(cx) {
            self.status = err.to_string();
            cx.notify();
            return;
        }
        let count = self.cfg.profiles[&self.name].count();
        self.page = edge.adjacent(self.page, count);
        self.load(w, cx);
    }

    fn release_tile_drag(&mut self, event: &MouseUpEvent, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(drag) = self.drag.as_mut() {
            drag.page_turn = None;
            if event.button != MouseButton::Left {
                self.drag = None;
                cx.notify();
                return;
            }
            // GPUI delivers a tile drop after the capture phase of this mouse release.
            cx.defer_in(w, |this, _, cx| {
                this.drag = None;
                cx.notify();
            });
        }
    }

    fn drop_tile(&mut self, tile: &Tile, key: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        if drag.source != *tile || tile.profile != self.name {
            return;
        }
        if let Err(err) = self.flush(cx) {
            self.status = err.to_string();
            cx.notify();
            return;
        }
        if swap(
            &mut self.cfg.profiles[&self.name],
            (tile.page, tile.key),
            (self.page, key),
        ) {
            self.dirty = true;
            self.status = "Unsaved changes".into();
        }
        self.key = key;
        self.load(w, cx);
    }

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
            binding.icon,
        ]
        .into_iter()
        .map(|v| cx.new(|cx| InputState::new(w, cx).default_value(v)))
        .collect();
        let (title_font, icon_font) = (p.title_font.clone(), p.icon_font.clone());
        self.fonts = vec![
            font_select(title_font.as_deref(), "Default (DejaVu Sans Bold)", w, cx),
            font_select(icon_font.as_deref(), "Same as title font", w, cx),
        ];
        for field in &self.fields {
            self.subscriptions
                .push(cx.subscribe(field, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.edited(true, cx);
                    }
                }));
        }
        for font in &self.fonts {
            self.subscriptions.push(cx.subscribe(
                font,
                |this, _, _: &SelectEvent<SearchableVec<FontChoice>>, cx| {
                    let p = &this.cfg.profiles[&this.name];
                    let before = (p.title_font.clone(), p.icon_font.clone());
                    this.edited(false, cx);
                    let p = &this.cfg.profiles[&this.name];
                    if before != (p.title_font.clone(), p.icon_font.clone()) {
                        this.dirty = true;
                        this.status = "Unsaved changes".into();
                    }
                },
            ));
        }
        self.refresh(Duration::ZERO, cx);
        cx.notify();
    }
    /// Applies editor fields to the profile after a change.
    fn edited(&mut self, mark_dirty: bool, cx: &mut Context<Self>) {
        self.dirty |= mark_dirty;
        self.confirming = None;
        self.closing = false;
        match self.flush(cx) {
            Ok(()) if self.dirty => self.status = "Unsaved changes".into(),
            Ok(()) => {}
            Err(e) => self.status = e.to_string(),
        }
        cx.notify();
    }
    /// Redraws the grid preview after `delay`, off the UI thread, so icon
    /// lookups and image decoding never block typing.
    fn refresh(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let profile = self.cfg.profiles[&self.name].clone();
        let page = self.page;
        self.preview = Some(cx.spawn(async move |view, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let tiles = cx
                .background_executor()
                .spawn(async move { render::tiles(&profile, page) })
                .await;
            let _ = view.update(cx, |this, cx| {
                match tiles {
                    Ok(v) => {
                        this.tiles = v
                            .into_iter()
                            .map(|data| Arc::new(Image::from_bytes(ImageFormat::Jpeg, data)))
                            .collect()
                    }
                    Err(e) => this.status = e.to_string(),
                }
                cx.notify();
            });
        }));
    }
    fn flush(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let value = |i: usize| self.fields[i].read(cx).value().to_string();
        let b = Binding {
            title: value(0),
            shortcut: value(1),
            icon: value(6),
        };
        ensure!(b.title.len() <= 1024, "Title too long");
        ensure!(b.icon.len() <= icons::max_len(&b.icon), "Icon too long");
        if !b.shortcut.is_empty() {
            inject::parse(&b.shortcut)?;
        }
        let bg = parse_color(&value(4))?;
        let fg = parse_color(&value(5))?;
        let font = |i: usize| -> Result<Option<String>> {
            let name = self.fonts[i]
                .read(cx)
                .selected_value()
                .filter(|s| !s.is_empty())
                .cloned();
            if let Some(name) = &name {
                render::load_font(Some(name))?;
            }
            Ok(name)
        };
        let title_font = font(0)?;
        let icon_font = font(1)?;
        let p = &mut self.cfg.profiles[&self.name];
        let k = format!("GRID_{}", self.key);
        let changed = p.page(self.page).get(&k).cloned().unwrap_or_default() != b
            || p.bg_color != bg
            || p.fg_color != fg
            || p.title_font != title_font
            || p.icon_font != icon_font;
        if b == Binding::default() {
            p.edit(self.page).remove(&k);
        } else {
            p.edit(self.page).insert(k, b);
        }
        p.rule.wm_class = value(2);
        p.rule.title_regex = Some(value(3)).filter(|s| !s.is_empty());
        p.bg_color = bg;
        p.fg_color = fg;
        p.title_font = title_font;
        p.icon_font = icon_font;
        if changed {
            self.refresh(PREVIEW_DELAY, cx);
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
        self.drag = None;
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
                let frame = render::screen_frame(&self.cfg.profiles[&self.name], self.page)?;
                self.status = "Sending preview…".into();
                cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { crate::paint(&mut logilinux::Keypad::open()?, &frame) })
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
            "Previous" => self.page = PageEdge::Left.adjacent(self.page, n),
            "Next" => self.page = PageEdge::Right.adjacent(self.page, n),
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
        let theme = cx.theme();
        let (background, foreground, border, hover, pressed) = if label == "Save" {
            (
                rgb(0x205ec9).into(),
                white(),
                rgb(0x205ec9).into(),
                rgb(0x194eae).into(),
                rgb(0x153f8c).into(),
            )
        } else {
            let destructive = matches!(label, "Delete page" | "Delete profile" | "Clear");
            let (foreground, border) = if destructive {
                let red = if theme.mode.is_dark() {
                    rgb(0xfca5a5).into()
                } else {
                    rgb(0xb91c1c).into()
                };
                (red, red)
            } else {
                (theme.foreground, theme.muted_foreground)
            };
            let background = theme.background;
            (
                background,
                foreground,
                border,
                background.blend(foreground.opacity(0.07)),
                background.blend(foreground.opacity(0.14)),
            )
        };
        div()
            .id(label)
            .cursor_pointer()
            .rounded_md()
            .border_1()
            .border_color(border)
            .px_3()
            .py_2()
            .text_sm()
            .bg(background)
            .text_color(foreground)
            .hover(|s| s.bg(hover))
            .active(|s| s.bg(pressed))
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let profiles_width = px(218.);
        let tile_size = px(124.);
        let details_width = px(305.);
        let row_gap = rems(0.5);
        let panel_gap = rems(1.);
        let padding = rems(1.25);
        let panel = || {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .rounded_lg()
                .bg(cx.theme().muted)
        };
        let row = || div().flex().items_center().gap(row_gap);
        let info_icon = || {
            let color = cx.theme().muted_foreground;
            div()
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .size(px(14.))
                .rounded_full()
                .border_1()
                .border_color(color)
                .text_color(color)
                .text_size(px(10.))
                .line_height(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .child("i")
        };
        let field_container = |id: ElementId, help: &'static str| {
            div()
                .id(id)
                .tooltip(move |w, cx| {
                    Tooltip::element(move |_, _| div().w(px(280.)).whitespace_normal().child(help))
                        .max_w(px(300.))
                        .build(w, cx)
                })
                .on_hover(|hovered, w, _| {
                    // GPUI checks tooltip visibility when drawing the next frame.
                    if !hovered {
                        w.refresh();
                    }
                })
        };
        let field = |i: usize, label: &'static str, help: &'static str| {
            field_container(("editor-field", i).into(), help)
                .flex()
                .flex_col()
                .gap_1()
                .text_sm()
                .child(row().child(label).child(info_icon()))
                .child(Input::new(&self.fields[i]))
        };
        let font_field = |i: usize, label: &'static str, help: &'static str| {
            field_container(("font-field", i).into(), help)
                .flex()
                .flex_col()
                .gap_1()
                .text_sm()
                .child(row().child(label).child(info_icon()))
                .child(
                    Select::new(&self.fonts[i])
                        .search_placeholder("Search installed fonts")
                        .menu_width(px(320.)),
                )
        };
        let mut profiles = panel()
            .w(profiles_width)
            .child("Profiles")
            .child(
                field_container(
                    "new-profile-name-field".into(),
                    "Enter a unique name, then click New or Duplicate.",
                )
                .child(Input::new(&self.new_name).suffix(info_icon())),
            )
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
                        this.drag = None;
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
        let grid = panel().px_0().items_center().child(
            row()
                .child(self.button("Previous", cx))
                .child(format!("Page {} / {count}", self.page + 1))
                .child(self.button("Next", cx)),
        );
        let mut tiles = div().flex().flex_col().gap_3();
        for r in 0..3 {
            let mut line = row();
            for i in r * 3..r * 3 + 3 {
                let editor = cx.weak_entity();
                let source = Tile {
                    profile: self.name.clone(),
                    page: self.page,
                    key: i,
                };
                line = line.child(
                    div()
                        .id(("tile", i))
                        .size(tile_size)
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
                        .on_drag(source, move |tile, _, w, cx| {
                            let _ = editor.update(cx, |this, cx| this.begin_tile_drag(tile, w, cx));
                            cx.new(|_| tile.clone())
                        })
                        .on_drop(cx.listener(move |this, tile: &Tile, w, cx| {
                            this.drop_tile(tile, i, w, cx);
                        })),
                );
            }
            tiles = tiles.child(line);
        }
        let edge = |side, arrow| {
            let drag = self.drag.as_ref().filter(|drag| drag.can_turn_page);
            div()
                .w(EDGE_WIDTH)
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .text_color(cx.theme().muted_foreground)
                .when(drag.is_some(), |d| d.child(arrow))
                .when(drag.is_some_and(|drag| drag.edge == Some(side)), |d| {
                    d.bg(cx.theme().primary)
                        .text_color(cx.theme().primary_foreground)
                })
        };
        let grid_bounds = self.grid_bounds.clone();
        let grid = grid
            .child(
                div()
                    .relative()
                    .flex()
                    .on_drag_move(cx.listener(|this, e: &DragMoveEvent<Tile>, w, cx| {
                        let tile = e.drag(cx).clone();
                        this.update_drag_edge(&tile, w, cx);
                    }))
                    .child(edge(PageEdge::Left, "‹"))
                    .child(tiles)
                    .child(edge(PageEdge::Right, "›"))
                    .child(
                        canvas(
                            move |bounds, _, _| grid_bounds.set(Some(bounds)),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    ),
            )
            .child(
                row()
                    .child(self.button("Add page", cx))
                    .child(self.button("Delete page", cx)),
            )
            .child(self.button("Preview on device", cx));
        let mut details = panel()
            .w(details_width)
            .child(format!("Key {}", self.key + 1))
            .child(field(0, "Title", "Text shown on the selected keypad key’s LCD."))
            .child(field(
                6,
                "Icon",
                "Optional icon drawn above the title. Paste a glyph, for example a Nerd Font \
                 icon, and set the Icon font below to a font that contains it. Or use an image \
                 path (PNG, JPEG, WebP, GIF or SVG; ~ is your home folder) or an icon name from \
                 your icon theme, for example firefox or media-playback-start.",
            ))
            .child(field(
                1,
                "Shortcut",
                "Type a shortcut or use Record. Use + for keys or buttons pressed together and commas \
                 for steps in order. Use @500 to hold an input for 500 ms or wait:300 to pause for 300 ms.",
            ));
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
            .child(field(
                2,
                "Window class",
                "Match the active window’s application class, for example org.mozilla.firefox. \
                 Use * to match any class. To find the class name, use Detect Window Properties \
                 in KDE’s Window Rules and click the target window.",
            ))
            .child(field(
                3,
                "Title regex",
                "Optional case-insensitive pattern for the active window’s title, for example Firefox$. \
                 Leave blank to match any title.",
            ))
            .child(field(
                4,
                "Background",
                "Key background color for all pages in this profile. Use #RRGGBB, for example #1e1e1e.",
            ))
            .child(field(
                5,
                "Text color",
                "Key text color for all pages in this profile. Use #RRGGBB, for example #ffffff.",
            ))
            .child(font_field(
                0,
                "Title font",
                "Installed font for titles in this profile. Type to search. \
                 Restart the editor after installing new fonts.",
            ))
            .child(font_field(
                1,
                "Icon font",
                "Installed font for icons in this profile, for example Symbols Nerd Font. \
                 Missing glyphs fall back to the other font.",
            ));
        let rem_size = window.rem_size();
        let header_width = window.viewport_size().width - padding.to_pixels(rem_size) * 2.;
        let grid_width = tile_size * 3. + EDGE_WIDTH * 2. + row_gap.to_pixels(rem_size) * 2.;
        let panels_width =
            profiles_width + grid_width + details_width + panel_gap.to_pixels(rem_size) * 2.;
        let min_side_width = rems(8.5).to_pixels(rem_size);
        let save_space = rems(4.).to_pixels(rem_size);
        // Leave room for the centered status even when the window is much wider than the panels.
        let max_side_width = (header_width / 2. - rems(5.).to_pixels(rem_size)).max(min_side_width);
        let save_inset = (header_width - panels_width).clamp(px(0.), max_side_width - save_space);
        let header_side = || {
            div()
                .w(min_side_width.max(save_space + save_inset))
                .flex_shrink_0()
        };
        div()
            .id("editor")
            .track_focus(&self.root)
            .capture_any_mouse_up(cx.listener(Self::release_tile_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release_tile_drag))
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
                    .p(padding)
                    .child(
                        row()
                            .child(
                                header_side()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(div().flex_shrink_0().text_xl().child(if self.dirty {
                                        "Logimap •"
                                    } else {
                                        "Logimap"
                                    }))
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_ellipsis()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(concat!("v", env!("CARGO_PKG_VERSION"))),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_center()
                                    .child(self.status.clone()),
                            )
                            .child(
                                header_side()
                                    .flex()
                                    .pr(save_inset)
                                    .justify_end()
                                    .child(self.button("Save", cx)),
                            ),
                    )
                    .child(
                        row()
                            .items_start()
                            .gap(panel_gap)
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
                app_id: Some("logimap".into()),
                ..Default::default()
            },
            |w, cx| {
                w.set_window_title("Logimap");
                let view = cx.new(|cx| {
                    let focus = cx.focus_handle();
                    cx.observe_window_activation(w, |this: &mut Editor, w, cx| {
                        if !w.is_window_active() {
                            this.recording = false;
                            this.drag = None;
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
                        fonts: vec![],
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
                        preview: None,
                        grid_bounds: Rc::default(),
                        drag: None,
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
    use super::{Binding, Modifiers, PageEdge, Profile, shortcut, swap};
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
                    ..Default::default()
                },
            );
        }
        assert!(swap(&mut p, (1, 0), (1, 1)));
        assert!(swap(&mut p, (1, 1), (1, 8)));
        assert_eq!(p.page(1)["GRID_0"].shortcut, "f2");
        assert_eq!(p.page(1)["GRID_8"].title, "0");
        assert!(!p.page(1).contains_key("GRID_1"));
        assert!(p.keys.is_empty());
    }
    #[test]
    fn rearrange_between_pages() {
        let mut p = Profile::default();
        p.extra_pages.resize_with(2, Default::default);
        let first = Binding {
            title: "First".into(),
            shortcut: "f1".into(),
            icon: "\u{e62b}".into(),
        };
        let second = Binding {
            title: "Second".into(),
            shortcut: "f2".into(),
            ..Default::default()
        };
        p.edit(0).insert("GRID_0".into(), first.clone());
        p.edit(1).insert("GRID_0".into(), second.clone());

        assert!(swap(&mut p, (0, 0), (1, 0)));
        assert_eq!(p.page(0)["GRID_0"], second);
        assert_eq!(p.page(1)["GRID_0"], first);
        assert!(!swap(&mut p, (1, 0), (1, 0)));

        assert!(swap(&mut p, (1, 0), (2, 8)));
        assert!(p.page(1).is_empty());
        assert_eq!(p.page(2)["GRID_8"], first);
        assert!(!swap(&mut p, (1, 0), (2, 0)));
    }
    #[test]
    fn drag_page_navigation_wraps() {
        assert_eq!(PageEdge::Left.adjacent(0, 3), 2);
        assert_eq!(PageEdge::Right.adjacent(2, 3), 0);
        assert_eq!(PageEdge::Left.adjacent(1, 3), 0);
        assert_eq!(PageEdge::Right.adjacent(1, 3), 2);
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
