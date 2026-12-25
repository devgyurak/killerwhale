//! Which programs check files and answer questions about them: language servers, and linters that speak like one. A
//! chosen set, one or two per language.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The folder a tool works in. Fewer folders mean fewer processes, and some of them take gigabytes: a tool that finds
/// its way in a monorepo gets the whole workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The first folder from above with this file, as all parts of a Cargo or Go workspace belong together.
    Outermost(&'static str),
    /// The first folder from below with one of these.
    Nearest(&'static [&'static str]),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Tool {
    pub name: &'static str,
    /// The first of these that is installed is used.
    pub programs: &'static [(&'static str, &'static [&'static str])],
    /// Names of languages in the protocol.
    languages: &'static [&'static str],
    /// The first one that is found.
    places: &'static [Place],
    /// When this is not empty, the tool is only for projects that have set it up, which one of these files tells.
    setup: &'static [&'static str],
    /// It only checks. Another tool knows more about the code.
    pub is_linter: bool,
}

const SCRIPTS: &[&str] = &["typescript", "typescriptreact", "javascript", "javascriptreact"];
const STDIO: &[&str] = &["--stdio"];

/// Those that know more come first: they are asked first.
pub const TOOLS: &[Tool] = &[
    Tool {
        name: "rust-analyzer",
        programs: &[("rust-analyzer", &[])],
        languages: &["rust"],
        places: &[Place::Outermost("Cargo.toml")],
        setup: &[],
        is_linter: false,
    },
    Tool {
        name: "typescript",
        programs: &[("typescript-language-server", STDIO)],
        languages: SCRIPTS,
        places: &[],
        setup: &[],
        is_linter: false,
    },
    Tool {
        name: "biome",
        programs: &[("biome", &["lsp-proxy"])],
        languages: &["typescript", "typescriptreact", "javascript", "javascriptreact", "json", "jsonc", "css"],
        places: &[Place::Nearest(&["biome.json", "biome.jsonc"])],
        setup: &["biome.json", "biome.jsonc"],
        is_linter: true,
    },
    Tool {
        name: "eslint",
        programs: &[("vscode-eslint-language-server", STDIO)],
        languages: SCRIPTS,
        places: &[],
        setup: &[
            "eslint.config.js",
            "eslint.config.mjs",
            "eslint.config.cjs",
            "eslint.config.ts",
            "eslint.config.mts",
            ".eslintrc.js",
            ".eslintrc.cjs",
            ".eslintrc.json",
            ".eslintrc.yml",
            ".eslintrc.yaml",
            ".eslintrc",
        ],
        is_linter: true,
    },
    Tool {
        name: "pyright",
        programs: &[("basedpyright-langserver", STDIO), ("pyright-langserver", STDIO)],
        languages: &["python"],
        places: &[Place::Nearest(&[
            "pyproject.toml",
            "pyrightconfig.json",
            "setup.py",
            "setup.cfg",
            "requirements.txt",
        ])],
        setup: &[],
        is_linter: false,
    },
    Tool {
        name: "ruff",
        programs: &[("ruff", &["server"])],
        languages: &["python"],
        places: &[],
        setup: &[],
        is_linter: true,
    },
    Tool {
        name: "gopls",
        programs: &[("gopls", &[])],
        languages: &["go"],
        places: &[Place::Outermost("go.work"), Place::Nearest(&["go.mod"])],
        setup: &[],
        is_linter: false,
    },
    Tool {
        name: "clangd",
        programs: &[("clangd", &[])],
        languages: &["c", "cpp"],
        places: &[],
        setup: &[],
        is_linter: false,
    },
    Tool {
        name: "sourcekit",
        programs: &[("sourcekit-lsp", &[])],
        languages: &["swift"],
        places: &[Place::Nearest(&["Package.swift"])],
        setup: &[],
        is_linter: false,
    },
    // Uses shellcheck when that is installed.
    Tool {
        name: "bash",
        programs: &[("bash-language-server", &["start"])],
        languages: &["shellscript"],
        places: &[],
        setup: &[],
        is_linter: false,
    },
    Tool {
        name: "json",
        programs: &[("vscode-json-language-server", STDIO)],
        languages: &["json", "jsonc"],
        places: &[],
        setup: &[],
        is_linter: false,
    },
    Tool {
        name: "yaml",
        programs: &[("yaml-language-server", STDIO)],
        languages: &["yaml"],
        places: &[],
        setup: &[],
        is_linter: false,
    },
    Tool {
        name: "css",
        programs: &[("vscode-css-language-server", STDIO)],
        languages: &["css", "scss"],
        places: &[],
        setup: &[],
        is_linter: false,
    },
    Tool {
        name: "html",
        programs: &[("vscode-html-language-server", STDIO)],
        languages: &["html"],
        places: &[],
        setup: &[],
        is_linter: false,
    },
];

/// The name of a file's language in the protocol. None when no tool here knows it.
pub fn language_id(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?;
    Some(match (name, path.extension().and_then(|extension| extension.to_str()).unwrap_or(name)) {
        // They allow comments, whatever their name says.
        ("tsconfig.json" | "jsconfig.json" | ".eslintrc.json", _) | (_, "jsonc") => "jsonc",
        (".bashrc" | ".bash_profile" | ".profile" | ".envrc", _) | (_, "sh" | "bash") => "shellscript",
        (_, "rs") => "rust",
        (_, "ts" | "mts" | "cts") => "typescript",
        (_, "tsx") => "typescriptreact",
        (_, "js" | "mjs" | "cjs") => "javascript",
        (_, "jsx") => "javascriptreact",
        (_, "py" | "pyi") => "python",
        (_, "go") => "go",
        (_, "c" | "h") => "c",
        (_, "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx") => "cpp",
        (_, "swift") => "swift",
        (_, "json") => "json",
        (_, "yaml" | "yml") => "yaml",
        (_, "css") => "css",
        (_, "scss") => "scss",
        (_, "html" | "htm") => "html",
        _ => return None,
    })
}

/// The tools for a file, and the folder in which each works. `path` begins at the root of the workspace, and so do the
/// folders. `is_there` tells whether a file of the workspace exists.
pub fn tools_for(path: &Path, is_there: impl Fn(&Path) -> bool) -> Vec<(&'static Tool, PathBuf)> {
    let Some(language) = language_id(path) else { return Vec::new() };
    let above: Vec<&Path> = path.ancestors().skip(1).collect();
    let nearest = |signs: &[&str]| above.iter().find(|folder| signs.iter().any(|sign| is_there(&folder.join(sign))));
    let found = |place: &Place| match place {
        Place::Outermost(sign) => above.iter().rev().find(|folder| is_there(&folder.join(sign))),
        Place::Nearest(signs) => nearest(signs),
    };
    let is_wanted =
        |tool: &&Tool| tool.languages.contains(&language) && (tool.setup.is_empty() || nearest(tool.setup).is_some());
    let place = |tool: &'static Tool| {
        let folder = tool.places.iter().find_map(found).map(|folder| folder.to_path_buf());
        (tool, folder.unwrap_or_default())
    };
    TOOLS.iter().filter(is_wanted).map(place).collect()
}

/// What a tool is told when it starts.
pub fn options(tool: &Tool) -> Value {
    match tool.name {
        // Agents build in the same folder. With one of its own, neither waits for the other.
        "rust-analyzer" => json!({"cargo": {"targetDir": true}, "check": {"command": "clippy"}}),
        _ => Value::Null,
    }
}

/// What a tool hears when it asks for its settings.
pub fn settings(tool: &Tool) -> Value {
    match tool.name {
        "rust-analyzer" => options(tool),
        // It asks for all of these and fails without them.
        "eslint" => json!({
            "validate": "on", "packageManager": null, "useESLintClass": false, "experimental": {},
            "codeActionOnSave": {"enable": false, "mode": "all"}, "format": false, "quiet": false,
            "onIgnoredFiles": "off", "options": {}, "rulesCustomizations": [], "run": "onType",
            "problems": {"shortenToSingleLine": false}, "nodePath": null, "workingDirectory": {"mode": "location"},
            "codeAction": {
                "disableRuleComment": {"enable": true, "location": "separateLine"},
                "showDocumentation": {"enable": true}
            }
        }),
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn found(path: &str, there: &[&str]) -> Vec<(&'static str, String)> {
        let tools = tools_for(Path::new(path), |file| there.contains(&file.to_str().unwrap()));
        tools.into_iter().map(|(tool, folder)| (tool.name, folder.display().to_string())).collect()
    }

    #[test]
    fn given_monorepo_when_opening_a_file_of_a_package_then_one_process_is_for_all_of_them() {
        // Given
        let there =
            ["package.json", "packages/web/eslint.config.js", "packages/web/tsconfig.json", "packages/api/biome.json"];

        // When
        let tools = found("packages/web/src/login.tsx", &there);

        // Then
        assert_eq!(tools, [("typescript", String::new()), ("eslint", String::new())]);
    }

    #[rstest]
    #[case::without_any_sign("a/b.rs", &[], &[("rust-analyzer", "")])]
    #[case::linter_that_is_not_set_up("a/b.ts", &[], &[("typescript", "")])]
    #[case::member_of_a_workspace("a/b/src/c.rs", &["Cargo.toml", "a/b/Cargo.toml"], &[("rust-analyzer", "")])]
    #[case::only_crate("a/b/src/c.rs", &["a/b/Cargo.toml"], &[("rust-analyzer", "a/b")])]
    #[case::go_module("a/b/c.go", &["go.mod", "a/go.mod"], &[("gopls", "a")])]
    #[case::go_workspace("a/b/c.go", &["go.work", "a/go.mod"], &[("gopls", "")])]
    #[case::two_for_one_language("app/x.py", &["app/pyproject.toml"], &[("pyright", "app"), ("ruff", "")])]
    #[case::own_setup("a/b/c.css", &["a/biome.json", "biome.json"], &[("biome", "a"), ("css", "")])]
    #[case::unknown("notes.txt", &["Cargo.toml"], &[])]
    #[case::no_name("..", &[], &[])]
    fn given_file_when_looking_for_its_tools_then_only_those_of_its_language_are_found(
        #[case] path: &str,
        #[case] there: &[&str],
        #[case] expected: &[(&str, &str)],
    ) {
        // Given
        let expected: Vec<_> = expected.iter().map(|(name, folder)| (*name, (*folder).to_owned())).collect();

        // When
        let tools = found(path, there);

        // Then
        assert_eq!(tools, expected);
    }
}
