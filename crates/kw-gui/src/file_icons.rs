//! Which icon stands before the name of a file.

use std::path::Path;

use gpui::{Hsla, IntoElement};

use crate::assets::icon;
use crate::theme::{Palette, dp};

const SIDE: f32 = 14.0;

/// What a file is for, as far as its name tells. Nobody reads the file for this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    File,
    Text,
    Code,
    Braces,
    Sliders,
    Terminal,
    Package,
    Build,
    Type,
    Image,
    Video,
    Music,
    Model,
    Archive,
    Database,
    Table,
    Chart,
    Key,
    Lock,
    Diff,
}

impl Sort {
    /// The same names as in Orca.
    fn of(path: &Path) -> Self {
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        Self::of_name(&name).unwrap_or_else(|| {
            let extension = Path::new(&name).extension().unwrap_or_default();
            Self::of_extension(&extension.to_string_lossy())
        })
    }

    fn of_name(name: &str) -> Option<Self> {
        let is = |begin: &str| name.strip_prefix(begin).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
        Some(match name {
            "bun.lock"
            | "bun.lockb"
            | "cargo.lock"
            | "cargo.toml"
            | "composer.json"
            | "composer.lock"
            | "gemfile"
            | "go.mod"
            | "go.sum"
            | "package-lock.json"
            | "package.json"
            | "pipfile"
            | "pnpm-lock.yaml"
            | "pnpm-workspace.yaml"
            | "poetry.lock"
            | "pom.xml"
            | "pyproject.toml"
            | "requirements-dev.txt"
            | "requirements.txt"
            | "yarn.lock" => Self::Package,
            ".babelrc" | ".dockerignore" | ".editorconfig" | ".eslintrc" | ".eslintrc.cjs" | ".eslintrc.js"
            | ".gitattributes" | ".gitignore" | ".npmrc" | ".prettierrc" | "components.json" | "tsconfig.json" => {
                Self::Sliders
            }
            "authors" | "changelog" | "contributing" | "readme" | "todo" => Self::Text,
            "codeowners" | "copying" | "license" | "notice" => Self::Key,
            "security" | "security.md" => Self::Lock,
            "cmakelists.txt" | "meson.build" | "settings.gradle.kts" => Self::Build,
            _ if is(".env") => Self::Lock,
            _ if is("dockerfile") => Self::Build,
            _ if is("makefile") => Self::Terminal,
            _ if ["postcss", "tailwind", "vite", "vitest"].iter().any(|tool| is_config(name, tool)) => Self::Sliders,
            _ => return None,
        })
    }

    fn of_extension(extension: &str) -> Self {
        match extension {
            "astro" | "c" | "cc" | "cjs" | "clj" | "cpp" | "cs" | "cts" | "cxx" | "dart" | "erl" | "ex" | "exs"
            | "fs" | "fsx" | "go" | "h" | "hpp" | "hrl" | "hs" | "htm" | "html" | "java" | "js" | "jsx" | "kt"
            | "kts" | "lua" | "mjs" | "mts" | "nim" | "php" | "pl" | "pm" | "py" | "r" | "rb" | "rs" | "scala"
            | "sol" | "svelte" | "swift" | "ts" | "tsx" | "vb" | "vue" | "xhtml" | "xml" | "zig" => Self::Code,
            "bash" | "bat" | "cmd" | "fish" | "nu" | "ps1" | "sh" | "zsh" => Self::Terminal,
            "gql" | "graphql" | "json" | "json5" | "jsonc" | "proto" => Self::Braces,
            "cfg" | "conf" | "hcl" | "ini" | "properties" | "tf" | "tfvars" | "toml" | "yaml" | "yml" => Self::Sliders,
            "adoc" | "doc" | "docx" | "log" | "md" | "mdx" | "pdf" | "qmd" | "rmarkdown" | "rmd" | "rst" | "rtf"
            | "tex" | "txt" => Self::Text,
            "css" | "eot" | "less" | "otf" | "sass" | "scss" | "ttf" | "woff" | "woff2" => Self::Type,
            "ai" | "avif" | "bmp" | "eps" | "gif" | "heic" | "ico" | "jpeg" | "jpg" | "png" | "psd" | "svg" | "tif"
            | "tiff" | "webp" => Self::Image,
            "avi" | "m4v" | "mkv" | "mov" | "mp4" | "mpeg" | "mpg" | "webm" => Self::Video,
            "aac" | "flac" | "m4a" | "mp3" | "ogg" | "opus" | "wav" => Self::Music,
            "blend" | "fbx" | "glb" | "gltf" | "obj" | "stl" => Self::Model,
            "7z" | "br" | "bz2" | "dmg" | "gz" | "iso" | "rar" | "tar" | "tbz2" | "tgz" | "txz" | "xz" | "zip" => {
                Self::Archive
            }
            "db" | "duckdb" | "prisma" | "sql" | "sqlite" | "sqlite3" => Self::Database,
            "csv" | "ods" | "tsv" | "xls" | "xlsx" => Self::Table,
            "ipynb" | "mmd" | "ppt" | "pptx" => Self::Chart,
            "asc" | "cer" | "crt" | "gpg" | "key" | "pem" | "pub" => Self::Key,
            "lock" | "p12" | "pfx" => Self::Lock,
            "diff" | "patch" => Self::Diff,
            "gradle" => Self::Build,
            _ => Self::File,
        }
    }

    fn picture(self) -> &'static str {
        match self {
            Self::File => "files/file.svg",
            Self::Text => "files/text.svg",
            Self::Code => "files/code.svg",
            Self::Braces => "files/braces.svg",
            Self::Sliders => "files/sliders.svg",
            Self::Terminal => "files/terminal.svg",
            Self::Package => "files/package.svg",
            Self::Build => "files/build.svg",
            Self::Type => "files/type.svg",
            Self::Image => "files/image.svg",
            Self::Video => "files/video.svg",
            Self::Music => "files/music.svg",
            Self::Model => "files/model.svg",
            Self::Archive => "files/archive.svg",
            Self::Database => "files/database.svg",
            Self::Table => "files/table.svg",
            Self::Chart => "files/chart.svg",
            Self::Key => "files/key.svg",
            Self::Lock => "files/lock.svg",
            Self::Diff => "files/diff.svg",
        }
    }

    fn color(self, palette: &Palette) -> Hsla {
        match self {
            Self::Code | Self::Terminal => palette.code,
            Self::Braces | Self::Sliders | Self::Package | Self::Build => palette.data,
            Self::Database | Self::Table | Self::Chart => palette.data,
            Self::Type | Self::Image | Self::Video | Self::Music | Self::Model => palette.media,
            Self::File | Self::Text | Self::Archive | Self::Key | Self::Lock | Self::Diff => palette.dim,
        }
    }
}

/// Such as `vite.config.ts`.
fn is_config(name: &str, tool: &str) -> bool {
    let end = name.strip_prefix(tool).and_then(|rest| rest.strip_prefix(".config."));
    end.is_some_and(|end| matches!(end, "cjs" | "js" | "mjs" | "ts"))
}

pub fn file_icon(path: &Path, palette: &Palette) -> impl IntoElement + use<> {
    let sort = Sort::of(path);
    icon(sort.picture(), dp(SIDE), sort.color(palette))
}

/// Of a file that git ignores: without a color of its own.
pub fn faint_file_icon(path: &Path, palette: &Palette) -> impl IntoElement + use<> {
    icon(Sort::of(path).picture(), dp(SIDE), palette.faint)
}

fn folder_picture(is_open: bool) -> &'static str {
    if is_open { "files/folder-open.svg" } else { "files/folder.svg" }
}

pub fn folder_icon(is_open: bool, color: Hsla) -> impl IntoElement + use<> {
    icon(folder_picture(is_open), dp(SIDE), color)
}

#[cfg(test)]
mod tests {
    use gpui::AssetSource;
    use rstest::rstest;

    use super::*;
    use crate::assets::Assets;

    #[rstest]
    #[case::code("src/main.rs", Sort::Code)]
    #[case::other_letter_case("Main.JAVA", Sort::Code)]
    #[case::name_before_extension("app/package.json", Sort::Package)]
    #[case::data("data.json", Sort::Braces)]
    #[case::settings("ci.yml", Sort::Sliders)]
    #[case::hidden_file(".gitignore", Sort::Sliders)]
    #[case::settings_in_code("vite.config.ts", Sort::Sliders)]
    #[case::code_like_settings("vite.config.test.ts", Sort::Code)]
    #[case::secrets(".env.local", Sort::Lock)]
    #[case::no_secrets(".envrc", Sort::File)]
    #[case::build("Dockerfile.dev", Sort::Build)]
    #[case::commands("Makefile", Sort::Terminal)]
    #[case::text("README.md", Sort::Text)]
    #[case::license("LICENSE", Sort::Key)]
    #[case::style("site.css", Sort::Type)]
    #[case::image("logo.svg", Sort::Image)]
    #[case::video("demo.mp4", Sort::Video)]
    #[case::music("ring.ogg", Sort::Music)]
    #[case::model("chair.glb", Sort::Model)]
    #[case::archive("a.tar.gz", Sort::Archive)]
    #[case::database("001.sql", Sort::Database)]
    #[case::table("list.csv", Sort::Table)]
    #[case::chart("notes.ipynb", Sort::Chart)]
    #[case::patch("fix.patch", Sort::Diff)]
    #[case::unknown("core.xyz", Sort::File)]
    #[case::no_extension("bin/run", Sort::File)]
    #[case::only_an_extension(".rs", Sort::File)]
    fn given_name_of_a_file_when_choosing_its_icon_then_it_fits_and_is_part_of_the_program(
        #[case] path: &str,
        #[case] expected: Sort,
    ) {
        // Given
        let path = Path::new(path);

        // When
        let sort = Sort::of(path);

        // Then
        assert_eq!(sort, expected);
        assert!(Assets.load(sort.picture()).unwrap().is_some_and(|picture| picture.starts_with(b"<svg")));
    }

    #[rstest]
    #[case::open(true)]
    #[case::closed(false)]
    fn given_folder_when_loading_its_icon_then_it_is_part_of_the_program(#[case] is_open: bool) {
        // Given
        let path = folder_picture(is_open);

        // When
        let picture = Assets.load(path).unwrap();

        // Then
        assert!(picture.is_some_and(|picture| picture.starts_with(b"<svg")));
    }
}
