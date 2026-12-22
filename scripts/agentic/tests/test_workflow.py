"""훅·게이트 자체 테스트. 실행: python3 -m unittest discover -s scripts/agentic/tests"""

from __future__ import annotations

import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
# git 훅에서 돌 때 GIT_INDEX_FILE 등이 넘어오면 임시 저장소의 git 이 실제 저장소를 가리킬 수 있다
for _name in [name for name in os.environ if name.startswith("GIT_")]:
    del os.environ[_name]
sys.path[:0] = [str(ROOT / "scripts/agent-hooks"), str(ROOT / "scripts/agentic")]
sys.dont_write_bytecode = True

import _hookio  # noqa: E402
import doc_sync  # noqa: E402
import guard  # noqa: E402
import lint_crates  # noqa: E402
import lint_tests  # noqa: E402
import sync_agent_assets  # noqa: E402
from rust_text import mask  # noqa: E402


def guard_reason(tool: str, tool_input: dict[str, str], cwd: Path = ROOT) -> str:
    """가드가 막으면 사유, 허용하면 빈 문자열."""
    payload = json.dumps({"tool_name": tool, "tool_input": tool_input, "cwd": str(cwd)})
    out = io.StringIO()
    with patch("sys.stdin", io.StringIO(payload)), redirect_stdout(out), unittest.TestCase().assertRaises(SystemExit):
        guard.main()
    return json.loads(out.getvalue())["hookSpecificOutput"]["permissionDecisionReason"] if out.getvalue() else ""


class GuardCommands(unittest.TestCase):
    def test_given_irreversible_commands_when_guarding_then_they_are_denied(self) -> None:
        for command in (
            "git commit --no-verify -m x",
            "git commit -nm x",
            "git push --force origin main",
            "git push -f",
            "git push origin +main",
            "git worktree remove --force ../wt",
            "git clean -fdx",
            "git clean --force -d",
            "git -C . push --force",
            "git -C 'a b' push -f",
            "git -c a.b=c clean -fd",
            "git --work-tree=. push --force",
            "git --git-dir .git worktree remove -f ../wt",
            "git -C . config --global user.name x",
            "git push \\\n  --force",
            "git commit \\\n  --no-verify -m x",
            "git config --global user.name x",
            "pkill -f claude",
            "killall Ghostty",
            "tmux kill-server",
            "rm -rf ~",
            "rm -rf /",
            "cargo publish -p kw",
            "cat .env",
            "cat ~/.codex/auth.json",
            "cp .env.local /tmp/x",
            "bash <<'EOF'\ngit push --force\nEOF",
            "cat > a.txt <<'EOF'\nhello\nEOF\ngit push --force",
        ):
            with self.subTest(command):
                self.assertTrue(guard_reason("Bash", {"command": command}))

    def test_given_everyday_commands_when_guarding_then_they_are_allowed(self) -> None:
        for command in (
            "git commit -m 'feat: open pane'",
            "git commit -m x && sed -n 1p a.txt",
            "git push -u origin feature",
            "git worktree remove ../wt",
            "git clean -nd",
            "git -C ../wt push origin feature",
            "git -C ../wt status && rm -f a.txt",
            "kill 4242",
            "rm -rf target/tmp",
            "rm -rf /tmp/killerwhale-test",
            "cargo publish --dry-run",
            "cat .env.example",
            "rg environment crates",
            "ls ~/.codex",
            "cat > notes.md <<'EOF'\ngit push --force 는 금지다\nEOF\nls",
        ):
            with self.subTest(command):
                self.assertEqual(guard_reason("Bash", {"command": command}), "")

    def test_given_grok_shell_tool_when_guarding_then_the_command_is_checked(self) -> None:
        self.assertTrue(guard_reason("run_terminal_command", {"command": "git push --force"}))

    def test_given_forbidden_command_quoted_in_an_edit_when_guarding_then_it_is_allowed(self) -> None:
        patch_body = "*** Begin Patch\n*** Update File: docs/a.md\n+git push --force\n*** End Patch"
        self.assertEqual(guard_reason("apply_patch", {"command": patch_body}), "")


class GuardPaths(unittest.TestCase):
    def test_given_protected_paths_when_writing_then_they_are_denied(self) -> None:
        home = Path.home()
        for path in (
            ".env",
            "certs/server.pem",
            ".agents/rules/rust.md",
            ".codex/agents/orca_scout.toml",
            ".pi/settings.json",
            ".Agents/rules/rust.md",
            ".upstream/orca/src/main/index.ts",
            str(home / ".claude/settings.json"),
            str(home / ".codex/config.toml"),
            str(home / ".config/ghostty/config"),
        ):
            with self.subTest(path):
                self.assertTrue(guard_reason("Write", {"file_path": path}))

    def test_given_sources_and_references_when_accessing_then_they_are_allowed(self) -> None:
        self.assertEqual(guard_reason("Write", {"file_path": ".claude/rules/rust.md"}), "")
        self.assertEqual(guard_reason("Write", {"file_path": "crates/a/src/env.rs"}), "")
        self.assertEqual(guard_reason("Read", {"file_path": ".upstream/orca/AGENTS.md"}), "")
        self.assertEqual(guard_reason("Read", {"file_path": str(Path.home() / ".config/ghostty/config")}), "")

    def test_given_search_aimed_at_secrets_when_guarding_then_it_is_denied(self) -> None:
        self.assertTrue(guard_reason("Grep", {"pattern": "KEY", "path": ".env"}))
        self.assertTrue(guard_reason("Grep", {"pattern": "KEY", "glob": "**/.env*"}))
        self.assertEqual(guard_reason("Grep", {"pattern": "KEY", "glob": "*.rs", "path": "crates"}), "")

    def test_given_codex_patch_on_generated_file_when_guarding_then_it_is_denied(self) -> None:
        body = "*** Begin Patch\n*** Update File: .agents/rules/rust.md\n+x\n*** End Patch"
        self.assertTrue(guard_reason("apply_patch", {"command": body}))

    def test_given_agent_started_in_subfolder_when_writing_relative_path_then_it_is_denied(self) -> None:
        self.assertTrue(guard_reason("Write", {"file_path": "../.agents/rules/rust.md"}, cwd=ROOT / "docs"))


class RepoRoot(unittest.TestCase):
    def test_given_subfolder_when_resolving_then_the_repository_root_is_returned(self) -> None:
        self.assertEqual(_hookio.repo_root({"cwd": str(ROOT / "scripts/agentic")}), ROOT)

    def test_given_another_repository_when_resolving_then_the_script_repository_is_returned(self) -> None:
        with tempfile.TemporaryDirectory() as other:
            subprocess.run(["git", "init", "-q", other], check=True)
            self.assertEqual(_hookio.repo_root({"cwd": other}), ROOT)


GOOD_TEST = """
#[cfg(test)]
mod tests {
    #[test]
    fn given_a_when_b_then_c() {
        // Given
        let text = "if for while { }"; // if 는 문자열과 주석에 있어도 된다
        // When
        let r = 'x';
        // Then
        assert!(matches!(r, 'x'));
    }
}
fn helper() { for _ in 0..3 { if true {} } }
"""


class RustTestLint(unittest.TestCase):
    def test_given_valid_test_when_linting_then_there_are_no_problems(self) -> None:
        self.assertEqual(lint_tests.lint_source(GOOD_TEST, "a.rs"), [])

    def test_given_each_violation_when_linting_then_it_is_reported(self) -> None:
        cases = {
            "이름은": GOOD_TEST.replace("given_a_when_b_then_c", "works"),
            "주석이 순서대로": GOOD_TEST.replace("// When\n", "\n"),
            "`for` 금지": GOOD_TEST.replace("let r = 'x';", "let r = 'x'; for _ in 0..2 {}"),
            "sleep 금지": GOOD_TEST.replace("let r = 'x';", "let r = 'x'; std::thread::sleep(d);"),
            "#[ignore] 금지": GOOD_TEST.replace("#[test]\n", "#[test]\n    #[ignore]\n"),
        }
        for expected, source in cases.items():
            with self.subTest(expected):
                problems = lint_tests.lint_source(source, "a.rs")
                self.assertEqual(len(problems), 1, problems)
                self.assertIn(expected, problems[0])

    def test_given_ignore_before_async_test_attribute_when_linting_then_it_is_reported(self) -> None:
        source = GOOD_TEST.replace("#[test]\n", '#[ignore = "느림"]\n    #[tokio::test]\n').replace("fn given", "async fn given")
        self.assertIn("#[ignore] 금지", "".join(lint_tests.lint_source(source, "a.rs")))


class RustMask(unittest.TestCase):
    def test_given_strings_comments_and_lifetimes_when_masking_then_only_code_remains(self) -> None:
        source = 'fn f<\'a>(x: &\'a str) { /* a /* b */ c */ r#"}"#; b"}"; \'}\' } // }'
        masked = mask(source)
        self.assertEqual(len(masked), len(source))
        self.assertEqual(masked.count("}"), 1)
        self.assertIn("fn f<'a>(x: &'a str)", masked)


class DocMarkers(unittest.TestCase):
    SOURCE = (
        'pub const MAX: usize = 1_024;\nconst NAME: &str = "kw";\nconst T: Duration = secs(5);\n'
        "pub(crate) enum State {}\n// struct Gone;\n"
    )

    def test_given_rust_items_when_reading_symbols_then_values_and_names_are_found(self) -> None:
        symbols = doc_sync.rust_symbols(self.SOURCE)
        self.assertEqual(doc_sync.literal_text(symbols["MAX"]), "1024")
        self.assertEqual(doc_sync.literal_text(symbols["NAME"]), "kw")
        self.assertIsNone(doc_sync.literal_text(symbols["T"]))
        self.assertIn("State", symbols)
        self.assertNotIn("Gone", symbols)

    def test_given_typed_literals_when_normalizing_then_suffix_is_removed(self) -> None:
        self.assertEqual(doc_sync.literal_text("8u16"), "8")
        self.assertEqual(doc_sync.literal_text("0xff"), "0xff")
        self.assertEqual(doc_sync.literal_text("1.5"), "1.5")

    def test_given_changed_code_when_reporting_then_missing_docs_and_mappings_are_listed(self) -> None:
        doc_map = doc_sync.DocMap(("crates/**",), (), (doc_sync.Rule(("crates/a/**",), ("docs/architecture.md",), ""),))
        report = doc_sync.build_report(["crates/a/src/lib.rs", "crates/b/src/lib.rs"], doc_map, {}, {})
        self.assertEqual(report.missing, {"docs/architecture.md": {"crates/a/src/lib.rs"}})
        self.assertEqual(report.unmapped, ["crates/b/src/lib.rs"])


class CrateLayers(unittest.TestCase):
    def check(self, core_deps: str, root_lints: bool = True) -> list[str]:
        guide = (ROOT / "docs/architecture.md").read_text(encoding="utf-8")
        block = guide.split("```toml\n# Cargo.toml\n")[1].split("```")[0]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "Cargo.toml").write_text(block if root_lints else "[workspace]\n", encoding="utf-8")
            for name, layer, deps in (("kw-core", "core", core_deps), ("kw-git", "adapter", "")):
                folder = root / "crates" / name
                folder.mkdir(parents=True)
                (folder / "Cargo.toml").write_text(
                    f'[package]\nname = "{name}"\n[package.metadata.killerwhale]\nlayer = "{layer}"\n'
                    f"[lints]\nworkspace = true\n[dependencies]\n{deps}\n",
                    encoding="utf-8",
                )
            return lint_crates.check(root)

    def test_given_documented_workspace_when_checking_then_it_passes(self) -> None:
        self.assertEqual(self.check('serde = "1"'), [])

    def test_given_core_depending_outward_when_checking_then_it_is_rejected(self) -> None:
        self.assertIn("kw-git(adapter)", "".join(self.check('kw-git = { path = "../kw-git" }')))
        self.assertIn("tokio", "".join(self.check('tokio = "1"')))

    def test_given_missing_root_lints_when_checking_then_they_are_required(self) -> None:
        self.assertIn("unsafe_code", "".join(self.check("", root_lints=False)))


class ScratchRepo(unittest.TestCase):
    """워크플로 파일만 복사한 임시 저장소. 실제 git 과 실제 훅 프로세스로 확인한다."""

    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name).resolve()
        self.repo = self.base / "main"
        for name in (".claude", ".codex", ".pi", ".agents", "scripts", "docs"):
            shutil.copytree(ROOT / name, self.repo / name, ignore=shutil.ignore_patterns("__pycache__", "worktrees"))
        for name in ("AGENTS.md", "CLAUDE.md", ".gitignore"):
            shutil.copy(ROOT / name, self.repo / name)
        self.git("init", "-q", "-b", "main")
        self.commit("init")

    def git(self, *args: str, cwd: Path | None = None) -> str:
        env = {**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null"}
        identity = ("-c", "user.name=t", "-c", "user.email=t@example.invalid")
        return subprocess.run(
            ["git", *identity, *args], cwd=cwd or self.repo, env=env, check=True, capture_output=True, text=True
        ).stdout

    def commit(self, message: str) -> None:
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)

    def script(self, path: str, *args: str, payload: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
        env = {k: v for k, v in os.environ.items() if k != "KILLERWHALE_REVIEW"}
        return subprocess.run(
            [sys.executable, "-B", str(self.repo / path), *args],
            input=json.dumps(payload or {}), cwd=self.repo, env=env, capture_output=True, text=True, check=False,
        )  # fmt: skip

    def stop(self, cwd: Path, session: str) -> dict[str, str]:
        out = self.script("scripts/agent-hooks/stop_gate.py", payload={"cwd": str(cwd), "session_id": session})
        return json.loads(out.stdout or "{}")

    def test_given_linked_worktree_subfolder_when_stopping_then_that_worktree_is_checked(self) -> None:
        worktree = self.base / "linked"
        self.git("worktree", "add", "-q", str(worktree))
        (worktree / "docs/architecture.md").write_text("[x](missing.md)\n", encoding="utf-8")
        self.assertIn("missing.md", self.stop(worktree / "scripts/agentic", "a")["reason"])
        self.assertEqual(self.stop(self.repo, "a"), {})

    def test_given_worktree_without_hooks_when_stopping_then_the_gap_is_reported(self) -> None:
        worktree = self.base / "old"
        self.git("worktree", "add", "-q", str(worktree))
        shutil.rmtree(worktree / "scripts")
        self.assertIn("검사를 하지 못했다", self.stop(worktree / "docs", "a")["systemMessage"])

    def test_given_hand_edited_outputs_when_syncing_then_they_are_kept_and_reported(self) -> None:
        edited = self.repo / ".agents/rules/rust.md"
        taken = self.repo / ".pi/prompts/mine.md"
        edited.write_text("직접 고침\n", encoding="utf-8")
        taken.write_text("내 프롬프트\n", encoding="utf-8")
        shutil.copy(self.repo / ".claude/agents/orca-scout.md", self.repo / ".claude/agents/mine.md")
        out = self.script("scripts/agentic/sync_agent_assets.py")
        self.assertEqual(edited.read_text(encoding="utf-8"), "직접 고침\n")
        self.assertEqual(taken.read_text(encoding="utf-8"), "내 프롬프트\n")
        self.assertIn(".agents/rules/rust.md", out.stdout)

    def test_given_uncommitted_generated_output_when_source_changes_again_then_it_is_updated(self) -> None:
        source = self.repo / ".claude/rules/rust.md"
        for text in ("하나\n", "둘\n"):
            source.write_text(text, encoding="utf-8")
            self.script("scripts/agentic/sync_agent_assets.py")
        self.assertEqual((self.repo / ".agents/rules/rust.md").read_text(encoding="utf-8"), "둘\n")

    def test_given_two_sessions_when_one_is_released_then_the_other_is_still_blocked(self) -> None:
        (self.repo / "docs/architecture.md").write_text("[x](missing.md)\n", encoding="utf-8")
        first = [self.stop(self.repo, "a") for _ in range(4)]
        self.assertEqual([r.get("decision") for r in first], ["block", "block", "block", None])
        self.assertEqual(self.stop(self.repo, "b")["decision"], "block")

    def test_given_broken_index_when_stopping_then_the_gate_blocks(self) -> None:
        (self.repo / ".git/index").write_bytes(b"broken")
        self.assertIn("변경을 확인할 수 없어", self.stop(self.repo, "a")["reason"])

    def test_given_personal_files_when_syncing_then_only_marked_leftovers_are_deleted(self) -> None:
        personal = self.repo / ".pi/prompts/personal.md"
        orphan = self.repo / ".agents/skills/mine/SKILL.md"
        orphan.parent.mkdir()
        personal.write_text("내 프롬프트\n", encoding="utf-8")
        orphan.write_text("내 스킬\n", encoding="utf-8")
        (self.repo / ".claude/agents/orca-scout.md").unlink()
        out = self.script("scripts/agentic/sync_agent_assets.py")
        self.assertTrue(personal.exists())
        self.assertTrue(orphan.exists())
        self.assertFalse((self.repo / ".pi/prompts/orca-scout.md").exists())
        self.assertFalse((self.repo / ".codex/agents/orca_scout.toml").exists())
        self.assertIn(".agents/skills/mine/SKILL.md", out.stdout)

    def test_given_ack_before_a_later_code_change_when_checking_range_then_it_expires(self) -> None:
        target = self.repo / "scripts/agentic/orca_ref.sh"
        base = self.git("rev-parse", "HEAD").strip()
        check = ("scripts/agentic/doc_sync.py", "check", "--range", f"{base}..HEAD")
        target.write_text("# 1\n", encoding="utf-8")
        self.commit("refactor: a\n\nDocs-Ack: docs/agentic-workflow.md: 동작 동일")
        self.assertEqual(self.script(*check).returncode, 0)
        target.write_text("# 2\n", encoding="utf-8")
        self.commit("feat: b\n\nDocs-Ack: docs/agentic-workflow.md: 본문 예시\n\n마지막 단락은 트레일러가 아니다")
        self.assertEqual(self.script(*check).returncode, 1)
        self.git("commit", "-q", "--allow-empty", "-m", "docs: ack\n\nDocs-Ack: docs/agentic-workflow.md: 확인함")
        self.assertEqual(self.script(*check).returncode, 0)


def hook_scripts(path: str) -> dict[str, str]:
    hooks = json.loads((ROOT / path).read_text(encoding="utf-8"))["hooks"]
    return {event: groups[0]["hooks"][0]["command"].split("/")[-1].strip('"') for event, groups in hooks.items()}


class HarnessConfig(unittest.TestCase):
    def test_given_canonical_assets_when_comparing_then_generated_files_match(self) -> None:
        self.assertEqual(sync_agent_assets.drift(), [])

    def test_given_generated_codex_agents_when_parsing_then_instructions_survive(self) -> None:
        agent = tomllib.loads((ROOT / ".codex/agents/adversarial_reviewer.toml").read_text(encoding="utf-8"))
        self.assertEqual(agent["sandbox_mode"], "read-only")
        self.assertIn("### 판정: BLOCK | FIX-THEN-SHIP | SHIP", agent["developer_instructions"])

    def test_given_both_hook_configs_when_reading_then_they_run_the_same_scripts(self) -> None:
        claude = hook_scripts(".claude/settings.json")
        self.assertEqual(claude, hook_scripts(".codex/hooks.json"))
        self.assertTrue(all((ROOT / "scripts/agent-hooks" / name).is_file() for name in claude.values()))

    def test_given_claude_settings_when_reading_then_every_guarded_tool_reaches_the_guard(self) -> None:
        hooks = json.loads((ROOT / ".claude/settings.json").read_text(encoding="utf-8"))["hooks"]
        matcher = set(hooks["PreToolUse"][0]["matcher"].split("|"))
        self.assertLessEqual({"Bash", "Read", "Grep", "Edit", "Write", "NotebookEdit"}, matcher)


if __name__ == "__main__":
    unittest.main()
