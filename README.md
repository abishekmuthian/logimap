# logimap

![logimap Version 0.3.4](https://badgen.net/static/Version/0.3.4/cyan)

**Per-application profile manager for the Logitech MX Creative Keypad on Linux.**

Switch what the keypad's 9 LCD keys display and which keyboard shortcuts
or mouse-button macros they fire, automatically, based on the application
currently focused on your desktop. Author profiles in a native GPUI editor;
a background daemon handles the rest.

https://github.com/user-attachments/assets/5b78fd41-d095-4912-a823-83a7df15d3c8

**Disclaimer:** This is not an official Logitech™ application. This project is not affiliated with, endorsed by, or sponsored by Logitech.

## Credits

The Rust hardware library implements the protocol from
[LogiLinux](https://github.com/logilinux/logilinux).

## Features

- **Application profiles:** automatically switch LCD labels and bindings
  when the focused application changes.
- **[Mouse support and game macros](#mouse-buttons-and-game-macros):** click
  any of five mouse buttons, combine them with keys, or run a sequence
  such as `s,w,mouse_right` with one keypad press.
- **[Timing support](#holds-and-pauses):** set holds with `@milliseconds`
  and pauses with `wait:milliseconds`, for example
  `mouse_right@500,wait:300,mouse_left`.
- **[Pagination](#multiple-pages):** create multiple pages of nine bindings
  per profile and browse them with the keypad's left/right buttons.
- **[Key rearrangement](#rearranging-keys):** drag bindings around the editor
  grid to move or swap their titles, icons and shortcuts together.
- **[Icons and fonts](#icons-and-fonts):** draw an icon above each title:
  a Nerd Font glyph, an image (PNG, JPEG, SVG, ...) or any installed theme
  icon such as `firefox` or `media-playback-start`. Pick each profile's
  title and icon fonts from your installed fonts.
- **Live editing:** save to hot-reload the daemon, preview a page's labels
  on the device, and duplicate profiles with all their pages.

## What's new

**SVG icon support** — Just type the name of the application in the icon field.

![SVG icon support in logimap](demo/logimap-svg-icons.gif)

## Requirements

* KDE Plasma 6 on Wayland
* Logitech Creative Console Keypad
* Rust toolchain

The application supports KDE Plasma 6 on Wayland. It uses the MX Creative
Keypad (046d:c354) and a KWin JavaScript focus emitter. The hardware library
also exposes MX Dialpad events. The editor currently configures the Keypad.

## Build and run

Use a recent Rust toolchain (1.95 or later), a native linker, pkg-config,
DejaVu Sans Bold, Vulkan graphics drivers, and development packages for
Wayland, XKB including xkbcommon-x11, XCB, Fontconfig and OpenSSL.
DejaVu Sans Bold is the default key font; a copy installed for your user,
e.g. under `~/.local/share/fonts` on an immutable system, works too. To use
icons, install a font that contains them, such as a
[Nerd Font](https://www.nerdfonts.com/).
Initialize the LogiLinux hardware crate, the repository's only submodule.

```bash
git submodule update --init -- logilinux
cargo build --release --locked
cargo build --profile daemon --no-default-features --locked
target/release/logimap gui
target/release/logimap check
```

The read-only check validates the config, renders each page in memory, and
reports device discovery. It needs an existing profile file. Run the editor
once to create one. The device preview sends the nine keys as one screen image without saving.

Note: If you had previous version of logimap(<0.3.0) use the uninstall script first before installing.

## Installation and rollback

Run `./install.sh` as your desktop user. It backs up the previous launcher,
daemon, desktop entry, service unit and profiles under
`~/.local/share/logimap/backups/` before replacing files. It uses sudo for
udev rules, the uinput module and membership of the dedicated logimap group.
Only grant access to trusted users. Members can inject input into applications.
The installer leaves existing input group membership alone.

Log out and back in after group changes and reconnect the console. Verify
`id -nG`, `ls -l /dev/uinput` and `logimap check`, then run

```bash
systemctl --user enable --now logimap.service
journalctl --user -u logimap.service -n 25
logimap gui
```

The command-line launcher lives at `~/.local/bin/logimap`. The systemd unit
runs `~/.local/libexec/logimap-daemon run` to avoid loading graphics libraries.
Do not run two daemons at once. The daemon loads the KWin script automatically.
Use `logimap install-kwin` to load it manually or `logimap paint-test` to
send test labels. The latter replaces the current LCD contents.

To roll back, stop the service, restore the backed-up launcher to
`~/.local/bin/`, the previous unit to `~/.config/systemd/user/` and the desktop
entry to `~/.local/share/applications/`. Restore the previous daemon under
`~/.local/libexec/` if present. Run `systemctl --user daemon-reload` and
`systemctl --user start logimap`. Restore profiles only if necessary.
Uninstall with `./uninstall.sh`.

For rollback to the Python application, restore the legacy source tree
at revision `ac464e5` in a separate checkout with its pinned C++ and SDK
submodules. Follow that revision's installation instructions to rebuild
the native module and point the editable Python installation at that checkout.
The saved launcher and virtual environment alone depend on the old source path.

## Authoring profiles

![logimap profile editor](demo/logimap-gui.gif)

Enter a unique profile name, click **New** or **Duplicate**, and set the
window class and optional title regex. Use **Record** or type a shortcut.
Use hex colors such as `#1e1e1e`. Optionally paste an icon into **Icon**,
then choose the profile's **Title font** and **Icon font** (see
[Icons and fonts](#icons-and-fonts)). Press Ctrl+S to save or Ctrl+PageUp and Ctrl+PageDown to navigate. Save applies changes through file monitoring.
The daemon also reloads on SIGHUP. A reload error retains the last valid config.
Title patterns use Rust regex syntax. Python lookaround and backreferences
are unsupported. A standalone `+` maps to Shift+Equals on the US layout.

### Mouse buttons and game macros

Select a grid key, give it a title, and type a macro into the **Shortcut**
field. Click **Save**, focus the target application, and press that keypad
key to run it once. Mouse clicks use the current cursor position.

| Button | Shortcut | Alias |
|---|---|---|
| Left | `mouse_left` | `mouse1` |
| Right | `mouse_right` | `mouse2` |
| Middle | `mouse_middle` | `mouse3` |
| Back / side | `mouse_back` | `mouse4` |
| Forward / extra | `mouse_forward` | `mouse5` |

Use commas for sequential actions and `+` for simultaneous inputs:

| Shortcut | Action |
|---|---|
| `s,w,mouse_right` | Press and release S, then W, then right-click |
| `s+w+mouse_right` | Hold S and W during a right-click, then release everything in reverse order |
| `ctrl+mouse_right` | Right-click while holding Ctrl |
| `1,mouse_left,2` | Press 1, left-click, then press 2 |
| `mouse_left,mouse_left` | Click left twice |

In macros containing mouse buttons or multiple simultaneous non-modifier
keys, every chord defaults to a 50 ms hold with a 50 ms gap between chords.
Ordinary keyboard-only shortcuts retain their existing timing: no hold and
a 50 ms gap between chords. Use explicit timing below to change these defaults.

Mouse macros and simultaneous non-modifier keys require the built-in
**uinput** injector. The `wtype`, `ydotool`, and `xdotool` fallbacks reject
these macros before sending any part of the sequence. Holding until keypad
release, auto-repeat, cursor movement, and wheel scrolling are not supported.

### Holds and pauses

Type `@milliseconds` after a chord to set its hold duration, or add a
`wait:milliseconds` step to pause with every input released. Enter timing
directly in the **Shortcut** field, then click **Save**.

| Shortcut | Action |
|---|---|
| `mouse_right@500` | Hold right mouse for 500 ms, then release |
| `space+mouse_right@500` | Hold Space and right mouse together for 500 ms |
| `mouse_right,wait:300,mouse_right` | Click, pause 300 ms, click |
| `w@200,wait:100,mouse_left` | Hold W for 200 ms, release, pause 100 ms, click |

Durations are whole milliseconds from 0 to 60000. An explicit hold overrides
the default for that chord only. An explicit wait replaces the usual 50 ms
gap between its neighboring chords; consecutive waits add together, and
waits may start or end a macro. `wait:0` removes the gap and `@0` releases a
chord immediately. Unspecified timing retains the defaults described above.

The `@` key still works as a literal symbol (`ctrl+@`); use `@@500` to hold
that symbol for 500 ms. Timing requires the built-in **uinput** injector;
the other backends reject timed macros before sending any inputs.

### Multiple pages

1. Select a profile and click **Add page** below the grid. The editor opens
   the new blank page, with nine more slots for bindings.
2. Edit its keys and click **Save**. Use **Previous** and **Next** to browse
   pages; the counter shows the selected page and total.
3. Click **Preview on device** to display the editor's selected page on the
   keypad LCDs. Preview updates labels; **Save** applies binding changes to
   the daemon, which uses the focused application's profile and its own
   selected page.
4. To remove a page and its bindings, select it, click **Delete page**,
   confirm the deletion, then **Save**. At least one page is always retained.

On the keypad, **P1 / left** selects the previous page and **P2 / right**
selects the next. Navigation wraps at either end; a single-page profile
stays on page 1. These two buttons are reserved for navigation and never
fire shortcuts. The daemon remembers each profile's selected page across
application switches and config reloads; restarting resets selections to
page 1. Selecting a profile in the editor starts at page 1. **Duplicate**
copies all of a profile's pages, bindings, colors, fonts and matching rules.

### Rearranging keys

1. Open the profile and page you want to rearrange.
2. Drag a key in the preview grid onto another slot. Dropping onto an
   occupied slot swaps both bindings; dropping onto an empty slot moves
   the binding. Titles, icons and complete shortcuts, including timing, move together.
3. Click **Save** to apply the layout to the daemon. Rearrangement affects
   only the current page.

## Profile JSON

`~/.config/logimap/profiles.json`:

```json
{
  "version": 1,
  "default_profile": "default",
  "profiles": {
    "firefox": {
      "match": {"wm_class": "org.mozilla.firefox", "title_regex": null},
      "bg_color": [30, 30, 30],
      "fg_color": [255, 255, 255],
      "keys": {
        "GRID_0": {"title": "New Tab",    "shortcut": "ctrl+t"},
        "GRID_1": {"title": "Close Tab",  "shortcut": "ctrl+w"},
        "GRID_2": {"title": "Reopen Tab", "shortcut": "ctrl+shift+t"},
        "GRID_3": {"title": "Split V",    "shortcut": "ctrl+b,\""},
        "GRID_4": {"title": "Split H",    "shortcut": "ctrl+b,%"}
      },
      "extra_pages": [
        {
          "GRID_0": {"title": "Find", "shortcut": "ctrl+f"},
          "GRID_1": {"title": "Reload", "shortcut": "ctrl+r"}
        }
      ]
    },
    "default": {
      "match": {"wm_class": "*", "title_regex": null},
      "keys": {}
    }
  }
}
```

Layout:

```
GRID_0 GRID_1 GRID_2
GRID_3 GRID_4 GRID_5
GRID_6 GRID_7 GRID_8
```

Profile selection: first profile whose `wm_class` matches (with
`title_regex` checked if set), otherwise `default_profile`.

`keys` contains page 1; the optional `extra_pages` array contains page 2,
page 3, and so on, each with the same `GRID_0`–`GRID_8` binding format.
Existing version 1 configs remain valid without changes. Empty pages are
preserved, and each page shares its profile's colors and matching rules.
Mouse macros and timing are stored in the existing `shortcut` string.
Rearranging keys changes their `GRID_0`–`GRID_8` assignments within that page.

### Icons and fonts

Keys can show an icon above their title: a
[Nerd Font](https://www.nerdfonts.com/) glyph, an image file, or a theme icon
(see [Image and theme icons](#image-and-theme-icons)). Each profile chooses its own
fonts, and other profiles keep the default DejaVu Sans Bold. All three
fields are optional and are not written when unset, so the file stays
schema 1.

| Field | Where | Default | Meaning |
|---|---|---|---|
| `icon` | Each key | none | Glyph(s), an image path or a theme icon name, drawn above the title, or large and centred when the key has no title. Up to 64 bytes, or 4096 for an image path. |
| `title_font` | Each profile | DejaVu Sans Bold | Font for titles |
| `icon_font` | Each profile | Same as `title_font` | Font for icons |

Font values name an installed face by family, weight and style, exactly as
the editor lists them, for example `JetBrainsMono Nerd Font Bold` or
`Symbols Nerd Font Regular`. Fonts are found in the fontconfig directories,
including `~/.local/share/fonts`. A value starting with `/` or `~/` is read
as a font file path instead. A character missing from one font is drawn
with the other, so a symbols-only font works as `icon_font`, and a glyph
typed into a title still renders. A font that is not installed fails
validation: `logimap check` reports it, the editor refuses to save, and a
reload keeps the last valid config.

```json
"nvim": {
  "match": {"wm_class": "kitty", "title_regex": " - NVIM$"},
  "title_font": "JetBrainsMono Nerd Font Bold",
  "icon_font": "Symbols Nerd Font Regular",
  "keys": {
    "GRID_0": {"title": "Find Files", "icon": "\uf15c", "shortcut": "escape,space,f,f"},
    "GRID_4": {"title": "Save", "icon": "\uf0c7", "shortcut": "ctrl+s"},
    "GRID_8": {"icon": "\uf011", "shortcut": "escape,space,q,q"}
  }
}
```

JSON accepts `\uXXXX` escapes for icons, or you can paste the glyph
directly. In the editor, paste the glyph into **Icon** and choose **Title
font** and **Icon font** from the searchable lists of installed fonts. The
first entry in each list restores the default. The **Icon** text box may
show a placeholder square when the editor's own font lacks the glyph. The
tile preview uses the profile's fonts and matches the keypad.

The editor and daemon read the font list once at startup. Restart both
after installing new fonts. The editor reads `profiles.json` only at
startup, so reopen it after editing the file by hand. Saving from an
editor that is already open overwrites those edits.

#### Image and theme icons

The `icon` value is read as:

- **an image file path** if it contains `/` or ends in an image extension.
  PNG, JPEG, SVG, WebP and GIF work. `~` is expanded, and relative paths
  are relative to your home directory.
- **an icon name first** if it is a single word of 2 or more ASCII letters,
  digits and `-_.+` with at least one letter, for example `kde`, `firefox`,
  `org.kde.dolphin`, `utilities-terminal`, `media-playback-start` or
  `audio-volume-muted`. If an icon theme has that name, the key shows the
  icon. If not, the word is drawn as text with the icon font, so a label
  such as `F1` or `Esc` still works. Short names find reverse-DNS app icons
  too, so `spotify` finds Flatpak's `com.spotify.Client`. Browse names with
  KDE's **Icon Explorer** (`cuttlefish`, in the `plasma-sdk` package), or
  look in `/usr/share/icons/breeze/`.
- **glyphs**, drawn as they are, otherwise: anything with non-ASCII
  characters (Nerd Font symbols, emoji, `★`), a single character, digits
  only, or several words.

An image is drawn with the title as a small label underneath (up to two
lines), or larger when the key has no title. The editor grid previews the
result once you stop typing. **Save** to apply it to the daemon.

Image files can be up to 16 MiB, and bitmaps up to 4096×4096 pixels; larger
files are not loaded. Animated GIFs and WebPs show their first frame.

Icon names are looked up in Breeze, hicolor (including Flatpak app icons),
Adwaita, and Oxygen. Monochrome Breeze icons use the variant that contrasts
with the profile's `bg_color` (Breeze Dark on dark keys). Inside a
distrobox or toolbox, the host's themes are searched as well. If an image
file can't be found or decoded, the key falls back to its text title and
the log shows `Icon not found` or `Cannot load icon`. Saving the config
rescans icon themes, so icons from newly installed apps work without
restarting the daemon. SVGs are rendered by logimap itself; no extra tools
are needed.

```json
"GRID_0": {"title": "New Tab", "icon": "tab-new", "shortcut": "ctrl+t"},
"GRID_1": {"title": "Play", "icon": "~/icons/play.svg", "shortcut": "space"}
```

## Development

The Cargo workspace contains the application and a separate LogiLinux
library. Application modules share the config, renderer and shortcut parser.
The input reader, repaint worker and injector are independent. The display
worker keeps the latest pending page and retries disconnected devices.
First-party Rust forbids unsafe code. Linux and GPUI dependencies use safe
public APIs and may contain unsafe internals.

```bash
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo audit
cargo deny check advisories bans sources
```

Tests require dbus-daemon and permission to bind a private Unix socket.
No hardware is needed. For hardware validation check focus changes, page
wraparound, all nine bindings, game timing, preview and USB reconnect.

## License

Logimap is GPL-3.0-licensed. See [LICENSE](LICENSE).

Earlier Python version used [LogiLinux](https://github.com/logilinux/logilinux) which is [MIT Licensed](https://github.com/logilinux/logilinux/blob/master/LICENSE).
