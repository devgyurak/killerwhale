//! Which icon stands before the name of a file.

use std::path::Path;

use gpui::{Hsla, IntoElement};

use crate::assets::icon;
use crate::theme::dp;

const SIDE: f32 = 15.0;

/// The pictures, each under its path in the program.
macro_rules! pictures {
    ($($name:literal)*) => {
        fn path_of(name: &str) -> &'static str {
            match name {
                $($name => concat!("files/", $name, ".svg"),)*
                _ => "files/file.svg",
            }
        }

        pub fn picture(path: &str) -> Option<&'static [u8]> {
            Some(match path {
                $(concat!("files/", $name, ".svg") => include_bytes!(concat!("../assets/files/", $name, ".svg")),)*
                _ => return None,
            })
        }

        #[cfg(test)]
        const NAMES: &[&str] = &[$($name),*];
    };
}

pictures! {
    "3d"
    "astro"
    "audio"
    "babel"
    "bazel"
    "c"
    "certificate"
    "changelog"
    "clojure"
    "cmake"
    "console"
    "cpp"
    "csharp"
    "css"
    "dart"
    "database"
    "diff"
    "docker"
    "document"
    "elixir"
    "erlang"
    "eslint"
    "file"
    "folder"
    "folder-open"
    "font"
    "fsharp"
    "gemfile"
    "git"
    "go"
    "go-mod"
    "gradle"
    "graphql"
    "h"
    "haskell"
    "hpp"
    "html"
    "image"
    "java"
    "javascript"
    "jest"
    "json"
    "julia"
    "jupyter"
    "just"
    "key"
    "kotlin"
    "less"
    "license"
    "lock"
    "log"
    "lua"
    "makefile"
    "markdown"
    "maven"
    "mdx"
    "mermaid"
    "meson"
    "next"
    "nim"
    "nix"
    "nodejs"
    "npm"
    "objective-c"
    "pdf"
    "perl"
    "php"
    "pnpm"
    "poetry"
    "postcss"
    "powerpoint"
    "powershell"
    "prettier"
    "prisma"
    "proto"
    "python"
    "python-misc"
    "r"
    "react"
    "react_ts"
    "readme"
    "ruby"
    "rust"
    "sass"
    "scala"
    "settings"
    "solidity"
    "svelte"
    "svg"
    "swift"
    "table"
    "tailwindcss"
    "terraform"
    "tex"
    "toml"
    "tsconfig"
    "tune"
    "typescript"
    "uv"
    "video"
    "visualstudio"
    "vite"
    "vitest"
    "vue"
    "webassembly"
    "webpack"
    "word"
    "xml"
    "yaml"
    "yarn"
    "zig"
    "zip"
}

/// Pictures, and the names they are for.
const OF_NAMES: &[(&str, &str)] = &[
    ("nodejs", ".node-version .nvmrc package-lock.json package.json"),
    ("npm", ".npmrc"),
    ("yarn", "yarn.lock"),
    ("pnpm", "pnpm-lock.yaml pnpm-workspace.yaml"),
    ("lock", "bun.lock bun.lockb"),
    ("go-mod", "go.mod go.sum go.work"),
    ("gemfile", "gemfile gemfile.lock"),
    ("ruby", "rakefile"),
    ("poetry", "poetry.lock"),
    ("uv", "uv.lock"),
    ("python-misc", ".python-version pipfile pyproject.toml requirements-dev.txt requirements.txt"),
    ("maven", "pom.xml"),
    ("gradle", "gradlew settings.gradle.kts"),
    ("cmake", "cmakelists.txt"),
    ("meson", "meson.build"),
    ("just", ".justfile justfile"),
    ("docker", ".dockerignore compose.yaml compose.yml docker-compose.yaml docker-compose.yml"),
    ("git", ".gitattributes .gitignore .gitkeep .gitmodules"),
    ("babel", ".babelrc"),
    ("settings", ".editorconfig"),
    ("console", ".bash_profile .bashrc .envrc .profile .zprofile .zshenv .zshrc"),
    ("readme", "readme"),
    ("license", "copying license license.md license.txt notice notice.md"),
    ("changelog", "changelog changelog.md"),
    ("document", "authors codeowners contributing security todo"),
];

/// Pictures, and the extensions they are for.
const OF_EXTENSIONS: &[(&str, &str)] = &[
    ("rust", "rs"),
    ("typescript", "cts mts ts"),
    ("react_ts", "tsx"),
    ("react", "jsx"),
    ("javascript", "cjs js mjs"),
    ("python", "py pyi"),
    ("markdown", "markdown md mdc qmd rst"),
    ("mdx", "mdx"),
    ("go", "go"),
    ("java", "jar java"),
    ("kotlin", "kt kts"),
    ("csharp", "cs"),
    ("fsharp", "fs fsx"),
    ("visualstudio", "csproj fsproj sln vb"),
    ("c", "c"),
    ("cpp", "cc cpp cxx"),
    ("h", "h"),
    ("hpp", "hh hpp hxx"),
    ("objective-c", "m mm"),
    ("swift", "swift"),
    ("ruby", "rb"),
    ("php", "php"),
    ("perl", "pl pm"),
    ("lua", "lua"),
    ("dart", "dart"),
    ("elixir", "ex exs"),
    ("erlang", "erl hrl"),
    ("haskell", "hs"),
    ("scala", "scala"),
    ("clojure", "clj"),
    ("r", "r rmarkdown rmd"),
    ("julia", "jl"),
    ("nim", "nim"),
    ("solidity", "sol"),
    ("zig", "zig"),
    ("nix", "nix"),
    ("tex", "tex"),
    ("html", "htm html xhtml"),
    ("css", "css"),
    ("sass", "sass scss"),
    ("less", "less"),
    ("vue", "vue"),
    ("svelte", "svelte"),
    ("astro", "astro"),
    ("json", "json json5 jsonc"),
    ("toml", "toml"),
    ("yaml", "yaml yml"),
    ("xml", "xml"),
    ("graphql", "gql graphql"),
    ("proto", "proto"),
    ("prisma", "prisma"),
    ("terraform", "hcl tf tfvars"),
    ("settings", "cfg conf ini properties"),
    ("console", "bash bat cmd fish nu sh zsh"),
    ("powershell", "ps1"),
    ("database", "db duckdb sql sqlite sqlite3"),
    ("table", "csv ods tsv xls xlsx"),
    ("jupyter", "ipynb"),
    ("mermaid", "mmd"),
    ("document", "adoc txt"),
    ("log", "log"),
    ("pdf", "pdf"),
    ("word", "doc docx rtf"),
    ("powerpoint", "ppt pptx"),
    ("svg", "svg"),
    ("image", "ai avif bmp eps gif heic ico jpeg jpg png psd tif tiff webp"),
    ("video", "avi m4v mkv mov mp4 mpeg mpg webm"),
    ("audio", "aac flac m4a mp3 ogg opus wav"),
    ("3d", "blend fbx glb gltf obj stl"),
    ("font", "eot otf ttf woff woff2"),
    ("zip", "7z br bz2 dmg gz iso rar tar tbz2 tgz txz xz zip"),
    ("key", "asc gpg key pem pub"),
    ("certificate", "cer crt p12 pfx"),
    ("lock", "lock"),
    ("diff", "diff patch"),
    ("gradle", "gradle"),
    ("bazel", "bazel bzl"),
    ("cmake", "cmake"),
    ("webassembly", "wasm"),
];

fn look_up(table: &[(&'static str, &str)], wanted: &str) -> Option<&'static str> {
    let found = table.iter().find(|(_, names)| names.split(' ').any(|name| name == wanted));
    found.map(|(kind, _)| *kind)
}

/// The name of the picture that fits. Nobody reads the file for this.
fn kind_of(path: &Path) -> &'static str {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    of_name(&name).unwrap_or_else(|| {
        let extension = Path::new(&name).extension().unwrap_or_default();
        look_up(OF_EXTENSIONS, &extension.to_string_lossy()).unwrap_or("file")
    })
}

fn of_name(name: &str) -> Option<&'static str> {
    // Such as `Dockerfile.dev`, but not `dockerfiles`.
    let is = |begin: &str| name.strip_prefix(begin).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
    if let Some(kind) = look_up(OF_NAMES, name) {
        return Some(kind);
    }
    Some(match name {
        _ if is(".env") => "tune",
        _ if is("dockerfile") => "docker",
        _ if is("makefile") => "makefile",
        _ if is(".eslintrc") => "eslint",
        _ if is(".prettierrc") || name == ".prettierignore" => "prettier",
        _ if (is("tsconfig") || is("jsconfig")) && has_extension(name, "json") => "tsconfig",
        _ => return of_config(name),
    })
}

fn has_extension(name: &str, extension: &str) -> bool {
    Path::new(name).extension().is_some_and(|own| own == extension)
}

/// Such as `vite.config.ts`.
fn of_config(name: &str) -> Option<&'static str> {
    let (tool, extension) = name.split_once(".config.")?;
    if !matches!(extension, "cjs" | "cts" | "js" | "mjs" | "mts" | "ts") {
        return None;
    }
    Some(match tool {
        "eslint" => "eslint",
        "jest" => "jest",
        "next" => "next",
        "postcss" => "postcss",
        "prettier" => "prettier",
        "tailwind" => "tailwindcss",
        "vite" => "vite",
        "vitest" => "vitest",
        "webpack" => "webpack",
        _ => return None,
    })
}

/// All in one color. Colors of their own would call the user as loudly as an agent that waits.
pub fn file_icon(path: &Path, color: Hsla) -> impl IntoElement + use<> {
    icon(path_of(kind_of(path)), dp(SIDE), color)
}

pub fn folder_icon(is_open: bool, color: Hsla) -> impl IntoElement + use<> {
    icon(path_of(if is_open { "folder-open" } else { "folder" }), dp(SIDE), color)
}

#[cfg(test)]
mod tests {
    use gpui::AssetSource;
    use rstest::rstest;

    use super::*;
    use crate::assets::Assets;

    #[rstest]
    #[case::language("src/main.rs", "rust")]
    #[case::svelte("src/App.svelte", "svelte")]
    #[case::astro("src/pages/index.astro", "astro")]
    #[case::graphql("schema.gql", "graphql")]
    #[case::protocol_buffers("api/user.proto", "proto")]
    #[case::cmake("lib/CMakeLists.txt", "cmake")]
    #[case::cmake_module("cmake/Find.cmake", "cmake")]
    #[case::lua("init.lua", "lua")]
    #[case::diff("fix.patch", "diff")]
    #[case::other_letter_case("Main.JAVA", "java")]
    #[case::markdown("docs/guide.md", "markdown")]
    #[case::name_before_extension("CHANGELOG.md", "changelog")]
    #[case::name_in_another_folder("app/package.json", "nodejs")]
    #[case::hidden_file(".gitignore", "git")]
    #[case::settings_of_a_tool("vite.config.ts", "vite")]
    #[case::unknown_tool("mine.config.ts", "typescript")]
    #[case::test_of_settings("vite.config.test.ts", "typescript")]
    #[case::variables(".env.local", "tune")]
    #[case::one_of_several("Dockerfile.dev", "docker")]
    #[case::only_begins_alike("dockerfiles.txt", "document")]
    #[case::settings_of_a_part("tsconfig.base.json", "tsconfig")]
    #[case::two_extensions("a.tar.gz", "zip")]
    #[case::unknown("core.xyz", "file")]
    #[case::no_extension("bin/run", "file")]
    #[case::only_an_extension(".rs", "file")]
    fn given_name_of_a_file_when_choosing_its_icon_then_it_fits(#[case] path: &str, #[case] expected: &str) {
        // Given
        let path = Path::new(path);

        // When
        let kind = kind_of(path);

        // Then
        assert_eq!(kind, expected);
    }

    #[test]
    fn given_every_picture_when_loading_it_then_it_is_part_of_the_program() {
        // Given
        let is_there = |name: &&str| {
            let picture = Assets.load(path_of(name)).unwrap();
            path_of(name).contains(name) && picture.is_some_and(|picture| picture.starts_with(b"<svg"))
        };

        // When
        let missing: Vec<_> = NAMES.iter().filter(|name| !is_there(name)).collect();

        // Then
        assert!(missing.is_empty(), "{missing:?}");
    }

    /// Or it would silently become a plain file.
    #[test]
    fn given_tables_when_looking_for_their_pictures_then_none_is_unknown() {
        // Given
        let tables = OF_NAMES.iter().chain(OF_EXTENSIONS);

        // When
        let unknown: Vec<_> = tables.filter(|(kind, _)| !NAMES.contains(kind)).collect();

        // Then
        assert!(unknown.is_empty(), "{unknown:?}");
    }
}
