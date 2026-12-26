//! The user's Ghostty settings, so terminals here look like the ones they already have. Files are only read.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use kw_core::ui::TerminalLook;

/// Of letters, when nobody has chosen another one.
pub const FONT_SIZE: f32 = 13.0;
const SMALLEST: f32 = 6.0;
const LARGEST: f32 = 60.0;
const LARGEST_FILE: u64 = 1024 * 1024;
/// Included files, over all of them. Files may include each other.
const MOST_FILES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color(pub u8, pub u8, pub u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
    Hollow,
}

/// Which Option keys act as Alt. On macOS the others type special characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OptionAsAlt {
    #[default]
    None,
    Both,
    Left,
    Right,
}

/// Names of the themes for a light and a dark appearance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub light: String,
    pub dark: String,
}

/// Added to a measure, or a part of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Adjust {
    Pixels(f32),
    Part(f32),
}

/// How bold text in one of the first eight colors is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoldColor {
    /// In the bright one of the same color.
    Bright,
    Color(Color),
}

/// What happens with text as soon as it is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CopyOnSelect {
    Never,
    /// It can be pasted with the middle button, on systems that have that.
    #[default]
    Selection,
    Clipboard,
}

/// Values we use. Everything else in the files is ignored.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    pub font_families: Vec<String>,
    pub font_size: Option<f32>,
    pub background: Option<Color>,
    pub foreground: Option<Color>,
    pub cursor: Option<Color>,
    pub cursor_text: Option<Color>,
    pub selection_background: Option<Color>,
    pub selection_foreground: Option<Color>,
    pub palette: BTreeMap<u8, Color>,
    pub cursor_shape: Option<CursorShape>,
    pub cursor_blink: Option<bool>,
    pub option_as_alt: OptionAsAlt,
    pub padding_x: Option<f32>,
    pub padding_y: Option<f32>,
    pub theme: Option<Theme>,
    /// OpenType features and whether they are on.
    pub font_features: Vec<(String, u32)>,
    pub cell_height: Option<Adjust>,
    /// Text gets another color when it differs less from what is behind it. From 1, which is none, to 21.
    pub contrast: Option<f32>,
    pub bold_color: Option<BoldColor>,
    pub copy_on_select: CopyOnSelect,
    /// Programs may not write the clipboard. None: the user has not said, and they may.
    pub keeps_clipboard: Option<bool>,
}

/// Behind terminals of users who have chosen nothing, as in Ghostty.
pub const BACKGROUND: Color = Color(0x28, 0x2c, 0x34);

/// The sixteen colors of programs that can be read on a light ground.
const ON_LIGHT: [Color; 16] = [
    Color(0x24, 0x29, 0x2e),
    Color(0xb3, 0x1d, 0x28),
    Color(0x1f, 0x7a, 0x34),
    Color(0x92, 0x5a, 0x00),
    Color(0x03, 0x52, 0xb8),
    Color(0x7a, 0x3e, 0xb0),
    Color(0x0f, 0x74, 0x80),
    Color(0x6a, 0x73, 0x7d),
    Color(0x57, 0x60, 0x6a),
    Color(0xcb, 0x24, 0x31),
    Color(0x18, 0x8a, 0x3c),
    Color(0xa8, 0x6b, 0x00),
    Color(0x1a, 0x6f, 0xd6),
    Color(0x8f, 0x4f, 0xc9),
    Color(0x17, 0x8a, 0x98),
    Color(0x24, 0x29, 0x2e),
];

impl Color {
    /// As the eye sees it, from 0 to 1.
    pub fn brightness(self) -> f32 {
        let part = |value: u8| {
            let value = f32::from(value) / 255.0;
            if value <= 0.040_45 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * part(self.0) + 0.7152 * part(self.1) + 0.0722 * part(self.2)
    }

    /// From 1 for the same color to 21 for black and white.
    pub fn contrast(self, other: Self) -> f32 {
        let (one, two) = (self.brightness(), other.brightness());
        (one.max(two) + 0.05) / (one.min(two) + 0.05)
    }

    /// Is dark text easier to read on it?
    pub fn is_light(self) -> bool {
        self.contrast(Self(0, 0, 0)) > self.contrast(Self(255, 255, 255))
    }

    /// As people write it, with or without the sign in front.
    pub fn read(text: &str) -> Option<Self> {
        color(text.trim())
    }
}

impl std::fmt::Display for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

/// Where Ghostty keeps its files.
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// Folders with a `config` or `config.ghostty`. Later ones win.
    pub configs: Vec<PathBuf>,
    /// Folders with one file per theme. Earlier ones win.
    pub themes: Vec<PathBuf>,
    /// What `~` stands for.
    pub home: PathBuf,
}

impl Places {
    pub fn of_user(home: &Path, xdg_config: Option<PathBuf>) -> Self {
        // Relative values are invalid in the XDG specification.
        let xdg = xdg_config.filter(|path| path.is_absolute()).unwrap_or_else(|| home.join(".config")).join("ghostty");
        let mut configs = vec![xdg.clone()];
        let mut themes = vec![xdg.join("themes")];
        if cfg!(target_os = "macos") {
            configs.push(home.join("Library/Application Support/com.mitchellh.ghostty"));
            let app = "Applications/Ghostty.app/Contents/Resources/ghostty/themes";
            themes.extend([home.join(app), Path::new("/").join(app)]);
        } else {
            let shared = [home.join(".local/share"), "/usr/local/share".into(), "/usr/share".into()];
            themes.extend(shared.map(|folder| folder.join("ghostty/themes")));
        }
        Self { configs, themes, home: home.into() }
    }
}

impl Places {
    fn file_of(&self, theme: &str) -> Option<PathBuf> {
        if Path::new(theme).is_absolute() {
            return Some(theme.into());
        }
        if theme.contains('/') || theme == ".." {
            return None;
        }
        self.themes.iter().map(|folder| folder.join(theme)).find(|path| path.is_file())
    }

    /// Names of all themes that are there.
    pub fn all_themes(&self) -> Vec<String> {
        let entries = self.themes.iter().filter_map(|folder| std::fs::read_dir(folder).ok()).flatten().flatten();
        let names = entries.filter_map(|entry| entry.file_name().into_string().ok());
        let names: BTreeSet<_> = names.filter(|name| !name.starts_with('.')).collect();
        names.into_iter().collect()
    }
}

/// Ghostty reads bytes, so one that is no UTF-8 spoils only its own line.
fn read(path: &Path) -> Option<String> {
    // A pipe would make us wait for a writer.
    if !path.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path).ok()?.take(LARGEST_FILE).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// There is something that we have not read, or not all of it.
fn is_unclear(path: &Path) -> bool {
    match path.metadata() {
        Ok(meta) => !meta.is_file() || meta.len() > LARGEST_FILE || File::open(path).is_err(),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

fn color(value: &str) -> Option<Color> {
    let digits = value.strip_prefix('#').unwrap_or(value);
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let number = u32::from_str_radix(digits, 16).ok()?;
    let part = |shift: u32, mask: u32| u8::try_from((number >> shift) & mask).ok();
    match digits.len() {
        3 => Some(Color(part(8, 15)? * 17, part(4, 15)? * 17, part(0, 15)? * 17)),
        6 => Some(Color(part(16, 255)?, part(8, 255)?, part(0, 255)?)),
        _ => None,
    }
}

fn palette_entry(value: &str) -> Option<(u8, Color)> {
    let (index, value) = value.split_once('=')?;
    let index = index.trim();
    let index = match index.strip_prefix("0x") {
        Some(digits) => u8::from_str_radix(digits, 16).ok()?,
        None => index.parse().ok()?,
    };
    Some((index, color(value.trim())?))
}

fn theme(value: &str) -> Theme {
    let named = |name: &str| {
        let parts = value.split(',').filter_map(|part| part.trim().split_once(':'));
        parts.filter(|(key, _)| key.trim() == name).map(|(_, theme)| theme.trim().to_owned()).next_back()
    };
    match (named("light"), named("dark")) {
        (Some(light), Some(dark)) => Theme { light, dark },
        _ => Theme { light: value.into(), dark: value.into() },
    }
}

/// `-calt`, `+ss01`, `ss01`, or `cv01=2`.
fn feature(value: &str) -> Option<(String, u32)> {
    let value = value.trim();
    let (name, on) = match value.split_once('=') {
        Some((name, number)) => (name.trim(), number.trim().parse().ok()?),
        None => value.strip_prefix('-').map_or((value.trim_start_matches('+'), 1), |name| (name, 0)),
    };
    (name.len() == 4 && name.is_ascii()).then(|| (name.to_owned(), on))
}

fn adjust(value: &str) -> Option<Adjust> {
    let number = |text: &str| text.trim().parse::<f32>().ok().filter(|number| number.abs() <= 200.0);
    match value.strip_suffix('%') {
        Some(part) => number(part).map(|part| Adjust::Part(part / 100.0)),
        None => number(value).map(Adjust::Pixels),
    }
}

fn size(value: &str, range: std::ops::RangeInclusive<f32>) -> Option<f32> {
    value.parse().ok().filter(|size| range.contains(size))
}

/// Settings of a file as written, in order. An empty value means the default.
fn lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines = text.lines().map(str::trim).filter(|line| !line.starts_with('#'));
    lines.filter_map(|line| line.split_once('=')).map(|(key, value)| {
        let value = value.trim();
        let inner = value.strip_prefix('"').and_then(|rest| rest.strip_suffix('"'));
        (key.trim(), inner.unwrap_or(value))
    })
}

impl Settings {
    fn set(&mut self, key: &str, value: &str) {
        // A color we do not know leaves the one before, as Ghostty does with a line it reports as wrong.
        let set_color = |slot: &mut Option<Color>| match color(value) {
            None if value.is_empty() => *slot = None,
            None => {}
            known => *slot = known,
        };
        match key {
            "font-family" if value.is_empty() => self.font_families.clear(),
            "font-family" => self.font_families.push(value.into()),
            "font-size" => self.font_size = size(value, 4.0..=255.0),
            "background" => set_color(&mut self.background),
            "foreground" => set_color(&mut self.foreground),
            "cursor-color" => set_color(&mut self.cursor),
            "cursor-text" => set_color(&mut self.cursor_text),
            "selection-background" => set_color(&mut self.selection_background),
            "selection-foreground" => set_color(&mut self.selection_foreground),
            "palette" if value.is_empty() => self.palette.clear(),
            "palette" => self.palette.extend(palette_entry(value)),
            "cursor-style" => {
                self.cursor_shape = match value {
                    "block" => Some(CursorShape::Block),
                    "bar" => Some(CursorShape::Bar),
                    "underline" => Some(CursorShape::Underline),
                    "block_hollow" => Some(CursorShape::Hollow),
                    _ => None,
                }
            }
            "cursor-style-blink" => self.cursor_blink = value.parse().ok(),
            "macos-option-as-alt" => {
                self.option_as_alt = match value {
                    "true" => OptionAsAlt::Both,
                    "left" => OptionAsAlt::Left,
                    "right" => OptionAsAlt::Right,
                    _ => OptionAsAlt::None,
                }
            }
            // `2,4` gives both sides. We use the same on both.
            "window-padding-x" => self.padding_x = size(value.split(',').next().unwrap_or(value).trim(), 0.0..=200.0),
            "window-padding-y" => self.padding_y = size(value.split(',').next().unwrap_or(value).trim(), 0.0..=200.0),
            "font-feature" if value.is_empty() => self.font_features.clear(),
            "font-feature" => self.font_features.extend(value.split(',').filter_map(feature)),
            "adjust-cell-height" => self.cell_height = adjust(value),
            "minimum-contrast" => self.contrast = size(value, 1.0..=21.0),
            "bold-color" if value == "bright" => self.bold_color = Some(BoldColor::Bright),
            "bold-color" => self.bold_color = color(value).map(BoldColor::Color),
            // What it was called before.
            "bold-is-bright" => self.bold_color = (value == "true").then_some(BoldColor::Bright),
            "copy-on-select" => {
                self.copy_on_select = match value {
                    "false" => CopyOnSelect::Never,
                    "clipboard" => CopyOnSelect::Clipboard,
                    _ => CopyOnSelect::Selection,
                }
            }
            // Without a question to ask, `ask` is a no.
            "clipboard-write" => self.keeps_clipboard = (!value.is_empty()).then_some(value != "allow"),
            "theme" => self.theme = (!value.is_empty()).then(|| theme(value)),
            _ => {}
        }
    }

    /// Settings of the user, with the theme they chose for a light or dark appearance.
    pub fn load(places: &Places, is_dark: bool) -> Self {
        let mut settings = Self::default();
        let mut includes = Vec::new();
        let mut is_partial = false;
        for folder in &places.configs {
            for name in ["config", "config.ghostty"] {
                let path = folder.join(name);
                settings.read_file(&path, &places.home, &mut includes);
                is_partial |= is_unclear(&path);
            }
        }
        // Ghostty reads included files after all others, and the ones they include after those.
        let mut seen = HashSet::new();
        let mut next = 0;
        while let Some(path) = includes.get(next).cloned().filter(|_| next < MOST_FILES) {
            if seen.insert(path.clone()) {
                settings.read_file(&path, &places.home, &mut includes);
                is_partial |= is_unclear(&path);
            }
            next += 1;
        }
        // What we could not read may be a no.
        if is_partial || next < includes.len() {
            settings.keeps_clipboard = Some(true);
        }
        let Some(path) = settings.theme_file(places, is_dark) else { return settings };
        if is_unclear(&path) {
            settings.keeps_clipboard = settings.keeps_clipboard.or(Some(true));
        }
        match read(&path) {
            Some(text) => settings.over_theme(&text),
            None => settings,
        }
    }

    /// With what the user has chosen in this window, which counts more than anything in the files.
    pub fn changed(mut self, look: &TerminalLook, places: &Places) -> Self {
        let named = look.theme.as_ref().map(|name| Theme { light: name.clone(), dark: name.clone() });
        if let Some(text) = named.and_then(|theme| places.file_of(&theme.dark)).and_then(|path| read(&path)) {
            let plain = Self {
                background: None,
                foreground: None,
                cursor: None,
                cursor_text: None,
                selection_background: None,
                selection_foreground: None,
                palette: BTreeMap::new(),
                ..self
            };
            self = plain.over_theme(&text);
        }
        if let Some([red, green, blue]) = look.background {
            let (new, old) = (Color(red, green, blue), self.background.unwrap_or(BACKGROUND));
            if new.is_light() != old.is_light() {
                // Colors for a dark ground cannot be read on a light one, and the other way round.
                let plain = Color(0x24, 0x29, 0x2e);
                (self.cursor, self.cursor_text, self.selection_background, self.selection_foreground) =
                    Default::default();
                self.foreground = new.is_light().then_some(plain);
                let colors = ON_LIGHT.into_iter().zip(0..).map(|(color, index)| (index, color));
                self.palette = if new.is_light() { colors.collect() } else { BTreeMap::new() };
            }
            self.background = Some(new);
        }
        if look.larger != 0 {
            let size = self.font_size.unwrap_or(FONT_SIZE) + f32::from(look.larger);
            self.font_size = Some(size.clamp(SMALLEST, LARGEST));
        }
        self
    }

    fn read_file(&mut self, path: &Path, home: &Path, includes: &mut Vec<PathBuf>) {
        let Some(text) = read(path) else { return };
        for (key, value) in lines(&text) {
            if key != "config-file" {
                self.set(key, value);
                continue;
            }
            // A question mark says that the file may be missing, which is no error here either way.
            let value = value.strip_prefix('?').unwrap_or(value).trim_matches('"');
            match path.parent() {
                Some(folder) if !value.is_empty() => {
                    includes.push(value.strip_prefix("~/").map_or_else(|| folder.join(value), |rest| home.join(rest)));
                }
                _ => includes.clear(),
            }
        }
    }

    fn theme_file(&self, places: &Places, is_dark: bool) -> Option<PathBuf> {
        let theme = self.theme.as_ref()?;
        places.file_of(if is_dark { &theme.dark } else { &theme.light })
    }

    /// The user's own values win over those of a theme, wherever the theme is named.
    fn over_theme(self, text: &str) -> Self {
        let mut below = Self::default();
        lines(text).for_each(|(key, value)| below.set(key, value));
        below.palette.extend(self.palette);
        Self {
            background: self.background.or(below.background),
            foreground: self.foreground.or(below.foreground),
            cursor: self.cursor.or(below.cursor),
            cursor_text: self.cursor_text.or(below.cursor_text),
            selection_background: self.selection_background.or(below.selection_background),
            selection_foreground: self.selection_foreground.or(below.selection_foreground),
            palette: below.palette,
            // A theme is a file with settings like any other.
            keeps_clipboard: self.keeps_clipboard.or(below.keeps_clipboard),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A user's folder with these files.
    fn home(files: &[(&str, &str)]) -> (tempfile::TempDir, Places) {
        let home = tempfile::tempdir().unwrap();
        files.iter().for_each(|(path, text)| {
            let path = home.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        });
        let folder = home.path().join(".config/ghostty");
        let places = Places { themes: vec![folder.join("themes")], configs: vec![folder], home: home.path().into() };
        (home, places)
    }

    #[test]
    fn given_usual_settings_when_loading_then_values_are_read() {
        // Given
        let text = "# comment\nfont-family = \"JetBrains Mono\"\nfont-family=D2Coding\nfont-size = 13.5\n\
                    palette = 1=#ff0000\npalette = 0x10=abc\nmacos-option-as-alt = left\ncursor-style = bar\nunknown = 1\n";
        let (_home, places) = home(&[(".config/ghostty/config", text)]);

        // When
        let settings = Settings::load(&places, true);

        // Then
        let expected = Settings {
            font_families: vec!["JetBrains Mono".into(), "D2Coding".into()],
            font_size: Some(13.5),
            palette: BTreeMap::from([(1, Color(255, 0, 0)), (16, Color(0xaa, 0xbb, 0xcc))]),
            option_as_alt: OptionAsAlt::Left,
            cursor_shape: Some(CursorShape::Bar),
            ..Settings::default()
        };
        assert_eq!(settings, expected);
    }

    #[test]
    fn given_theme_per_appearance_when_loading_then_own_values_win_over_the_right_theme() {
        // Given
        let (_home, places) = home(&[
            (".config/ghostty/config", "background = #010203\ntheme = light:Day,dark:Night Sky\npalette = 2=#222222\n"),
            (".config/ghostty/themes/Day", "foreground = #eeeeee\n"),
            (
                ".config/ghostty/themes/Night Sky",
                "background=#999999\nforeground=#111111\npalette=2=#ffffff\npalette=3=#333333\n",
            ),
        ]);

        // When
        let settings = Settings::load(&places, true);

        // Then
        assert_eq!(settings.background, Some(Color(1, 2, 3)));
        assert_eq!(settings.foreground, Some(Color(0x11, 0x11, 0x11)));
        assert_eq!(settings.palette, BTreeMap::from([(2, Color(0x22, 0x22, 0x22)), (3, Color(0x33, 0x33, 0x33))]));
    }

    #[test]
    fn given_no_to_the_clipboard_when_part_of_the_settings_cannot_be_read_then_it_stays_a_no() {
        // Given
        let config = ".config/ghostty/config";
        let deny = "clipboard-write = deny\n";
        let long = format!("{}{deny}", "# long\n".repeat(200_000));
        let homes = [
            home(&[(config, "config-file = ~/own\n"), ("own", deny)]),
            home(&[(config, &long)]),
            home(&[(config, "config-file = folder\n"), (".config/ghostty/folder/a", "")]),
            home(&[(config, "theme = Mine\n"), (".config/ghostty/themes/Mine", deny)]),
            home(&[(config, "theme = Mine\nclipboard-write = allow\n"), (".config/ghostty/themes/Mine", deny)]),
            home(&[(config, "config-file = ?gone\n")]),
            home(&[]),
        ];

        // When
        let kept = homes.each_ref().map(|(_, places)| Settings::load(places, true).keeps_clipboard);

        // Then
        assert_eq!(kept, [Some(true), Some(true), Some(true), Some(true), Some(false), None, None]);
    }

    #[test]
    fn given_settings_with_a_byte_that_is_no_text_when_loading_then_only_its_line_is_lost() {
        // Given
        let (home, places) = home(&[(".config/ghostty/config", "")]);
        let text = b"# caf\xe9\nfont-size = 15\nclipboard-write = deny\n";
        std::fs::write(home.path().join(".config/ghostty/config"), text).unwrap();

        // When
        let settings = Settings::load(&places, true);

        // Then
        assert_eq!((settings.font_size, settings.keeps_clipboard), (Some(15.0), Some(true)));
    }

    #[test]
    fn given_files_that_include_each_other_when_loading_then_included_values_win_and_it_ends() {
        // Given
        let (_home, places) = home(&[
            (".config/ghostty/config", "config-file = more/extra\nconfig-file = ?missing\nfont-size = 10\n"),
            (".config/ghostty/more/extra", "font-size = 20\nconfig-file = ../config\nconfig-file = extra\n"),
        ]);

        // When
        let settings = Settings::load(&places, true);

        // Then
        assert_eq!(settings.font_size, Some(10.0));
    }

    #[rstest::rstest]
    #[case::outside_the_folder("theme = ../secret\n")]
    #[case::missing("theme = Nothing\n")]
    fn given_theme_that_cannot_be_used_when_loading_then_other_values_stay(#[case] line: &str) {
        // Given
        let text = format!("{line}font-size = 12\n");
        let (_home, places) =
            home(&[(".config/ghostty/config", text.as_str()), (".config/ghostty/secret", "background = #ffffff\n")]);

        // When
        let settings = Settings::load(&places, false);

        // Then
        assert_eq!((settings.font_size, settings.background), (Some(12.0), None));
    }

    #[test]
    fn given_wrong_and_empty_values_when_loading_then_wrong_is_skipped_and_empty_resets() {
        // Given
        let text = "background = #ffffff\nbackground = nonsense\nforeground = #ffffff\nforeground =\n\
                    font-family = A\nfont-family =\nfont-family = B\nfont-size = -3\npalette = 999=#fff\n";
        let (_home, places) = home(&[(".config/ghostty/config", text)]);

        // When
        let settings = Settings::load(&places, true);

        // Then
        let expected =
            Settings { background: Some(Color(255, 255, 255)), font_families: vec!["B".into()], ..Settings::default() };
        assert_eq!(settings, expected);
    }

    fn themed() -> (tempfile::TempDir, Places) {
        let config = "background = #101010\nforeground = #eeeeee\npalette = 1=#ff0000\nfont-size = 12\n";
        home(&[
            (".config/ghostty/config", config),
            (".config/ghostty/themes/Sea", "background = #001122\nforeground = #99ccff\npalette = 1=#aa0000\n"),
        ])
    }

    #[test]
    fn given_other_ground_when_changing_the_look_then_the_rest_stays_as_long_as_it_can_be_read() {
        // Given
        let (_home, places) = themed();
        let settings = Settings::load(&places, true);
        let on = |background| TerminalLook { background: Some(background), ..TerminalLook::default() };

        // When
        let dark = settings.clone().changed(&on([0, 0, 40]), &places);
        let light = settings.changed(&on([250, 250, 240]), &places);

        // Then
        let seen = |settings: &Settings| (settings.background, settings.foreground, settings.palette.get(&1).copied());
        assert_eq!(seen(&dark), (Some(Color(0, 0, 40)), Some(Color(238, 238, 238)), Some(Color(255, 0, 0))));
        assert_eq!(
            seen(&light),
            (Some(Color(250, 250, 240)), Some(Color(0x24, 0x29, 0x2e)), Some(Color(0xb3, 0x1d, 0x28)))
        );
    }

    #[test]
    fn given_theme_chosen_here_when_changing_the_look_then_it_wins_over_the_files_and_the_ground_over_it() {
        // Given
        let (_home, places) = themed();
        let theme = TerminalLook { theme: Some("Sea".to_owned()), larger: 3, ..TerminalLook::default() };
        let ground = TerminalLook { background: Some([1, 2, 3]), ..theme.clone() };

        // When
        let [themed, on_ground] = [theme, ground].map(|look| Settings::load(&places, true).changed(&look, &places));

        // Then
        assert_eq!((themed.background, themed.foreground), (Some(Color(0, 17, 34)), Some(Color(153, 204, 255))));
        assert_eq!((themed.palette.get(&1), themed.font_size), (Some(&Color(170, 0, 0)), Some(15.0)));
        assert_eq!((on_ground.background, on_ground.foreground), (Some(Color(1, 2, 3)), Some(Color(153, 204, 255))));
    }

    #[test]
    fn given_theme_that_is_gone_when_changing_the_look_then_the_terminal_stays_as_in_ghostty() {
        // Given
        let (_home, places) = themed();
        let settings = Settings::load(&places, true);
        let look = TerminalLook { theme: Some("Gone".to_owned()), ..TerminalLook::default() };

        // When
        let changed = settings.clone().changed(&look, &places);

        // Then
        assert_eq!(changed, settings);
        assert_eq!(places.all_themes(), ["Sea"]);
    }

    #[test]
    fn given_settings_for_text_when_loading_then_they_are_read_as_ghostty_writes_them() {
        // Given
        let text = "font-feature = -calt, ss01\nfont-feature = cv01=2\nadjust-cell-height = 20%\n\
                    minimum-contrast = 3\nbold-is-bright = true\ncopy-on-select = clipboard\n\
                    clipboard-write = ask\n";
        let (_home, places) = home(&[(".config/ghostty/config", text)]);

        // When
        let settings = Settings::load(&places, true);

        // Then
        let features = [("calt", 0), ("ss01", 1), ("cv01", 2)].map(|(name, on)| (name.to_owned(), on));
        let expected = Settings {
            font_features: features.to_vec(),
            cell_height: Some(Adjust::Part(0.2)),
            contrast: Some(3.0),
            bold_color: Some(BoldColor::Bright),
            copy_on_select: CopyOnSelect::Clipboard,
            keeps_clipboard: Some(true),
            ..Settings::default()
        };
        assert_eq!(settings, expected);
    }
}
