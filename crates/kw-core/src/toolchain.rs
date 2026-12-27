//! Tells from the files at the top of a project how it is tested, as far as they say it themselves.

use serde_json::Value;

/// What npm writes into a new `package.json`. It only fails.
const NO_TESTS: &str = "no test specified";

/// Files whose content says something. Nobody else has to be read.
pub const READ: [&str; 4] = ["package.json", "Makefile", "makefile", "pyproject.toml"];

fn has_target(makefile: &str, name: &str) -> bool {
    let is_target = |line: &str| {
        let rest = line.strip_prefix(name).map(str::trim_start).filter(|rest| rest.starts_with(':'));
        // Not `test := value`.
        rest.is_some_and(|rest| !rest.trim_start_matches(':').starts_with('='))
    };
    makefile.lines().any(is_target)
}

fn of_node(package: &str, has: &impl Fn(&str) -> bool) -> Option<&'static str> {
    let package: Value = serde_json::from_str(package).ok()?;
    let script = package.pointer("/scripts/test")?.as_str()?;
    if script.trim().is_empty() || script.contains(NO_TESTS) {
        return None;
    }
    Some(match () {
        () if has("pnpm-lock.yaml") => "pnpm test",
        () if has("yarn.lock") => "yarn test",
        () if has("bun.lock") || has("bun.lockb") => "bun run test",
        () => "npm test",
    })
}

/// The command that tests a project. None when nothing says so, or more than one thing does: a guess must not look like
/// knowledge. `names` are those at the top of it, `read` gives the content of one of [`READ`].
pub fn test_command(names: &[String], read: impl Fn(&str) -> Option<String>) -> Option<&'static str> {
    let has = |name: &str| names.iter().any(|own| own == name);
    let content = |name: &str| if has(name) { read(name) } else { None };
    // Who writes one has said how the whole project is tested, whatever it consists of.
    if ["Makefile", "makefile"].iter().any(|name| content(name).is_some_and(|text| has_target(&text, "test"))) {
        return Some("make test");
    }
    let uses_pytest = has("pytest.ini")
        || has("conftest.py")
        || content("pyproject.toml").is_some_and(|text| text.contains("[tool.pytest"));
    let found = [
        has("Cargo.toml").then_some("cargo test"),
        content("package.json").and_then(|package| of_node(&package, &has)),
        has("go.mod").then_some("go test ./..."),
        uses_pytest.then_some(if has("uv.lock") { "uv run pytest" } else { "pytest" }),
        has("gradlew").then_some("./gradlew test"),
        has("pom.xml").then_some(if has("mvnw") { "./mvnw test" } else { "mvn test" }),
        has("Package.swift").then_some("swift test"),
        has("mix.exs").then_some("mix test"),
    ];
    let mut found = found.into_iter().flatten();
    found.next().filter(|_| found.next().is_none())
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    const TESTED: (&str, &str) = ("package.json", r#"{"scripts": {"test": "vitest run"}}"#);
    const NEW: (&str, &str) =
        ("package.json", r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#);

    fn suggested(files: &[(&str, &str)]) -> Option<&'static str> {
        let names: Vec<_> = files.iter().map(|(name, _)| (*name).to_owned()).collect();
        test_command(&names, |name| files.iter().find(|(own, _)| *own == name).map(|(_, text)| (*text).to_owned()))
    }

    #[rstest]
    #[case::rust(&[("Cargo.toml", "")], "cargo test")]
    #[case::npm(&[TESTED, ("package-lock.json", "")], "npm test")]
    #[case::pnpm(&[TESTED, ("pnpm-lock.yaml", "")], "pnpm test")]
    #[case::yarn(&[TESTED, ("yarn.lock", "")], "yarn test")]
    #[case::bun(&[TESTED, ("bun.lock", "")], "bun run test")]
    #[case::go(&[("go.mod", "")], "go test ./...")]
    #[case::pytest(&[("pyproject.toml", "[tool.pytest.ini_options]\n")], "pytest")]
    #[case::pytest_of_uv(&[("pytest.ini", ""), ("uv.lock", "")], "uv run pytest")]
    #[case::gradle(&[("gradlew", ""), ("build.gradle.kts", "")], "./gradlew test")]
    #[case::maven(&[("pom.xml", "")], "mvn test")]
    #[case::makefile_before_the_rest(&[("Makefile", "all:\n\ntest: all\n\tcargo test\n"), ("Cargo.toml", ""), TESTED], "make test")]
    fn given_project_that_says_how_it_is_tested_when_asking_for_a_command_then_it_is_that_one(
        #[case] files: &[(&str, &str)],
        #[case] expected: &str,
    ) {
        // Given
        let project = files;

        // When
        let command = suggested(project);

        // Then
        assert_eq!(command, Some(expected));
    }

    #[rstest]
    #[case::nothing(&[("README.md", "")])]
    #[case::two_kinds(&[("Cargo.toml", ""), TESTED])]
    #[case::new_package(&[NEW])]
    #[case::package_without_tests(&[("package.json", "{}")])]
    #[case::broken_package(&[("package.json", "{\"scripts\": ")])]
    #[case::python_without_pytest(&[("pyproject.toml", "[project]\n")])]
    #[case::makefile_with_a_variable(&[("Makefile", "test := 1\ntest_all:\n")])]
    fn given_project_that_does_not_say_it_when_asking_for_a_command_then_none_is_guessed(
        #[case] files: &[(&str, &str)],
    ) {
        // Given
        let project = files;

        // When
        let command = suggested(project);

        // Then
        assert_eq!(command, None);
    }
}
