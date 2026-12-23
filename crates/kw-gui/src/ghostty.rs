//! The user's Ghostty settings, so terminals here look like the ones they already have. Files are only read.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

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
}

/// Where Ghostty keeps its files.
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// Folders with a `config` or `config.ghostty`. Later ones win.
    pub configs: Vec<PathBuf>,
    /// Folders with one file per theme. Earlier ones win.
    pub themes: Vec<PathBuf>,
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
        Self { configs, themes }
    }
}

fn read(path: &Path) -> Option<String> {
    // A pipe would make us wait for a writer.
    if !path.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    File::open(path).ok()?.take(LARGEST_FILE).read_to_string(&mut text).ok()?;
    Some(text)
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
            "theme" => self.theme = (!value.is_empty()).then(|| theme(value)),
            _ => {}
        }
    }

    /// Settings of the user, with the theme they chose for a light or dark appearance.
    pub fn load(places: &Places, is_dark: bool) -> Self {
        let mut settings = Self::default();
        let mut includes = Vec::new();
        for folder in &places.configs {
            for name in ["config", "config.ghostty"] {
                settings.read_file(&folder.join(name), &mut includes);
            }
        }
        // Ghostty reads included files after all others, and the ones they include after those.
        let mut seen = HashSet::new();
        let mut next = 0;
        while let Some(path) = includes.get(next).cloned().filter(|_| next < MOST_FILES) {
            if seen.insert(path.clone()) {
                settings.read_file(&path, &mut includes);
            }
            next += 1;
        }
        match settings.theme_file(places, is_dark).and_then(|path| read(&path)) {
            Some(text) => settings.over_theme(&text),
            None => settings,
        }
    }

    fn read_file(&mut self, path: &Path, includes: &mut Vec<PathBuf>) {
        let Some(text) = read(path) else { return };
        for (key, value) in lines(&text) {
            if key != "config-file" {
                self.set(key, value);
                continue;
            }
            // A question mark says that the file may be missing, which is no error here either way.
            let value = value.strip_prefix('?').unwrap_or(value).trim_matches('"');
            match path.parent() {
                Some(folder) if !value.is_empty() => includes.push(folder.join(value)),
                _ => includes.clear(),
            }
        }
    }

    fn theme_file(&self, places: &Places, is_dark: bool) -> Option<PathBuf> {
        let theme = self.theme.as_ref()?;
        let name = if is_dark { &theme.dark } else { &theme.light };
        if Path::new(name).is_absolute() {
            return Some(name.into());
        }
        if name.contains('/') || name == ".." {
            return None;
        }
        places.themes.iter().map(|folder| folder.join(name)).find(|path| path.is_file())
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
        let places = Places { themes: vec![folder.join("themes")], configs: vec![folder] };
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
}
