"""Hook and gate self-tests. Run: python3 -m unittest discover -s scripts/agentic/tests"""

from __future__ import annotations

import io
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import tomllib
import unittest
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from contextlib import redirect_stdout
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
# run from a git hook, an inherited GIT_INDEX_FILE etc. could point the temp repository's git at the real one
for _name in [name for name in os.environ if name.startswith("GIT_")]:
    del os.environ[_name]
sys.path[:0] = [str(ROOT / "scripts/agent-hooks"), str(ROOT / "scripts/agentic")]
sys.dont_write_bytecode = True
NO_GIT_SETTINGS = {**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null"}

import _hookio  # noqa: E402
import doc_sync  # noqa: E402
import guard  # noqa: E402
import lint_crates  # noqa: E402
import lint_language  # noqa: E402
import lint_tests  # noqa: E402
import stop_gate  # noqa: E402
import sync_agent_assets  # noqa: E402
from rust_text import comments, mask  # noqa: E402


def guard_reason(tool: str, tool_input: dict[str, str], cwd: Path = ROOT) -> str:
    """The reason if the guard blocks, an empty string if it allows."""
    payload = json.dumps({"tool_name": tool, "tool_input": tool_input, "cwd": str(cwd)})
    out = io.StringIO()
    with patch("sys.stdin", io.StringIO(payload)), redirect_stdout(out), unittest.TestCase().assertRaises(SystemExit):
        guard.main()
    return json.loads(out.getvalue())["hookSpecificOutput"]["permissionDecisionReason"] if out.getvalue() else ""


def wait_until(condition: Callable[[], bool]) -> None:
    end = time.monotonic() + 10
    while not condition():
        if time.monotonic() > end:
            raise AssertionError("timed out")
        time.sleep(0.02)


class GuardCommands(unittest.TestCase):
    def test_given_irreversible_commands_when_guarding_then_they_are_denied(self) -> None:
        for command in (
            "git commit --no-verify -m x",
            "git commit -nm x",
            "git push --force origin main",
            "git push -f",
            "git push origin +main",
            "git worktree remove --force ../wt",
            "git checkout --merge other",
            "git switch -m other",
            "git checkout --conflict=diff3 other",
            "git clean -fdx",
            "git rm -f AGENTS.md",
            "git rm -r --force crates",
            "git checkout --pathspec-from-file=files.txt",
            "git update-ref -d refs/heads/topic",
            "git update-ref refs/heads/topic HEAD~3",
            "git update-ref HEAD HEAD~1",
            'git update-ref -m "go back" HEAD HEAD~1',
            'git -c alias.wipe="reset --hard" wipe',
            "git -c 'alias.wipe=reset --hard' wipe",
            "fish <<EOF\ngit reset --hard\nEOF",
            "git push origin --delete main",
            "git push -d origin main",
            "git push origin :develop",
            "rm -rf .",
            "rm -fr ./",
            "rm -r -f ../..",
            "rm -rf -- *",
            "rm -rf target .",
            "find . -delete",
            "find . -mindepth 1 -delete",
            "find -type f -delete",
            "find . -mindepth 1 -exec rm -rf {} +",
            f"find {ROOT} -delete",
            'rm -rf "$PWD"',
            "rm -rf -- ${PWD}/*",
            "rm -rf $(pwd)",
            'rm -rf "$(git rev-parse --show-toplevel)"',
            "rm -rf `git rev-parse --show-toplevel`",
            'rm -rf "$(git rev-parse --path-format=absolute --show-toplevel)"',
            "rm -rf $(git rev-parse --show-toplevel 2>/dev/null)/*",
            'rm -rf "$(git -C . rev-parse --show-toplevel 2>&1)"/.git',
            "cd docs && rm -rf $(git -C ../scripts rev-parse --show-toplevel)",
            "rm -rf $(git rev-parse --git-dir)",
            "git rev-parse --show-toplevel | xargs rm -rf",
            "cd crates; git rev-parse --show-toplevel | xargs -I{} rm -rf {}",
            "pwd | xargs rm -rf",
            "/bin/pwd -P | xargs -I{} rm -rf {}",
            "realpath . | xargs rm -rf",
            "rm -rf $(realpath docs/..)",
            'cd "$x"; rm -rf "$(git rev-parse --show-cdup)."',
            f"rm -rf {ROOT}",
            f"rm -rf '{ROOT}/'",
            f"cd docs && rm -rf ../../{ROOT.name}",
            f"rm -rf {ROOT.parent}",
            "rm -rf .git",
            "sudo rm -rf .",
            "/bin/rm -rf .",
            "bash -c 'cd docs; rm -rf ../*'",
            'echo "$(rm -rf .)"',
            "true && (rm -rf .)",
            "rm -rf ~/*",
            'rm -rf "$HOME"',
            "git read-tree --reset -u HEAD",
            "git read-tree -u --reset HEAD",
            "git checkout-index -af",
            "find . | xargs rm -rf",
            "find . -print0 | xargs -0 rm -rf",
            "ls -A | xargs rm -rf",
            "rm -rf $(ls -A)",
            "rm -rf `find .`",
            "find . -name '*' -delete",
            'rm -rf "$(ls -A)"',
            'rm -rf "$(find .)"',
            'rm -rf "`ls`"',
            "rm -rf $(echo *)",
            "rm -rf .git && cd /tmp",
            f"rm -rf ../{ROOT.name}; cd /tmp",
            "(cd /tmp && ls); rm -rf .git",
            "cd /nowhere-at-all; rm -rf .git",
            "echo x | (cd /tmp; cat) && rm -rf .git",
            "find . | xargs -n 1 rm -rf",
            "find . -print0 | xargs -0 -n1 -P 4 rm -rf",
            "find . | xargs -I {} rm -rf {}",
            "ls | xargs -I{} sudo rm -rf {}",
            "ls -A | sort | xargs rm -rf",
            "git ls-files -z | xargs -0 rm -rf",
            "sudo -u root rm -rf .",
            "sudo -nu root -- rm -rf .",
            "timeout -k 5 10 rm -rf .",
            "env -u X A=b nice -n 5 rm -rf .",
            "find . -exec sudo rm -rf {} +",
            "find . -execdir rm -rf {} \\;",
            "rm -rf . 2>/dev/null",
            "rm 2>&1 -rf .",
            "bash <<'EOF'\nrm -rf .\nEOF",
            "cat <<'EOF'\nit's fine\nEOF\nrm -rf .",
            "pushd docs >/dev/null && ls && popd >/dev/null && rm -rf .git",
            "cd docs; cd -; rm -rf .git",
            "".join(f"cd missing-{n} && make\n" for n in range(20)) + "rm -rf .git",
            "true && cd docs; rm -rf .git",
            "true || cd /opt; true || cd /usr; true || cd /Library; true || cd /bin; rm -rf -- *",
            "".join(f"true || cd /{n}; " for n in ("", "bin", "dev", "etc", "opt", "usr", "var", "tmp", "sbin")) + "rm -rf .git",
            "".join(f"mkdir /tmp/{n}; true || cd /tmp/{n}; " for n in range(20)) + "rm -rf .",
            "mkdir no/such/folder; cd no/such/folder; rm -rf *",
            f"mkdir {'x' * 300}/y; rm -rf .git",
            "cd nowhere-at-all && ls; rm -rf .git",
            "cd nowhere-at-all; rm -rf *",
            'cd "$x" && rm -rf *',
            "pushd docs >/dev/null; cd ../scripts; popd >/dev/null; rm -rf .git",
            "cd docs; (cd ../scripts); cd - >/dev/null; rm -rf .git",
            "(cd docs; case x in x) ls ;; esac; rm -rf ../.git)",
            "git commit -m \"$(cat <<'EOF'\nfix: don't\nEOF\n)\" && rm -rf .git",
            "find . -type f -print0 | xargs -0 rm -f",
            "rm $(find . -type f)",
            "git read-tree --reset -um HEAD ORIG_HEAD",
            "git reset '--hard'",
            'git "reset" "--hard" HEAD~1',
            "git push '--force'",
            "bash -c \"git reset '--hard'\"",
            "git commit -m x '--no-verify'",
            "find . ! -name '*.pyc' -delete",
            "find . -not -path './target/*' -type f -delete",
            "find . -path ./target -prune -o -type f -delete",
            "rm -f .git",
            "bash -c $'rm -rf *'",
            "bash -c $'cd docs\\nrm -rf ../*'",
            'eval $"rm -rf ."',
            "if true; then rm -rf .; fi",
            "eval 'rm -rf .'",
            "ls # list\nrm -rf .",
            "find . -path '*' -exec rm -rf {} +",
            f"cd /tmp && rm -rf {ROOT}",
            "echo $(cat .env)",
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
            "git reset --hard HEAD~1",
            "git reset -q --merge",
            "git checkout -- .",
            "git checkout .",
            "git checkout -f main",
            "git checkout --ours docs/a.md",
            "git checkout --theirs -- docs/a.md",
            "git checkout -q -2 docs/a.md",
            "git switch --discard-changes main",
            "git restore src/a.rs",
            "git restore --staged --worktree src/a.rs",
            "git restore -SW src/a.rs",
            "git stash drop",
            "git branch -D topic",
            "git branch -f topic main",
            "git branch -M topic",
            "git switch -C topic main",
            "git checkout -q -B topic main",
            "git worktree add -B topic ../t main",
            "git branch -fd topic",
            "git branch --delete -f topic",
            "git checkout HEAD README.md",
            'git -C "/tmp/a\\" reset --hard',
            "egrep KEY .env",
            "SKIP=doc-sync git commit -m x",
            "git -c core.hookspath=/dev/null commit -m x",
            "git config core.hooksPath /dev/null",
            "pre-commit uninstall",
            "git config --unset core.hooksPath",
            "git -C /tmp/clone push --force",
            "git -C /tmp/clone status; git reset --hard",
            "grep -rn 'a b' scripts && git push --force",
            'grep "$(git push --force)" a.txt',
            "HOME=/tmp/x true; echo x > /Users/someone/.claude/settings.json",
            "rm -rf ~/.config/ghostty",
            "echo x > ~/.claude/settings.json",
            "echo x >| ~/.claude/settings.json",
            "cp a.json ~/.codex/config.toml",
            "cat ~/.ssh/id_rsa",
            "cat secrets/prod.json",
            "grep KEY .env",
            'git commit -m "$(git push --force)"',
            'grep -v "hook" "$HOME/.claude/settings.json" > "$HOME/.claude/settings.json"',
            'gh api "repos/o/r" > "$HOME/.claude.json"',
            "grep -v 'a b' x > '/Users/someone/.config/ghostty/config'",
            'grep -n "pass word" ".env"',
            'grep -c "x" "a b" ".env.local"',
            'rg -n "auth token" "$HOME/my dir/.codex/auth.json"',
        ):
            with self.subTest(command):
                self.assertTrue(guard_reason("Bash", {"command": command}))

    def test_given_everyday_commands_when_guarding_then_they_are_allowed(self) -> None:
        for command in (
            "git commit -m 'feat: open pane'",
            "git commit -m x && sed -n 1p a.txt",
            "git update-ref refs/killerwhale/x HEAD",
            "git -c color.ui=never log",
            "git push -u origin feature",
            "git worktree remove ../wt",
            "git clean -nd",
            "git -C ../wt push origin feature",
            'rm -rf "$(git rev-parse --show-toplevel)/target/debug"',
            "rm -rf `git rev-parse --show-toplevel`/target/debug",
            "rm -rf $(git rev-parse --git-dir)/agentic/tmp",
            "cd /private/tmp && pwd | xargs ls",
            "rm -rf $(realpath docs)/generated",
            "git rev-parse HEAD | xargs git show",
            "git -C ../wt status && rm -f a.txt",
            "kill 4242",
            "rm -rf target/tmp",
            "rm -rf ./target",
            "rm -rf ../wt/target .cache",
            "rm notes.txt && ls .",
            "git rm -r --cached .",
            "rm -rf $(find . -name __pycache__)",
            "docker build --rm --build-arg A=b -t x .",
            "docker run --rm -v \"$PWD\":/work x ls -R .",
            "find . -name '*.tmp' -exec rm -rf {} +",
            "find target -mindepth 1 -delete",
            'rm -rf "$tmp"',
            'rm -rf "$PWD/target"',
            "cd docs && rm -rf ./*",
            "cd docs && ls | xargs rm -rf",
            "mkdir -p target/new && cd target/new && rm -rf ./*",
            "mkdir -p target/new\ncd target/new\nrm -rf .git && git init",
            "git commit -m \"$(cat <<'EOF'\n1) refuse `rm -rf .` in\nEOF\n)\"",
            "x=$(case a in a) echo b;; esac); echo $x",
            "rm -rf docs/generated/*",
            "echo 'never run rm -rf .'",
            "git read-tree HEAD",
            "git read-tree -m -u HEAD",
            "git read-tree --prefix=vendor/ -u upstream/main",
            "find . -type d -empty -delete",
            "find . -type l -delete",
            "find . -name '*.orig' | xargs rm -rf",
            "ls target | xargs rm -rf",
            'cd "$(mktemp -d)" && git init -q && rm -rf .git',
            "cd /tmp && rm -rf .git",
            "(cd /tmp && rm -rf .git)",
            "cat > notes.md <<'EOF'\nNever run rm -rf . here\nrm -rf .\nEOF",
            "git commit -q -F - <<'EOF'\ndon't\nrm -rf .\nEOF",
            "echo '$(rm -rf .)' # rm -rf .",
            "find . -name '*.o' -print0 | xargs -0 -n 1 rm -rf",
            "ls | grep tmp | xargs rm -rf",
            "ls -d target/* | xargs -I {} rm -rf {}",
            "git ls-files -o | xargs rm -rf",
            "sudo -u root rm -rf target",
            "rm -rf target > .",
            "ls\nxargs rm -rf < stale-list.txt",
            "find target -type f | xargs rm",
            "find . ! -path './target/*' -name '*.orig' -delete",
            "find . \\( -name '*.o' -o -name '*.a' \\) -delete",
            "find . -name '*.o' -delete -o -print",
            "find . -path ./target -prune -o -name '*.orig' -exec rm {} +",
            "rm -f .git/index.lock",
            "echo $'it\\'s fine' && rm -rf target",
            "grep -n 'reset' '--' a.txt",
            "git commit -m 'reset' && git add '--all'",
            "rm -rf /private/var/root/x",
            "rm -rf " + "x" * 300,
            "find . -name '*.pyc' -delete",
            "git rm AGENTS.md",
            "git rm -r --cached -f target",
            "git push origin HEAD:refs/heads/feature",
            "git update-ref refs/killerwhale/x HEAD",
            "rm -rf /tmp/killerwhale-test",
            "cargo publish --dry-run",
            "cat .env.example",
            "rg environment crates",
            "ls ~/.codex",
            "cat > notes.md <<'EOF'\ngit push --force is forbidden\nEOF\nls",
            "git commit -m 'fix: handle -n flag in parser'",
            'git commit -m "docs: explain why git push --force is banned"',
            "git config --get core.hooksPath",
            "git restore --staged a.txt",
            "git checkout feature/a",
            "git checkout -b fix",
            "git checkout -b fix origin/main",
            "git checkout main 2>/dev/null",
            "git checkout -q main && ls",
            "git checkout main\ngit pull",
            "git checkout main # and back",
            "git checkout $(git merge-base HEAD develop)",
            'git checkout "$(git rev-parse origin/develop)"',
            "git branch -d merged",
            "git switch -c alias.cleanup",
            'grep -n ".env" scripts/a.py',
            "cp ~/.config/ghostty/config fixtures/config",
            "cat ~/.ssh/id_ed25519.pub",
            "cat crates/app/src/secrets/mod.rs",
            'grep -rn "git reset --hard" scripts/',
            "rg -n 'git worktree remove --force' .upstream/orca/src",
            'gh pr create --title x --body "explains git push --force"',
            "git -C /private/tmp/claude-501/clone worktree remove --force ../wt",
            "git config --global --get user.name",
            "git config core.hooksPath",
            "git clean -nfd",
            'grep -rne "git push --force" scripts',
            'gh pr edit 3 --body="run git push --force"',
            "cat > run.sh <<'EOF'\ngit push --force\nEOF",
            "export HOME=/tmp/h; echo x > $HOME/.claude/settings.json",
        ):
            with self.subTest(command):
                self.assertEqual(guard_reason("Bash", {"command": command}), "")

    def test_given_name_of_a_file_when_checking_it_out_then_only_a_branch_of_that_name_is_allowed(self) -> None:
        self.assertTrue(guard_reason("Bash", {"command": "git checkout README.md || git checkout AGENTS.md"}))
        self.assertTrue(guard_reason("Bash", {"command": "cd x && git checkout -q docs"}))
        with patch.object(guard.subprocess, "run", return_value=subprocess.CompletedProcess([], 0)):
            self.assertEqual(guard_reason("Bash", {"command": "git checkout docs"}), "")

    def test_given_link_whose_target_is_missing_when_checking_it_out_then_it_is_denied(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            (Path(folder) / "current").symlink_to("not-there-yet")
            self.assertTrue(guard_reason("Bash", {"command": "git checkout current"}, Path(folder)))

    def test_given_pattern_when_checking_it_out_then_it_is_denied_although_no_file_has_that_name(self) -> None:
        for pattern in ("'scripts/agent-hooks/*.py'", '"docs/agent?c.md"', "docs/*", "':(top)docs'", ":/docs", "\\*.py", "docs/{a,b}.md"):
            with self.subTest(pattern):
                self.assertTrue(guard_reason("Bash", {"command": f"git checkout {pattern}"}))
        for name in ('"$BRANCH"', '"${BRANCHES[0]}"', '"$(git branch --list \'feature/*\' | head -1)"', "'feature/x'", "HEAD~1", "@{-1}"):
            with self.subTest(name):
                self.assertEqual(guard_reason("Bash", {"command": f"git checkout {name}"}), "")

    def test_given_checkout_in_another_folder_when_guarding_then_the_file_is_looked_for_there(self) -> None:
        # otherwise everything is allowed in a temporary folder
        with tempfile.TemporaryDirectory() as folder, patch.object(guard, "is_separate", return_value=False):
            other = Path(folder).resolve() / "other tree"
            (other / "sub").mkdir(parents=True)
            subprocess.run(["git", "init", "-q", str(other)], check=True, env=NO_GIT_SETTINGS)
            (other / "sub/only-there.txt").write_text("x", encoding="utf-8")
            for command, denied in (
                (f"git -C '{other}' checkout sub/only-there.txt", True),
                (f"git -C '{other}' -C sub checkout -q only-there.txt", True),
                (f"git --git-dir='{other}/.git' --work-tree='{other}' -C '{other}/sub' checkout only-there.txt", True),
                (f"cd '{other}' && cd sub && git checkout only-there.txt", True),
                ('git -C "$OTHER" checkout only-there.txt', True),
                (f"git -C '{other}' checkout only-there.txt", False),
                ("git checkout only-there.txt", False),
            ):
                with self.subTest(command):
                    self.assertEqual("git switch" in guard_reason("Bash", {"command": command}), denied)

    def test_given_ignored_file_that_a_branch_has_when_switching_then_it_is_not_replaced(self) -> None:
        with tempfile.TemporaryDirectory() as folder, patch.object(guard, "is_separate", return_value=False):
            repo = Path(folder).resolve() / "repo"
            who = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "maintenance.auto=false"]
            env = {**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null"}
            git = lambda *args: subprocess.run(["git", "-C", str(repo), *who, *args], check=True, capture_output=True, env=env)
            subprocess.run(["git", "init", "-q", "-b", "main", str(repo)], check=True, env=env)
            (repo / ".gitignore").write_text("local.toml\n", encoding="utf-8")
            (repo / "sub").mkdir()
            git("add", "-A")
            git("commit", "-qm", "first")
            git("branch", "same")
            git("checkout", "-q", "-b", "theirs")
            (repo / "local.toml").write_text("theirs", encoding="utf-8")
            git("add", "-f", "local.toml")
            git("commit", "-qm", "second")
            git("checkout", "-q", "main")
            for command in ("checkout theirs", "switch theirs", "switch -q theirs", "checkout -b new theirs", "switch --detach theirs", "checkout -"):
                with self.subTest(command):
                    self.assertEqual(guard_reason("Bash", {"command": f"git -C '{repo}' {command}"}), "")
            (repo / "local.toml").write_text("mine", encoding="utf-8")
            (repo / "tools/a").mkdir(parents=True)
            (repo / "tools/a/run").touch()
            git("add", "-A")
            git("commit", "-qm", "folder")
            git("switch", "-qc", "flat")
            shutil.rmtree(repo / "tools")
            (repo / "tools").mkdir()
            (repo / "tools/a").touch()
            git("add", "-A")
            git("commit", "-qm", "file")
            git("switch", "-qc", "nested")
            (repo / "local.toml").unlink(missing_ok=True)
            (repo / "local.toml").mkdir()
            (repo / "local.toml/default").touch()
            git("add", "-f", "local.toml/default")
            git("commit", "-qm", "folder in place of a file")
            git("switch", "-q", "flat")
            git("update-ref", "refs/remotes/origin/new", "theirs")
            git("update-ref", "refs/remotes/upstream/topic/a", "theirs")
            git("switch", "-q", "main")
            (repo / "local.toml").unlink(missing_ok=True)
            git("switch", "-q", "theirs")
            git("switch", "-q", "main")
            (repo / "local.toml").write_text("mine", encoding="utf-8")
            for command, denied in (
                ("checkout -", True),
                ("switch flat", False),
                ("switch -c new", False),
                ("checkout --orphan new", False),
                ("switch new", True),
                ("switch topic/a", True),
                ("checkout theirs", True),
                ("switch theirs", True),
                ("switch nested", True),
                ("checkout -b new theirs", True),
                ("switch --detach theirs", True),
                ("switch same", False),
                ("checkout -b new", False),
                ("switch --no-overwrite-ignore theirs", False),
                ("switch nowhere", False),
                ('switch "$BRANCH"', True),
                ('checkout "$(git rev-parse theirs)"', True),
                ('switch --no-overwrite-ignore "$BRANCH"', False),
            ):
                with self.subTest(command):
                    self.assertEqual("local.toml" in guard_reason("Bash", {"command": f"git -C '{repo}' {command}"}), denied)
                    self.assertEqual("local.toml" in guard_reason("Bash", {"command": f"cd '{repo}/sub' && git {command}"}), denied)
                    self.assertEqual("local.toml" in guard_reason("Bash", {"command": f"bash -c {shlex.quote(f'git {command}')}"}, repo), denied)
            self.assertIn("local.toml", guard_reason("Bash", {"command": 'git -C "$PWD" switch theirs'}, repo))

    def test_given_usual_ways_to_check_out_a_file_when_guarding_then_all_are_stopped(self) -> None:
        for command in ("git checkout -p AGENTS.md", "yes | git checkout --patch", "cd docs && bash -c 'git checkout -qp ../AGENTS.md'", "git checkout AGENTS.md 2>&1 | tail -3", "git checkout --quiet docs", "(cd docs; git checkout agentic-workflow.md)", "bash -c 'cd docs && git checkout agentic-workflow.md'", 'sh -c "cd docs; git checkout agentic-workflow.md"', "eval 'cd docs && git checkout agentic-workflow.md'", "cd docs && bash -lc 'git checkout agentic-workflow.md'", "bash <<'X'\ncd docs\ngit checkout agentic-workflow.md\nX"):
            with self.subTest(command):
                self.assertTrue(guard_reason("Bash", {"command": command}))
        for command in ("git -C checkout docs", "bash -c 'git checkout agentic-workflow.md'", "git commit -m 'cd docs && git checkout agentic-workflow.md'", "git commit -m \"$(cat <<'EOF'\nUse git checkout docs\ngit checkout AGENTS.md\nEOF\n)\"", "gh pr create --body \"$(cat <<'EOF'\ncd docs\ngit checkout -p agentic-workflow.md\nEOF\n)\""):
            with self.subTest(command):
                self.assertEqual(guard_reason("Bash", {"command": command}), "")

    def test_given_repository_a_user_put_in_a_temporary_folder_when_guarding_then_its_work_is_protected(self) -> None:
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="my-project-") as folder:
            self.assertTrue(guard_reason("Bash", {"command": f"git -C {folder} reset --hard"}))

    def test_given_temporary_worktree_git_cannot_describe_when_guarding_then_it_is_not_exempt(self) -> None:
        with tempfile.TemporaryDirectory(dir="/tmp") as folder:
            command = {"command": f"git -C {folder} reset --hard"}
            self.assertEqual(guard_reason("Bash", command), "")
            (Path(folder) / ".git").write_text("gitdir: /unreadable\n", encoding="utf-8")
            self.assertTrue(guard_reason("Bash", command))

    def test_given_subfolder_when_everything_there_would_be_deleted_then_it_is_stopped(self) -> None:
        docs = ROOT / "docs"
        for tool, given, cwd in (
            ("Bash", {"command": "rm -rf *"}, docs),
            ("Bash", {"command": "find . -delete"}, docs),
            ("Bash", {"command": 'rm -rf "$PWD"'}, docs),
            ("Bash", {"command": "cd .. && rm -rf docs"}, docs),
            ("shell", {"command": "rm -rf ../.git", "workdir": "docs"}, ROOT),
            ("shell", {"command": "rm -rf *", "workdir": str(ROOT)}, docs),
        ):
            with self.subTest(given):
                self.assertTrue(guard_reason(tool, given, cwd))
        self.assertEqual(guard_reason("Bash", {"command": "rm -rf generated/*"}, docs), "")
        self.assertEqual(guard_reason("shell", {"command": "ls", "workdir": "x" * 300}, docs), "")

    def test_given_command_as_a_list_when_guarding_then_each_word_stays_whole(self) -> None:
        for script in ("rm -rf .", "git reset --hard", "cd docs; rm -rf ../*"):
            with self.subTest(script):
                self.assertTrue(guard_reason("shell", {"command": ["bash", "-lc", script]}))  # type: ignore[dict-item]
        for words in (["rm", "-rf", "my folder"], ["bash", "-lc", "git commit -m 'never run git reset --hard'"]):
            with self.subTest(words):
                self.assertEqual(guard_reason("shell", {"command": words}), "")  # type: ignore[dict-item]

    def test_given_grok_shell_tool_when_guarding_then_the_command_is_checked(self) -> None:
        self.assertTrue(guard_reason("run_terminal_command", {"command": "git push --force"}))
        self.assertTrue(guard_reason("run_terminal_cmd", {"command": "git push --force"}))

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
            str(home / ".ssh/config"),
            str(home / ".ssh/authorized_keys"),
            str(home / ".gitconfig"),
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
        self.assertTrue(guard_reason("Grep", {"pattern": "KEY", "glob": ".env.*"}))
        self.assertTrue(guard_reason("Glob", {"pattern": "**/.env"}))
        self.assertTrue(guard_reason("LS", {"path": str(Path.home() / ".codex")}))
        self.assertEqual(guard_reason("Glob", {"pattern": "**/*.rs"}), "")
        self.assertTrue(guard_reason("Grep", {"pattern": "KEY", "path": str(Path.home() / ".codex")}))
        self.assertEqual(guard_reason("Grep", {"pattern": "KEY", "glob": "*.rs", "path": "crates"}), "")
        self.assertEqual(guard_reason("Read", {"file_path": "crates/app/src/secrets/mod.rs"}), "")

    def test_given_quoted_secret_after_search_options_when_guarding_then_only_the_pattern_is_ignored(self) -> None:
        for command in (
            'grep -E "API_KEY|SECRET" ".env"',
            'grep -rE "token|key" "$HOME/.codex/auth.json"',
            'grep -f patterns.txt ".env.local"',
            'grep -e "a" -e "b" ".env"',
            'grep --regexp="a" ".env"',
            'rg -t rust "a" ".env"',
        ):
            with self.subTest(command):
                self.assertTrue(guard_reason("Bash", {"command": command}))
        for command in ('grep -r "git reset --hard" docs', 'rg -g "*.md" -e "git reset --hard" docs', 'grep -E "cat .env" docs'):
            with self.subTest(command):
                self.assertEqual(guard_reason("Bash", {"command": command}), "")

    def test_given_codex_patch_on_generated_file_when_guarding_then_it_is_denied(self) -> None:
        body = "*** Begin Patch\n*** Update File: .agents/rules/rust.md\n+x\n*** End Patch"
        self.assertTrue(guard_reason("apply_patch", {"command": body}))

    def test_given_agent_started_in_subfolder_when_writing_relative_path_then_it_is_denied(self) -> None:
        self.assertTrue(guard_reason("Write", {"file_path": "../.agents/rules/rust.md"}, cwd=ROOT / "docs"))


    def test_given_temporary_home_when_writing_agent_settings_then_only_the_real_home_is_protected(self) -> None:
        for home, denied in ((Path("/private/tmp/kw-test-home"), False), (Path.home(), True)):
            with self.subTest(home):
                self.assertEqual(bool(guard_reason("Write", {"file_path": str(home / ".claude/settings.json")})), denied)

    def test_given_settings_that_are_a_link_to_dotfiles_when_writing_them_then_they_are_still_protected(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            home = Path(folder) / "home"
            (home / "dotfiles/ghostty").mkdir(parents=True)
            (home / ".config").mkdir()
            (home / ".config/ghostty").symlink_to(home / "dotfiles/ghostty")
            with patch.dict(os.environ, {"HOME": str(home)}):
                denied = [bool(guard_reason("Write", {"file_path": str(home / name)})) for name in (".config/ghostty/config", "dotfiles/notes.md")]
        self.assertEqual(denied, [True, False])

    def test_given_link_to_dotfiles_when_naming_the_file_it_leads_to_then_it_is_as_protected_as_the_link(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            home = Path(folder) / "home"
            for name in ("codex", "ghostty", "claude"):
                (home / "dotfiles" / name).mkdir(parents=True)
            (home / ".config").mkdir()
            (home / ".claude").mkdir()
            (home / ".codex").symlink_to(home / "dotfiles/codex")
            (home / ".config/ghostty").symlink_to(home / "dotfiles/ghostty")
            (home / ".claude/settings.json").symlink_to(home / "dotfiles/claude/mine.json")
            dotfiles = home / "dotfiles"
            requests = [
                ("Read", {"file_path": str(dotfiles / "codex/auth.json")}, True),
                ("Write", {"file_path": str(dotfiles / "ghostty/config")}, True),
                ("Write", {"file_path": str(dotfiles / "claude/mine.json")}, True),
                ("Bash", {"command": f"cat {dotfiles}/codex/auth.json"}, True),
                ("Bash", {"command": f"cat {dotfiles.resolve()}/codex/auth.json"}, True),
                ("Bash", {"command": 'cat "$HOME/dotfiles/codex/auth.json"'}, True),
                ("Bash", {"command": "echo x > ~/dotfiles/ghostty/config"}, True),
                ("Read", {"file_path": str(dotfiles / "ghostty/config")}, False),
                ("Write", {"file_path": str(dotfiles / "claude/other.json")}, False),
                ("Bash", {"command": "cat ~/dotfiles/codex/notes.md"}, False),
            ]
            with patch.dict(os.environ, {"HOME": str(home)}):
                denied = [bool(guard_reason(tool, data)) for tool, data, _ in requests]
        self.assertEqual(denied, [expected for *_, expected in requests])

    def test_given_path_in_other_letter_case_when_guarding_then_it_is_still_judged(self) -> None:
        other = Path(str(ROOT).swapcase())
        if other.exists():  # only where the file system ignores case
            self.assertTrue(guard_reason("Write", {"file_path": str(other / ".agents/rules/rust.md")}))

    def test_given_reviewer_when_git_would_write_a_file_then_it_is_denied(self) -> None:
        for command in ("git diff HEAD --output=a.rs", "git log --output a.rs", "git show --output=a.rs"):
            with self.subTest(command), patch.dict(os.environ, {"KILLERWHALE_REVIEW": "1"}):
                self.assertTrue(guard_reason("Bash", {"command": command}))


class RepoRoot(unittest.TestCase):
    def test_given_subfolder_when_resolving_then_the_repository_root_is_returned(self) -> None:
        self.assertEqual(_hookio.repo_root({"cwd": str(ROOT / "scripts/agentic")}), ROOT)

    def test_given_another_repository_when_resolving_then_the_script_repository_is_returned(self) -> None:
        with tempfile.TemporaryDirectory() as other:
            subprocess.run(["git", "init", "-q", other], check=True, env=NO_GIT_SETTINGS)
            self.assertEqual(_hookio.repo_root({"cwd": other}), ROOT)


GOOD_TEST = """
#[cfg(test)]
mod tests {
    #[test]
    fn given_a_when_b_then_c() {
        // Given
        let text = "if for while { }"; // if is fine in strings and comments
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

    def test_given_condition_that_begins_with_a_type_when_linting_then_it_is_found(self) -> None:
        for line, count in (("if <i32 as Default>::default() == 0 {}", 1), ("match <u8>::MAX { _ => {} }", 1), ("let f: &dyn for<'a> Fn(&'a str) = &|_| {};", 0)):
            with self.subTest(line):
                source = GOOD_TEST.replace("// When", f"{line}\n    // When", 1)
                self.assertEqual(len(lint_tests.lint_source(source, "a.rs")), count)

    def test_given_each_violation_when_linting_then_it_is_reported(self) -> None:
        cases = {
            "name must be": GOOD_TEST.replace("given_a_when_b_then_c", "works"),
            "once each, in order": GOOD_TEST.replace("// When\n", "\n"),
            "no `for`": GOOD_TEST.replace("let r = 'x';", "let r = 'x'; for _ in 0..2 {}"),
            "no sleep": GOOD_TEST.replace("let r = 'x';", "let r = 'x'; std::thread::sleep(d);"),
            "no #[ignore]": GOOD_TEST.replace("#[test]\n", "#[test]\n    #[ignore]\n"),
            "— put tests that need": GOOD_TEST.replace("#[test]\n", "#[cfg_attr(test, test)]\n    #[ignore]\n"),
        }
        for expected, source in cases.items():
            with self.subTest(expected):
                problems = lint_tests.lint_source(source, "a.rs")
                self.assertEqual(len(problems), 1, problems)
                self.assertIn(expected, problems[0])

    def test_given_steps_only_inside_a_string_when_linting_then_they_do_not_count(self) -> None:
        source = '#[test]\nfn given_a_when_b_then_c() {\n    let x = r"\n// Given\n// When\n// Then\n";\n}\n'
        self.assertIn("found: []", "".join(lint_tests.lint_source(source, "a.rs")))

    def test_given_ignore_before_async_test_attribute_when_linting_then_it_is_reported(self) -> None:
        source = GOOD_TEST.replace("#[test]\n", '#[ignore = "slow"]\n    #[tokio::test]\n').replace("fn given", "async fn given")
        self.assertIn("no #[ignore]","".join(lint_tests.lint_source(source, "a.rs")))


    def test_given_test_disabled_through_attributes_when_linting_then_it_is_reported(self) -> None:
        for attributes in (
            "#[ignore]\n    #[case(Point { x: 1 })]\n    #[rstest]",
            "#[test]\n    #[cfg(any())]",
            "#[cfg(false)]\n    #[test]",
            '#[cfg_attr(all(not(any(miri, windows)), feature = "pty"), test)]\n    #[ignore]',
            '#[cfg_attr(feature = "a", cfg_attr(feature = "b", test))]\n    #[ignore]',
        ):
            with self.subTest(attributes):
                self.assertEqual(len(lint_tests.lint_source(GOOD_TEST.replace("#[test]", attributes), "a.rs")), 1)

    def test_given_neighbor_is_ignored_when_linting_then_only_the_neighbor_is_blamed(self) -> None:
        attribute = '#[ignore]\n#[cfg_attr(any(feature = "x", test), allow(dead_code))]\nfn helper'
        source = GOOD_TEST.replace("fn helper", attribute)
        self.assertEqual(lint_tests.lint_source(source, "a.rs"), [])


class StopGateRunner(unittest.TestCase):
    def test_given_command_when_running_then_it_sees_no_user_settings(self) -> None:
        script = f'[ "$HOME" != "{Path.home()}" ] && [ "$GIT_CONFIG_GLOBAL" = /dev/null ] && [ -n "$CARGO_HOME" ]'
        self.assertIsNone(stop_gate.run(["sh", "-c", script], ROOT, timeout=60))

    def test_given_personal_profiles_when_running_then_they_are_not_passed_on(self) -> None:
        with patch.dict(os.environ, {"CODEX_HOME": "/x", "XDG_CONFIG_HOME": "/x", "GITHUB_TOKEN": "x", "CARGO_REGISTRY_TOKEN": "x"}):
            env = stop_gate.isolated_env("/tmp/home")
        self.assertFalse({"CODEX_HOME", "XDG_CONFIG_HOME", "GITHUB_TOKEN", "CARGO_REGISTRY_TOKEN"} & env.keys())

    def test_given_timeout_when_running_then_grandchildren_are_ended_too(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            pid_file = Path(tmp) / "pid"
            failure = stop_gate.run(["sh", "-c", f"sleep 60 & echo $! > {pid_file}; wait"], ROOT, timeout=5)
            self.assertIn("Timed out", failure or "")
            state = subprocess.run(["ps", "-o", "stat=", "-p", pid_file.read_text().strip()], capture_output=True, text=True)
            self.assertIn(state.stdout.strip()[:1], {"", "Z"})

    def test_given_check_that_leaves_a_helper_when_it_ends_then_the_helper_ends_too(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            pid = Path(tmp) / "pid"
            self.assertIsNone(stop_gate.run(["sh", "-c", f"sleep 60 & echo $! > {pid}"], ROOT, timeout=60))
            wait_until(lambda: subprocess.run(["ps", "-p", pid.read_text().strip()], capture_output=True).returncode != 0)

    def test_given_gate_that_is_told_to_end_when_running_then_its_children_end_too(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            pid = Path(folder) / "pid"
            code = (
                "import signal, sys; from pathlib import Path; import stop_gate\n"
                "signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))\n"
                f"stop_gate.run(['sh', '-c', 'echo $$ > {pid}.new; mv {pid}.new {pid}; sleep 30; true'], Path('/'), 60)"
            )
            env = {**os.environ, "PYTHONPATH": os.pathsep.join(sys.path[:2])}
            gate = subprocess.Popen([sys.executable, "-B", "-c", code], env=env)
            wait_until(pid.exists)
            gate.terminate()
            gate.wait(10)
            wait_until(lambda: subprocess.run(["ps", "-p", pid.read_text().strip()], capture_output=True).returncode != 0)

    def test_given_order_to_end_while_a_check_starts_when_running_then_the_check_ends_too(self) -> None:
        started: list[subprocess.Popen[bytes]] = []
        start = subprocess.Popen

        def told_to_end(*args: Any, **options: Any) -> subprocess.Popen[bytes]:
            started.append(start(*args, **options))
            os.kill(os.getpid(), signal.SIGTERM)
            return started[0]

        before = signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
        self.addCleanup(signal.signal, signal.SIGTERM, before)
        with patch.object(stop_gate.subprocess, "Popen", side_effect=told_to_end), self.assertRaises(SystemExit):
            stop_gate.run(["sleep", "60"], ROOT, timeout=60)
        self.assertIsNotNone(started[0].returncode)

    def test_given_order_to_end_once_a_check_is_done_when_its_helpers_are_ended_then_they_end_first(self) -> None:
        before = signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
        self.addCleanup(signal.signal, signal.SIGTERM, before)
        ended = []

        def told_to_end(process: subprocess.Popen[bytes]) -> int:
            os.kill(os.getpid(), signal.SIGTERM)
            ended.append(end_rest(process))
            return ended[0]

        end_rest = stop_gate.end_rest
        with patch.object(stop_gate, "end_rest", side_effect=told_to_end), self.assertRaises(SystemExit):
            stop_gate.run(["true"], ROOT, timeout=60)
        self.assertEqual((ended, signal.pthread_sigmask(signal.SIG_BLOCK, ())), ([0], set()))

    def test_given_check_that_asks_which_signals_wait_when_running_then_none_does(self) -> None:
        code = "import signal, sys; sys.exit(bool(signal.pthread_sigmask(signal.SIG_BLOCK, ())))"
        self.assertIsNone(stop_gate.run([sys.executable, "-c", code], ROOT, timeout=60))

    def test_given_agent_that_is_gone_when_its_gate_still_runs_then_the_checks_end(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            pid = Path(folder) / "pid"
            code = f"import stop_gate; from pathlib import Path\nstop_gate.run(['sh', '-c', 'echo $$ > {pid}.new; mv {pid}.new {pid}; sleep 60; true'], Path('/'), 60)"
            start = f"import subprocess, sys, time\nsubprocess.Popen([sys.executable, '-B', '-c', {code!r}])\ntime.sleep(60)"
            env = {**os.environ, "PYTHONPATH": os.pathsep.join(sys.path[:2])}
            agent = subprocess.Popen([sys.executable, "-B", "-c", start], env=env)
            wait_until(pid.exists)
            agent.kill()
            agent.wait(10)
            wait_until(lambda: subprocess.run(["ps", "-p", pid.read_text().strip()], capture_output=True).returncode != 0)

    def test_given_agent_that_was_gone_before_the_first_command_when_running_then_it_ends_at_once(self) -> None:
        with patch.object(_hookio, "AGENT", 1), self.assertRaises(SystemExit):
            stop_gate.run(["sleep", "60"], ROOT, timeout=60)

    def test_given_process_one_as_the_parent_when_asking_for_the_agent_then_only_a_container_may_have_one(self) -> None:
        for platform, gone in (("darwin", True), ("linux", False)):
            with patch.object(_hookio, "AGENT", 1), patch.object(_hookio.os, "getppid", return_value=1), patch.object(_hookio.sys, "platform", platform):
                self.assertEqual(_hookio.agent_is_gone(), gone)

    def test_given_nextest_when_checking_rust_then_doc_tests_run_too(self) -> None:
        for found, count in (("/bin/cargo-nextest", 1), (None, 0)):  # `cargo test` runs them itself
            with patch.object(stop_gate.shutil, "which", return_value=found), patch.object(stop_gate, "run", return_value=None) as run:
                stop_gate.rust_problems(ROOT)
            self.assertEqual(sum("--doc" in call.args[0] for call in run.call_args_list), count)

    def test_given_hook_command_when_a_shell_runs_it_then_the_hook_takes_its_place(self) -> None:
        for settings in (".claude/settings.json", ".codex/hooks.json"):
            for groups in json.loads((ROOT / settings).read_text(encoding="utf-8"))["hooks"].values():
                for hook in (hook for group in groups for hook in group["hooks"]):
                    self.assertIn('|| exec python3 "$f"', hook["command"], settings)

    def test_given_silent_failure_when_running_then_it_is_not_a_pass(self) -> None:
        self.assertIn("Exit code 3", stop_gate.run(["sh", "-c", "exit 3"], ROOT, timeout=60) or "")

    def test_given_two_runs_of_the_same_failing_tests_when_comparing_then_they_are_the_same_problem(self) -> None:
        run = "Nextest run ID {}\n  FAIL [   0.0{}s] (1/2) sr a::{}\n  FAIL [   0.02s] (2/2) sr a::{}\n"
        first, second, other = run.format("ab-1", 1, "x", "y"), run.format("cd-2", 5, "y", "x"), run.format("ab-1", 1, "x", "z")
        self.assertEqual(stop_gate.identity(first), stop_gate.identity(second))
        self.assertNotEqual(stop_gate.identity(first), stop_gate.identity(other))


class RustMask(unittest.TestCase):
    def test_given_strings_comments_and_lifetimes_when_masking_then_only_code_remains(self) -> None:
        source = 'fn f<\'a>(x: &\'a str) { /* a /* b */ c */ r#"}"#; b"}"; \'}\' } // }'
        masked = mask(source)
        self.assertEqual(len(masked), len(source))
        self.assertEqual(masked.count("}"), 1)
        self.assertIn("fn f<'a>(x: &'a str)", masked)


HANGUL = "\ud55c\uae00"  # escaped so this file passes the language lint


class LanguageLint(unittest.TestCase):
    def test_given_hangul_in_a_doc_when_linting_then_the_line_is_reported(self) -> None:
        problems = lint_language.lint_source(f"# Title\n{HANGUL}\n", "docs/a.md")
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("docs/a.md:2", problems[0])

    def test_given_korean_translation_when_checking_then_only_the_known_ones_may_have_hangul(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            subprocess.run(["git", "init", "-q", tmp], check=True, env=NO_GIT_SETTINGS)
            for name in ("README.ko.md", "CONTRIBUTING.ko.md", "README.md", "docs/a.ko.md", "docs/README.ko.md"):
                (root / name).parent.mkdir(exist_ok=True)
                (root / name).write_text(HANGUL, encoding="utf-8")
            problems = lint_language.check(root)
        self.assertEqual([p.split(":")[0] for p in problems], ["README.md", "docs/README.ko.md", "docs/a.ko.md"])

    def test_given_marker_or_frontmatter_description_when_linting_then_it_is_allowed(self) -> None:
        source = f'---\nname: a\ndescription: use on "{HANGUL}"\n---\npath {HANGUL} <!-- lang-ok -->\n'
        self.assertEqual(lint_language.lint_source(source, "a.md"), [])

    def test_given_description_line_outside_frontmatter_when_linting_then_it_is_reported(self) -> None:
        for label, source in (("a.md", f"---\nname: a\n---\ndescription: {HANGUL}\n"), ("a.py", f"---\ndescription: {HANGUL}\n---\n")):
            with self.subTest(label):
                self.assertEqual(len(lint_language.lint_source(source, label)), 1)

    def test_given_rust_source_when_linting_then_only_comments_are_checked(self) -> None:
        source = f'let a = "{HANGUL} // {HANGUL}";\nlet b = r#"{HANGUL}"#; // {HANGUL}\n/* a\n{HANGUL} */\n'
        problems = lint_language.lint_source(source, "a.rs")
        self.assertEqual([p.split(": ")[0] for p in problems], ["a.rs:2", "a.rs:4"])

    def test_given_ignored_and_skipped_files_when_checking_then_only_the_rest_are_reported(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            subprocess.run(["git", "init", "-q", tmp], check=True, env=NO_GIT_SETTINGS)
            (root / ".gitignore").write_text("ignored.md\n", encoding="utf-8")
            for name in ("new.md", "ignored.md", "target/a.md", ".upstream/a.md", ".claude/worktrees/a.md", "a.txt"):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_text(HANGUL, encoding="utf-8")
            problems = lint_language.check(root)
        self.assertEqual([p.split(":")[0] for p in problems], ["new.md"])

    def test_given_texts_of_the_window_when_checking_then_only_translations_may_have_hangul(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            subprocess.run(["git", "init", "-q", tmp], check=True, env=NO_GIT_SETTINGS)
            texts = root / "crates/kw-core/locales"
            for name in ("ko.json", "en.json", "ko.md", "old/ko.json", "../ko.json"):
                (texts / name).parent.mkdir(parents=True, exist_ok=True)
                (texts / name).write_text(HANGUL, encoding="utf-8")
            problems = lint_language.check(root)
        reported = [p.split(":")[0].removeprefix("crates/kw-core/") for p in problems]
        self.assertEqual(reported, ["ko.json", "locales/en.json", "locales/ko.md", "locales/old/ko.json"])

    def test_given_no_repository_when_checking_then_it_fails_instead_of_passing(self) -> None:
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(doc_sync.GitError):
            lint_language.check(Path(tmp))


class RustComments(unittest.TestCase):
    def test_given_code_strings_and_comments_when_extracting_then_only_comments_remain(self) -> None:
        source = 'let a = "// no"; // yes\n/* a /* b */ c */ x'
        found = comments(source)
        self.assertEqual(len(found), len(source))
        self.assertEqual(found.split(), ["//", "yes", "/*", "a", "/*", "b", "*/", "c", "*/"])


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


    def test_given_rule_with_a_folder_when_reporting_then_any_doc_in_it_counts_and_nothing_else(self) -> None:
        doc_map = doc_sync.DocMap(("crates/**",), (), (doc_sync.Rule(("crates/**",), ("docs/design/",), ""),))
        code = "crates/a/src/lib.rs"
        inside = ("agents.md", "picture.png", "old/agents.md", "empty.md", "gone.md")
        others = ("docs/designs.md", *(f"docs/design/{name}" for name in inside))
        with tempfile.TemporaryDirectory() as tmp, patch.object(doc_sync, "ROOT", Path(tmp)), patch.object(doc_sync, "verify", return_value=[]):
            for other in others[:-1]:
                (Path(tmp) / other).parent.mkdir(parents=True, exist_ok=True)
                (Path(tmp) / other).write_text("" if "empty" in other else "Text\n", encoding="utf-8")
            enough = [other for other in others if not doc_sync.build_report([code, other], doc_map, {}, {}).missing]
        self.assertEqual(enough, ["docs/design/agents.md"])

    def test_given_marker_between_two_inline_codes_when_verifying_then_mismatch_is_found(self) -> None:
        with tempfile.TemporaryDirectory() as tmp, patch.object(doc_sync, "ROOT", Path(tmp)):
            (Path(tmp) / "a.rs").write_text("const MAX: usize = 8;\n", encoding="utf-8")
            doc = Path(tmp) / "a.md"
            doc.write_text("`MAX` is <!-- sync: a.rs::MAX -->99<!-- /sync --> and `MIN` is `<!-- sync: b.rs::X -->`\n", encoding="utf-8")
            problems = doc_sync.verify_markers([doc])
        self.assertEqual(len(problems), 1)
        self.assertIn("99", problems[0])

    def test_given_closing_tag_as_an_example_when_verifying_then_it_is_not_checked(self) -> None:
        with tempfile.TemporaryDirectory() as tmp, patch.object(doc_sync, "ROOT", Path(tmp)):
            doc = Path(tmp) / "a.md"
            doc.write_text("Use ``<!-- /sync -->`` or `<!-- /sync -->` here, and `` ` `` too.\n", encoding="utf-8")
            self.assertEqual(doc_sync.verify_markers([doc]), [])

    def test_given_marker_closed_on_another_line_when_verifying_then_it_is_a_problem(self) -> None:
        with tempfile.TemporaryDirectory() as tmp, patch.object(doc_sync, "ROOT", Path(tmp)):
            (Path(tmp) / "a.rs").write_text("const MAX: usize = 8;\n", encoding="utf-8")
            doc = Path(tmp) / "a.md"
            doc.write_text("<!-- sync: a.rs::MAX -->\n99\n<!-- /sync -->\n", encoding="utf-8")
            problems = doc_sync.verify_markers([doc])
        self.assertEqual(len(problems), 1)
        self.assertIn("a.md:3", problems[0])

    def test_given_link_that_leads_outside_when_verifying_then_nothing_in_it_is_printed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryDirectory() as outside, patch.object(doc_sync, "ROOT", Path(tmp)):
            (Path(outside) / "own.rs").write_text('const KEY: &str = "private";\n', encoding="utf-8")
            (Path(outside) / "own.md").write_text("[private](nowhere.md)\n", encoding="utf-8")
            (Path(tmp) / "docs").mkdir()
            (Path(tmp) / "docs/linked.md").symlink_to(Path(outside) / "own.md")
            (Path(tmp) / "a.rs").symlink_to(Path(outside) / "own.rs")
            (Path(tmp) / "docs/a.md").write_text("<!-- sync: a.rs::KEY -->x<!-- /sync -->\n", encoding="utf-8")
            subprocess.run(["git", "init", "-q", tmp], check=True, env=NO_GIT_SETTINGS)
            problems = doc_sync.verify_markers(doc_sync.all_docs()) + doc_sync.verify_links(doc_sync.all_docs())
        self.assertEqual(problems, ["docs/a.md:1: sync target is outside of the repository → a.rs"])

    def test_given_documents_for_users_when_verifying_then_broken_links_in_translations_are_found(self) -> None:
        names = ["CONTRIBUTING.ko.md", "CONTRIBUTING.md", "README.ko.md", "README.md"]
        with tempfile.TemporaryDirectory() as tmp, patch.object(doc_sync, "ROOT", Path(tmp)):
            subprocess.run(["git", "init", "-q", tmp], check=True, env=NO_GIT_SETTINGS)
            for name in names:
                (Path(tmp) / name).write_text("[gone](gone.md)\n", encoding="utf-8")
            problems = doc_sync.verify_links(doc_sync.all_docs())
        self.assertEqual(problems, [f"{name}: broken link → gone.md" for name in names])

    def test_given_text_and_number_constants_when_verifying_then_only_numbers_may_have_separators(self) -> None:
        with tempfile.TemporaryDirectory() as tmp, patch.object(doc_sync, "ROOT", Path(tmp)):
            (Path(tmp) / "a.rs").write_text('const N: usize = 1024;\nconst S: &str = "oldname";\n', encoding="utf-8")
            doc = Path(tmp) / "a.md"
            doc.write_text("<!-- sync: a.rs::N -->1,024<!-- /sync --> <!-- sync: a.rs::S -->old_name<!-- /sync -->\n", encoding="utf-8")
            problems = doc_sync.verify_markers([doc])
        self.assertEqual(len(problems), 1)
        self.assertIn("old_name", problems[0])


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
    """Temporary repository with a copy of the files the checks read. Checked with real git and real hook processes."""

    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name).resolve()
        self.repo = self.base / "main"
        for name in (".claude", ".codex", ".pi", ".agents", "scripts", "docs"):
            shutil.copytree(ROOT / name, self.repo / name, ignore=shutil.ignore_patterns("__pycache__", "worktrees"))
        for name in ("AGENTS.md", "CLAUDE.md", ".gitignore"):
            shutil.copy(ROOT / name, self.repo / name)
        if (ROOT / "crates").is_dir():  # docs hold sync markers that point into the code
            # Without its manifest a crate is only text: no test here waits for a build of the product.
            shutil.copytree(ROOT / "crates", self.repo / "crates", ignore=shutil.ignore_patterns("Cargo.toml"))
        self.git("init", "-q", "-b", "main")
        # Git tidies up in the background after a commit, and would still write while the folder is removed.
        self.git("config", "maintenance.auto", "false")
        self.commit("init")

    def git(self, *args: str, cwd: Path | None = None) -> str:
        # an inherited GIT_DIR is already gone: the top of this file removes every GIT_ variable
        env = {**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null"}
        identity = ("-c", "user.name=t", "-c", "user.email=t@example.invalid")
        return subprocess.run(
            ["git", *identity, *args], cwd=cwd or self.repo, env=env, check=True, capture_output=True, text=True
        ).stdout

    def commit(self, message: str) -> None:
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)

    def script(self, path: str, *args: str, payload: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
        env = {k: v for k, v in os.environ.items() if k != "KILLERWHALE_REVIEW"} | {"GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null"}
        return subprocess.run(
            [sys.executable, "-B", str(self.repo / path), *args],
            input=json.dumps(payload or {}), cwd=self.repo, env=env, capture_output=True, text=True, check=False,
        )  # fmt: skip

    def stop(self, cwd: Path, session: str) -> dict[str, str]:
        out = self.script("scripts/agent-hooks/stop_gate.py", payload={"cwd": str(cwd), "session_id": session})
        return json.loads(out.stdout or "{}")

    def test_given_linked_worktree_subfolder_when_stopping_then_that_worktree_is_checked(self) -> None:
        worktree = self.base / "linked"
        self.git("branch", "develop")
        self.git("worktree", "add", "-q", str(worktree))
        (worktree / "docs/architecture.md").write_text("[x](missing.md)\n", encoding="utf-8")
        self.assertIn("missing.md", self.stop(worktree / "scripts/agentic", "a")["reason"])
        self.assertEqual(self.stop(self.repo, "a"), {})

    def test_given_worktree_with_a_newline_in_its_name_when_stopping_in_a_subfolder_then_it_is_checked(self) -> None:
        worktree = self.base / "two\nlines"
        self.git("worktree", "add", "-q", "-b", "lines", str(worktree))
        (worktree / "docs/architecture.md").write_text("[x](missing.md)\n", encoding="utf-8")
        self.assertIn("missing.md", self.stop(worktree / "scripts/agentic", "a")["reason"])

    def test_given_file_in_another_worktree_when_editing_then_that_worktree_is_checked(self) -> None:
        worktree = self.base / "linked"
        self.git("worktree", "add", "-q", str(worktree))
        (worktree / "docs/architecture.md").write_text("[x](missing.md)\n", encoding="utf-8")
        payload = {"cwd": str(self.repo), "tool_name": "Edit", "tool_input": {"file_path": str(worktree / "docs/architecture.md")}}
        self.assertIn("missing.md", self.script("scripts/agent-hooks/post_edit.py", payload=payload).stdout)

        for path, denied in ((".agents/rules/rust.md", True), (".codex/config.toml", False)):
            payload["tool_input"] = {"file_path": str(worktree / path)}
            out = self.script("scripts/agent-hooks/guard.py", payload=payload)
            self.assertEqual("deny" in out.stdout, denied, path)

    def test_given_hooks_that_hand_back_when_editing_then_it_ends(self) -> None:
        worktree = self.base / "linked"
        self.git("worktree", "add", "-q", str(worktree))
        # as an older version of the hooks did: it goes by cwd
        back = f"import subprocess, sys\nsys.exit(subprocess.run([sys.executable, '{self.repo}/scripts/agent-hooks/post_edit.py']).returncode)\n"
        (worktree / "scripts/agent-hooks/post_edit.py").write_text(back, encoding="utf-8")
        payload = {"cwd": str(self.repo), "tool_name": "Edit", "tool_input": {"file_path": str(worktree / "docs/architecture.md")}}
        self.assertEqual(self.script("scripts/agent-hooks/post_edit.py", payload=payload).returncode, 0)

    def test_given_every_hook_when_run_as_a_process_then_it_ends_well(self) -> None:
        for path in sorted((self.repo / "scripts/agent-hooks").glob("[a-z]*.py")):
            with self.subTest(path.name):
                out = self.script(f"scripts/agent-hooks/{path.name}", payload={"cwd": str(self.repo / "docs")})
                self.assertEqual((out.returncode, out.stderr), (0, ""))
        self.assertIn("conventions", self.script("scripts/agent-hooks/session_start.py").stdout)

    def test_given_git_variables_of_another_repository_when_a_hook_runs_then_this_one_is_still_guarded(self) -> None:
        other = self.base / "other"
        self.git("init", "-q", str(other))
        env = {**os.environ, "GIT_DIR": str(other / ".git"), "GIT_WORK_TREE": str(other), "CLAUDE_PROJECT_DIR": str(self.repo / "docs")}
        payload = json.dumps({"cwd": str(self.repo / "docs"), "tool_name": "Write", "tool_input": {"file_path": "../.agents/rules/rust.md"}})
        for settings in (".claude/settings.json", ".codex/hooks.json"):
            command = json.loads((ROOT / settings).read_text(encoding="utf-8"))["hooks"]["PreToolUse"][0]["hooks"][0]["command"]
            for shell in ("sh", "bash", "zsh"):
                if shutil.which(shell):
                    with self.subTest(settings, shell=shell):
                        out = subprocess.run([shell, "-c", command], input=payload, cwd=self.repo / "docs", env=env, capture_output=True, text=True)
                        self.assertIn("deny", out.stdout, out.stderr)

    def test_given_folder_that_is_gone_when_codex_runs_a_hook_there_then_it_ends_at_once(self) -> None:
        groups = json.loads((ROOT / ".codex/hooks.json").read_text(encoding="utf-8"))["hooks"]
        gone = self.repo / "gone"
        self.git("branch", "develop")
        for event, (group, *_) in groups.items():
            for shell in filter(shutil.which, ("sh", "bash", "zsh", "dash")):
                with self.subTest(event, shell=shell):
                    gone.mkdir()
                    script = f"rmdir ../gone; {group['hooks'][0]['command']}"
                    out = subprocess.run([shell, "-c", script], input="{}", cwd=gone, capture_output=True, text=True, timeout=20)
                    self.assertEqual(out.returncode, 0, out.stderr)

    def test_given_repository_inside_ours_when_codex_runs_a_hook_there_then_it_is_still_guarded(self) -> None:
        nested = self.repo / ".upstream/orca/src"
        self.git("init", "-q", str(nested.parent))
        nested.mkdir()
        groups = json.loads((ROOT / ".codex/hooks.json").read_text(encoding="utf-8"))["hooks"]
        payload = json.dumps({"cwd": str(nested), "tool_name": "Bash", "tool_input": {"command": "git reset --hard"}})
        found = {}
        for event, (group, *_) in groups.items():
            out = subprocess.run(["sh", "-c", group["hooks"][0]["command"]], input=payload, cwd=nested, capture_output=True, text=True)
            self.assertEqual((out.returncode, out.stderr), (0, ""), event)
            found[event] = out.stdout
        self.assertIn("deny", found["PreToolUse"])
        self.assertIn("conventions", found["SessionStart"])
        elsewhere = subprocess.run(["sh", "-c", groups["PreToolUse"][0]["hooks"][0]["command"]], input=payload, cwd=self.base, capture_output=True, text=True)
        self.assertEqual((elsewhere.returncode, elsewhere.stdout, elsewhere.stderr), (0, "", ""))

    def test_given_worktree_of_ours_in_a_temporary_folder_when_guarding_then_shared_work_is_protected(self) -> None:
        linked, other = self.base / "linked", self.base / "other"
        spaced = self.base / "my wt"
        self.git("worktree", "add", "-q", "-b", "spaced", str(spaced))
        self.git("worktree", "add", "-q", str(linked))
        self.git("init", "-q", str(other))
        folders = ((linked, True), (other, False), (f'"{spaced}"', True), (f"'{spaced}'", True), (str(spaced).replace(" ", "\\ "), True))
        for folder, denied in folders:
            payload = {"cwd": str(self.repo), "tool_name": "Bash", "tool_input": {"command": f"git -C {folder} stash clear"}}
            self.assertEqual("deny" in self.script("scripts/agent-hooks/guard.py", payload=payload).stdout, denied, folder)

    def test_given_worktree_with_the_only_copy_of_a_commit_or_a_program_when_removing_it_then_it_is_stopped(self) -> None:
        plain, alone, used = (self.base / name for name in ("plain", "alone", "used"))
        self.git("worktree", "add", "-q", str(plain))
        self.git("worktree", "add", "-q", "--detach", str(alone))
        self.git("-C", str(alone), "commit", "-q", "--allow-empty", "--no-gpg-sign", "-m", "only here")
        self.git("worktree", "add", "-q", str(used))
        noted, built = self.base / "noted", self.base / "built"
        for tree, file in ((noted, "docs/notes.local.md"), (built, "target/debug/kw")):
            self.git("worktree", "add", "-q", str(tree))
            exclude = self.repo / ".git/info/exclude"
            exclude.parent.mkdir(exist_ok=True)
            exclude.write_text("*.local.md\ntarget/\n", encoding="utf-8")
            (tree / file).parent.mkdir(parents=True, exist_ok=True)
            (tree / file).touch()
        program = subprocess.Popen(["sleep", "60"], cwd=used / "docs")
        self.addCleanup(lambda: (program.kill(), program.wait()))
        cases = ((f"git worktree remove {plain}", None), (f"git worktree remove {built}", None), (f"git worktree remove {noted}", "notes.local.md"), (f"git worktree remove {alone}", "no branch"), (f"git worktree remove {alone.name}", "no branch"), (f"cd .. && git -C {self.repo.name} worktree remove ../used", "still runs"),
                 (f"bash -c 'git worktree remove {alone}'", "no branch"), (f'eval "git worktree remove {used}"', "still runs"), (f"sh -c 'cd .. && git -C {self.repo.name} worktree remove plain'", None))  # fmt: skip
        for command, expected in cases:
            with self.subTest(command):
                out = self.script("scripts/agent-hooks/guard.py", payload={"cwd": str(self.repo), "tool_name": "Bash", "tool_input": {"command": command}}).stdout
                self.assertIn(expected or "", out)
                self.assertEqual("deny" in out, expected is not None)

    def guarded(self, command: str, path: str, cwd: Path | None = None) -> tuple[str, float]:
        """What the guard says, and how long it takes, when programs are looked for in `path` first."""
        env = {k: v for k, v in os.environ.items() if k != "KILLERWHALE_REVIEW"} | {"GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null", "PATH": f"{path}:{os.environ['PATH']}"}
        payload = json.dumps({"cwd": str(cwd or self.repo), "tool_name": "Bash", "tool_input": {"command": command}})
        began = time.monotonic()
        done = subprocess.run([sys.executable, "-B", str(self.repo / "scripts/agent-hooks/guard.py")], input=payload, cwd=self.repo, env=env, capture_output=True, text=True, check=False)
        self.assertEqual((done.returncode, done.stderr), (0, ""))
        return (json.loads(done.stdout)["hookSpecificOutput"]["permissionDecisionReason"] if done.stdout else ""), time.monotonic() - began

    def program(self, name: str, text: str) -> str:
        """A folder with a program of that name."""
        folder = Path(tempfile.mkdtemp(dir=self.base))
        (folder / name).write_text(f"#!/bin/sh\n{text}\n", encoding="utf-8")
        (folder / name).chmod(0o755)
        return str(folder)

    def test_given_git_that_fails_when_work_may_be_lost_then_the_command_is_refused(self) -> None:
        git = shutil.which("git")
        (self.repo / ".git/info").mkdir(exist_ok=True)
        (self.repo / ".git/info/exclude").write_text("local.toml\n", encoding="utf-8")
        self.git("switch", "-qc", "theirs")
        (self.repo / "local.toml").write_text("theirs", encoding="utf-8")
        self.git("add", "-f", "local.toml")
        self.git("commit", "-qm", "tracked")
        self.git("switch", "-q", "main")
        self.git("branch", "same")
        (self.repo / "local.toml").write_text("mine", encoding="utf-8")
        linked = self.base / "linked"
        self.git("worktree", "add", "-q", str(linked), "same")
        self.git("worktree", "add", "-q", "--detach", str(self.base / "third"))
        failing = lambda word: self.program("git", f'for word in "$@"; do [ "$word" = "{word}" ] && exit 128; done\nexec "{git}" "$@"')
        works = self.program("unused", "")
        for command, broken in (("git switch theirs", "diff"), ("git switch theirs", "--show-toplevel"), ('git switch "$BRANCH"', "for-each-ref"), ("git switch theirs", "rev-parse"),
                                ("git switch theirs", "ls-files"), (f"git --git-dir={self.repo}/.git switch theirs", "--show-toplevel"), (f"git worktree remove {linked}", "rev-parse"), (f"git worktree remove {linked}", "list"),
                                (f"git worktree remove {linked}", "for-each-ref"), (f"git worktree remove {linked}", "ls-files"), (f"rm -rf {linked}", "list"), (f"rm -rf {linked}", "worktree"), (f"rm -rf {self.repo}", "rev-parse")):  # fmt: skip
            with self.subTest(command, broken=broken):
                self.assertTrue(self.guarded(command, failing(broken))[0])
        for command in ("git switch main", f"git worktree remove {linked}", f"rm -rf {linked}/target", "git -C not-there switch theirs", f"git -C {self.base} switch theirs"):
            with self.subTest(command):
                self.assertEqual(self.guarded(command, works)[0], "")

    def test_given_linked_worktree_when_deleting_from_it_then_every_other_tree_is_protected(self) -> None:
        linked, other = self.base / "linked", self.base / "other"
        self.git("worktree", "add", "-q", str(linked))
        self.git("worktree", "add", "-q", str(other))
        guard_there = linked / "scripts/agent-hooks/guard.py"
        for target, denied in ((self.repo, True), (self.repo / ".git", True), (other, True), (linked, True), (self.base, True), (other / "docs", False)):
            with self.subTest(target):
                payload = json.dumps({"cwd": str(linked / "docs"), "tool_name": "Bash", "tool_input": {"command": f"rm -rf {target}"}})
                done = subprocess.run([sys.executable, "-B", str(guard_there)], input=payload, cwd=linked, capture_output=True, text=True, check=False)
                self.assertEqual(("deny" in done.stdout, done.stderr), (denied, ""))

    def test_given_repository_that_keeps_its_data_elsewhere_when_deleting_then_only_whole_trees_are_protected(self) -> None:
        elsewhere = self.base / "data"
        self.git("init", "-q", f"--separate-git-dir={elsewhere}")
        for target, denied in ((self.repo / "target/debug", False), (self.repo / "docs", False), (self.repo, True), (elsewhere, True)):
            with self.subTest(target):
                self.assertEqual(bool(self.guarded(f"rm -rf {target}", self.program("unused", ""))[0]), denied)

    def test_given_check_that_does_not_end_when_guarding_then_it_refuses_before_the_tool_gives_up(self) -> None:
        self.git("branch", "other")
        reason, took = self.guarded("git switch other", self.program("git", "exec sleep 60"))
        self.assertIn("took too long", reason)
        self.assertLess(took, json.loads((ROOT / ".claude/settings.json").read_text())["hooks"]["PreToolUse"][0]["hooks"][0]["timeout"])

    def test_given_many_branches_when_only_the_shell_knows_which_one_then_git_is_asked_once_for_each(self) -> None:
        for number in range(12):
            self.git("branch", f"b{number}")
        calls = self.base / "calls"
        path = self.program("git", f'echo x >> "{calls}"\nexec "{shutil.which("git")}" "$@"')
        self.guarded('git switch "$BRANCH"', path)
        self.assertLess(calls.read_text().count("x"), 13 + 10)

    @unittest.skipIf(Path("/proc/self/cwd").exists(), "programs are listed without lsof")
    def test_given_several_worktrees_when_removing_them_then_programs_are_listed_once(self) -> None:
        names = [f"wt{number}" for number in range(4)]
        for name in names:
            self.git("worktree", "add", "-q", str(self.base / name))
        calls = self.base / "calls"
        path = self.program("lsof", f'echo x >> "{calls}"\necho n/')
        self.assertEqual(self.guarded(" && ".join(f"git worktree remove ../{name}" for name in names), path)[0], "")
        self.assertEqual(calls.read_text(), "x\n")

    def test_given_repository_named_by_an_option_when_removing_a_worktree_from_outside_then_it_is_still_checked(self) -> None:
        alone, plain = self.base / "alone", self.base / "plain"
        self.git("worktree", "add", "-q", str(plain))
        self.git("worktree", "add", "-q", "--detach", str(alone))
        self.git("-C", str(alone), "commit", "-q", "--allow-empty", "--no-gpg-sign", "-m", "only here")
        repo = f"{self.repo}/.git"
        cases = ((f"git --git-dir={repo} worktree remove alone", "no branch"), (f"git --git-dir {repo} worktree remove alone", "no branch"), (f"git --git-dir={repo} worktree remove plain", None),
                 (f"GIT_DIR={repo} git worktree remove alone", "cannot tell"), ("git worktree remove alone", "cannot tell"))  # fmt: skip
        for command, expected in cases:
            with self.subTest(command):
                out = self.script("scripts/agent-hooks/guard.py", payload={"cwd": str(self.base), "tool_name": "Bash", "tool_input": {"command": command}}).stdout
                self.assertIn(expected or "", out)
                self.assertEqual("deny" in out, expected is not None)

    def test_given_gate_of_another_worktree_that_crashes_when_stopping_then_it_lets_go_in_the_end(self) -> None:
        worktree = self.base / "linked"
        self.git("worktree", "add", "-q", str(worktree))
        (worktree / "scripts/agent-hooks/stop_gate.py").write_text("raise RuntimeError('x')\n", encoding="utf-8")
        results = [self.stop(worktree, "a").get("decision") for _ in range(5)]
        self.assertEqual(results, ["block", "block", "block", None, None])

    def test_given_slow_gate_of_another_worktree_when_stopping_then_its_answer_counts(self) -> None:
        worktree = self.base / "linked"
        self.git("worktree", "add", "-q", str(worktree))
        slow = "import json, sys, time\ngiven = json.load(sys.stdin)\ntime.sleep(2.5)\nprint(json.dumps({'decision': 'block', 'reason': given['session_id']}))\n"
        (worktree / "scripts/agent-hooks/stop_gate.py").write_text(slow, encoding="utf-8")
        self.assertEqual(self.stop(worktree / "docs", "slow"), {"decision": "block", "reason": "slow"})

    def test_given_gate_that_handed_over_when_told_to_end_then_the_other_gate_can_clean_up(self) -> None:
        worktree, started, cleaned = self.base / "linked", self.base / "started", self.base / "cleaned"
        self.git("worktree", "add", "-q", str(worktree))
        (worktree / "scripts/agent-hooks/stop_gate.py").write_text(
            "import signal, sys, time\nfrom pathlib import Path\nsignal.signal(signal.SIGTERM, lambda *_: sys.exit(1))\n"
            f"try:\n    Path({str(started)!r}).touch()\n    time.sleep(30)\nfinally:\n    Path({str(cleaned)!r}).touch()\n",
            encoding="utf-8",
        )
        env = {k: v for k, v in os.environ.items() if k != "KILLERWHALE_REVIEW"}  # reviewers run these tests, too
        gate = subprocess.Popen(
            [sys.executable, str(self.repo / "scripts/agent-hooks/stop_gate.py")], cwd=self.repo, stdin=subprocess.PIPE, text=True, env=env
        )
        assert gate.stdin
        gate.stdin.write(json.dumps({"cwd": str(worktree), "session_id": "a"}))
        gate.stdin.close()
        wait_until(started.exists)
        gate.terminate()
        gate.wait(10)
        self.assertTrue(cleaned.exists())

    def test_given_edit_git_was_told_to_ignore_when_syncing_then_it_is_kept(self) -> None:
        edited = self.repo / ".agents/rules/rust.md"
        self.git("update-index", "--assume-unchanged", str(edited))
        edited.write_text("edited by hand\n", encoding="utf-8")
        self.script("scripts/agentic/sync_agent_assets.py")
        self.assertEqual(edited.read_text(encoding="utf-8"), "edited by hand\n")

    def test_given_broken_checker_when_hooks_run_then_they_block(self) -> None:
        (self.repo / "scripts/agentic/lint_crates.py").write_text("def broken(:\n", encoding="utf-8")
        results = [self.stop(self.repo, "a") for _ in range(4)]
        self.assertIn("SyntaxError", results[0]["reason"])
        self.assertIn("SyntaxError", results[3]["systemMessage"])
        payload = {"cwd": str(self.repo), "tool_name": "Edit", "tool_input": {"file_path": str(self.repo / "docs/architecture.md")}}
        self.assertIn("SyntaxError", self.script("scripts/agent-hooks/post_edit.py", payload=payload).stdout)

    def test_given_failing_rust_that_was_committed_when_stopping_then_it_is_still_checked(self) -> None:
        tools = self.base / "tools"
        tools.mkdir()
        cargo = tools / "cargo"
        cargo.write_text("#!/bin/sh\n[ \"$1\" = metadata ] || { echo broken; exit 1; }\n", encoding="utf-8")
        cargo.chmod(0o755)
        self.git("branch", "-f", "develop")
        self.git("checkout", "-q", "-b", "topic")
        (self.repo / "crates/kw-new").mkdir(parents=True)
        crate = '[package]\nname = "kw-new"\n[package.metadata.killerwhale]\nlayer = "core"\n[lints]\nworkspace = true\n'
        (self.repo / "crates/kw-new/Cargo.toml").write_text(crate, encoding="utf-8")
        lints = "".join(
            f"[workspace.lints.{group}]\n" + "".join(f'{key} = "deny"\n' for key in keys) for group, keys in lint_crates.REQUIRED_LINTS.items()
        )
        (self.repo / "Cargo.toml").write_text(lints, encoding="utf-8")
        with (self.repo / "docs/doc-map.toml").open("a") as doc_map:
            doc_map.write('\n[[rule]]\nwhy = "x"\ncode = ["crates/kw-new/**", "Cargo.toml"]\ndocs = ["docs/architecture.md"]\n')
        ack = "\n\nDocs-Ack: docs/architecture.md: test"
        self.git("add", "-A")
        self.git("commit", "-q", "--no-verify", "-m", "rust" + ack)
        with patch.dict(os.environ, {"PATH": f"{tools}:{os.environ['PATH']}"}):
            self.assertIn("broken", self.stop(self.repo, "a")["reason"])
            cargo.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            self.assertEqual(self.stop(self.repo, "a"), {})
            cargo.write_text("#!/bin/sh\n[ \"$1\" = metadata ] || { echo again; exit 1; }\n", encoding="utf-8")
            self.assertEqual(self.stop(self.repo, "a"), {}, "unchanged code that passed is not checked again")
            (self.repo / "crates/kw-new/a.rs").write_text("fn a() {}\n", encoding="utf-8")
            self.commit("more" + ack)
            results = [self.stop(self.repo, "a").get("decision") for _ in range(4)]
            self.assertEqual(results, ["block", "block", "block", None])
            cargo.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            self.assertIn("did not run again", self.stop(self.repo, "a")["systemMessage"])

    def test_given_docs_left_behind_by_a_commit_when_stopping_then_it_blocks_until_they_follow(self) -> None:
        self.git("branch", "-f", "develop")
        self.git("checkout", "-q", "-b", "topic")
        with (self.repo / "scripts/agentic/orca_ref.sh").open("a") as script:
            script.write("# x\n")
        self.commit("no docs")
        self.assertIn("docs/agentic-workflow.md", self.stop(self.repo, "a")["reason"])
        with (self.repo / "docs/agentic-workflow.md").open("a") as doc:
            doc.write("\nMore.\n")
        self.assertEqual(self.stop(self.repo, "a"), {})

    def test_given_commit_made_right_on_develop_when_looking_then_it_does_not_count_as_merged(self) -> None:
        self.git("switch", "-q", "-C", "develop")
        self.git("commit", "-q", "--allow-empty", "--no-gpg-sign", "-m", "direct")
        direct = stop_gate.is_merged(self.repo)
        self.git("switch", "-q", "-c", "topic")
        on_a_topic = stop_gate.is_merged(self.repo)
        self.git("commit", "-q", "--allow-empty", "--no-gpg-sign", "-m", "work")
        self.git("switch", "-q", "develop")
        self.git("merge", "-q", "--no-ff", "--no-gpg-sign", "-m", "merge", "topic")
        self.assertEqual((direct, on_a_topic, stop_gate.is_merged(self.repo)), (False, False, True))

    def test_given_docs_left_behind_by_commits_right_on_develop_when_stopping_then_it_blocks(self) -> None:
        self.git("switch", "-q", "-C", "develop")
        with (self.repo / "scripts/agentic/orca_ref.sh").open("a") as script:
            script.write("# x\n")
        self.commit("no docs")
        self.git("commit", "-q", "--allow-empty", "--no-gpg-sign", "-m", "another")
        self.assertIn("docs/agentic-workflow.md", self.stop(self.repo, "a")["reason"])
        self.git("switch", "-q", "--detach")
        self.assertIn("docs/agentic-workflow.md", self.stop(self.repo, "b")["reason"])
        self.git("switch", "-q", "-c", "topic")
        self.assertIn("docs/agentic-workflow.md", self.stop(self.repo, "c")["reason"])
        self.assertFalse(stop_gate.is_merged(self.repo))

    def test_given_develop_only_on_the_remote_when_stopping_then_commits_are_checked_all_the_same(self) -> None:
        self.git("update-ref", "refs/remotes/origin/develop", "HEAD")
        self.git("checkout", "-q", "-b", "topic")
        self.git("branch", "-D", "develop") if self.git("branch", "--list", "develop") else None
        with (self.repo / "scripts/agentic/orca_ref.sh").open("a") as script:
            script.write("# x\n")
        self.commit("no docs")
        self.assertIn("docs/agentic-workflow.md", self.stop(self.repo, "a")["reason"])

    def test_given_pull_request_merged_on_the_remote_when_looking_then_the_older_local_develop_does_not_count(self) -> None:
        self.git("checkout", "-q", "-B", "develop")
        self.git("checkout", "-q", "-b", "topic")
        with (self.repo / "scripts/agentic/orca_ref.sh").open("a") as script:
            script.write("# x\n")
        self.commit("work")
        self.assertFalse(stop_gate.is_merged(self.repo))
        self.git("update-ref", "refs/remotes/origin/develop", "HEAD")
        self.git("commit", "-q", "--allow-empty", "--no-gpg-sign", "-m", "more")
        self.assertFalse(stop_gate.is_merged(self.repo))
        self.git("switch", "-q", "--detach", "HEAD^")
        self.assertEqual(stop_gate.develop_ref(self.repo), "refs/remotes/origin/develop")

    def test_given_merge_into_the_local_develop_only_when_looking_then_the_work_does_not_count_as_merged(self) -> None:
        self.git("checkout", "-q", "-B", "develop")
        self.git("update-ref", "refs/remotes/origin/develop", "HEAD")
        self.git("checkout", "-q", "-b", "topic")
        with (self.repo / "scripts/agentic/orca_ref.sh").open("a") as script:
            script.write("# x\n")
        self.commit("no docs")
        self.git("checkout", "-q", "develop")
        self.git("merge", "-q", "--no-ff", "--no-gpg-sign", "-m", "merge", "topic")
        self.assertFalse(stop_gate.is_merged(self.repo))
        self.assertIn("docs/agentic-workflow.md", self.stop(self.repo, "a")["reason"])

    def test_given_no_develop_anywhere_when_stopping_then_it_says_what_was_not_checked(self) -> None:
        self.assertIn("neither develop nor origin/develop", self.stop(self.repo, "a").get("systemMessage", ""))

    def test_given_root_build_script_when_it_changes_then_rust_counts_as_changed(self) -> None:
        before = stop_gate.rust_fingerprint(self.repo)
        (self.repo / "docs/architecture.md").write_text("x\n", encoding="utf-8")
        self.assertEqual(stop_gate.rust_fingerprint(self.repo), before)
        (self.repo / "build.rs").write_text("fn main() {}\n", encoding="utf-8")
        with_script = stop_gate.rust_fingerprint(self.repo)
        (self.repo / "build.rs").chmod(0o755)
        self.assertEqual(len({before, with_script, stop_gate.rust_fingerprint(self.repo)}), 3)

    def test_given_doc_built_into_a_crate_when_it_changes_then_rust_counts_as_changed(self) -> None:
        source, doc = self.repo / "crates/x/src/lib.rs", self.repo / "docs/architecture.md"
        source.parent.mkdir(parents=True, exist_ok=True)
        for code in ('const GUIDE: &str = include_str!("../../../docs/architecture.md");\n', 'let guide = root.join("docs/architecture.md");\n'):
            with self.subTest(code):
                source.write_text(code, encoding="utf-8")
                doc.write_text("old\n", encoding="utf-8")
                before = stop_gate.rust_fingerprint(self.repo)
                with (self.repo / "docs/agentic-workflow.md").open("a", encoding="utf-8") as other:
                    other.write("x\n")
                self.assertEqual(stop_gate.rust_fingerprint(self.repo), before)
                doc.unlink()
                self.assertNotEqual(stop_gate.rust_fingerprint(self.repo), before)

    def test_given_failure_count_that_cannot_be_removed_when_stopping_then_the_passed_checks_count(self) -> None:
        doc = self.repo / "docs/architecture.md"
        text = doc.read_text(encoding="utf-8")
        doc.write_text("[x](missing.md)\n", encoding="utf-8")
        self.assertIn("missing.md", self.stop(self.repo, "a")["reason"])
        doc.write_text(text + "\nMore.\n", encoding="utf-8")
        folder = self.repo / ".git/agentic/stop-gate"
        folder.chmod(0o500)
        self.addCleanup(folder.chmod, 0o700)
        self.assertIn("All checks passed", self.stop(self.repo, "a")["systemMessage"])

    def test_given_deleted_source_when_editing_then_its_copies_go_too(self) -> None:
        source, copy = self.repo / ".claude/agents/orca-scout.md", self.repo / ".codex/agents/orca_scout.toml"
        self.assertTrue(copy.is_file())
        source.unlink()
        payload = {"cwd": str(self.repo), "tool_name": "Edit", "tool_input": {"file_path": str(source)}}
        self.script("scripts/agent-hooks/post_edit.py", payload=payload)
        self.assertFalse(copy.exists())

    def test_given_patch_across_two_worktrees_when_editing_then_both_are_checked(self) -> None:
        worktree = self.base / "linked"
        self.git("worktree", "add", "-q", str(worktree))
        for tree, link in ((self.repo, "here.md"), (worktree, "there.md")):
            (tree / "docs/architecture.md").write_text(f"[x]({link})\n", encoding="utf-8")
        body = f"*** Begin Patch\n*** Update File: docs/architecture.md\n+x\n*** Update File: {worktree}/docs/architecture.md\n+x\n*** End Patch"
        payload = {"cwd": str(self.repo), "tool_name": "apply_patch", "tool_input": {"command": body}}
        reason = json.loads(self.script("scripts/agent-hooks/post_edit.py", payload=payload).stdout)["reason"]
        self.assertIn("here.md", reason)
        self.assertIn("there.md", reason)

    def test_given_generated_path_is_a_symlink_when_syncing_then_its_target_is_untouched(self) -> None:
        outside = self.base / "personal.json"
        (self.repo / ".pi/settings.json").unlink()
        (self.repo / ".pi/settings.json").symlink_to(outside)
        out = self.script("scripts/agentic/sync_agent_assets.py")
        self.assertIn(".pi/settings.json", out.stdout)
        self.assertFalse(outside.exists())
        outside.write_text("private", encoding="utf-8")
        outside.chmod(0)  # reading it would fail
        out = self.script("scripts/agentic/sync_agent_assets.py")
        self.assertIn(".pi/settings.json", out.stdout)
        self.assertNotIn("Traceback", out.stderr)

    def test_given_conflict_resolved_with_new_code_when_merging_then_old_ack_expires(self) -> None:
        script = self.repo / "scripts/agentic/orca_ref.sh"
        original = script.read_text(encoding="utf-8")
        self.git("checkout", "-q", "-b", "topic")
        script.write_text(original + "# topic\n", encoding="utf-8")
        self.commit("feat: x\n\nDocs-Ack: docs/agentic-workflow.md: comment only")
        self.git("checkout", "-q", "main")
        self.git("merge", "-q", "--no-ff", "--no-commit", "topic")
        script.write_text(original + "# something else\n", encoding="utf-8")
        self.git("add", "-A")
        message = self.base / "msg"
        message.write_text("Merge topic\n", encoding="utf-8")
        check = ("scripts/agentic/doc_sync.py", "check", "--staged", "--commit-msg", str(message))
        self.assertEqual(self.script(*check).returncode, 1)
        self.git("commit", "-q", "-m", "Merge topic")
        self.assertEqual(self.script("scripts/agentic/doc_sync.py", "check", "--range", "main~1..HEAD").returncode, 1)

    def test_given_unparsable_files_when_stopping_then_the_gate_blocks_instead_of_crashing(self) -> None:
        for path, content in (("docs/doc-map.toml", b"[[["), (".claude/agents/helper.md", b"---\nname: x\n---\n"), ("docs/bad.md", b"\xff\xfe")):
            with self.subTest(path):
                (self.repo / path).write_bytes(content)
                self.assertIn("itself failed", self.stop(self.repo, path)["reason"])
                self.git("checkout", "-q", "--", ".")
                self.git("clean", "-qfd")

    def test_given_broken_link_in_a_nested_worktree_when_verifying_then_it_is_not_ours(self) -> None:
        self.git("worktree", "add", "-q", ".claude/worktrees/w1")
        (self.repo / ".claude/worktrees/w1/docs/wip.md").write_text("[x](missing.md)\n", encoding="utf-8")
        self.assertEqual(self.script("scripts/agentic/doc_sync.py", "verify").returncode, 0)

    def test_given_ack_in_a_merged_commit_when_merging_then_it_still_counts(self) -> None:
        self.git("checkout", "-q", "-b", "topic")
        with (self.repo / "scripts/agentic/orca_ref.sh").open("a") as f:
            f.write("# x\n")
        self.commit("feat: x\n\nDocs-Ack: docs/agentic-workflow.md: comment only")
        self.git("checkout", "-q", "main")
        self.git("commit", "-q", "--allow-empty", "-m", "other")
        self.git("merge", "-q", "--no-ff", "--no-commit", "topic")
        message = self.base / "msg"
        message.write_text("Merge topic\n", encoding="utf-8")
        check = ("scripts/agentic/doc_sync.py", "check", "--staged", "--commit-msg", str(message))
        self.assertEqual(self.script(*check).returncode, 0)

    def test_given_both_sides_changed_a_file_when_checking_the_merge_then_each_needs_its_own_ack(self) -> None:
        target = self.repo / "scripts/agentic/orca_ref.sh"
        text = target.read_text(encoding="utf-8")
        ack = "\n\nDocs-Ack: docs/agentic-workflow.md: comment only"
        self.git("checkout", "-q", "-b", "topic")
        target.write_text(text + "# end\n", encoding="utf-8")
        self.commit("topic" + ack)
        self.git("checkout", "-q", "main")
        start = self.git("rev-parse", "HEAD").strip()
        target.write_text(text.replace("\n", "\n# start\n", 1), encoding="utf-8")
        self.commit("main")
        self.git("merge", "-q", "--no-ff", "--no-commit", "topic")
        message = self.base / "msg"
        message.write_text("Merge topic\n", encoding="utf-8")
        staged = self.script("scripts/agentic/doc_sync.py", "check", "--staged", "--commit-msg", str(message))
        self.assertEqual(staged.returncode, 0, staged.stdout)
        self.git("commit", "-q", "-m", "merge")
        for base, expected in (("HEAD^1", 0), (start, 1)):
            out = self.script("scripts/agentic/doc_sync.py", "check", "--range", f"{base}..HEAD")
            self.assertEqual(out.returncode, expected, out.stdout)

    def test_given_commit_without_hooks_when_the_configured_command_runs_then_nothing_is_blocked(self) -> None:
        shutil.rmtree(self.repo / "scripts")
        hooks = json.loads((ROOT / ".claude/settings.json").read_text(encoding="utf-8"))["hooks"]
        codex = json.loads((ROOT / ".codex/hooks.json").read_text(encoding="utf-8"))["hooks"]
        for event, groups in [*hooks.items(), *codex.items()]:
            with self.subTest(event):
                env = {**os.environ, "CLAUDE_PROJECT_DIR": str(self.repo)}
                out = subprocess.run(["sh", "-c", groups[0]["hooks"][0]["command"]], cwd=self.repo, env=env, input="{}", text=True)
                self.assertEqual(out.returncode, 0)

    def test_given_worktree_without_hooks_when_stopping_then_the_gap_is_reported(self) -> None:
        worktree = self.base / "old"
        self.git("worktree", "add", "-q", str(worktree))
        shutil.rmtree(worktree / "scripts")
        self.assertIn("Could not check", self.stop(worktree / "docs", "a")["systemMessage"])

    def test_given_agent_named_like_a_path_when_generating_then_nothing_is_written_outside(self) -> None:
        source, outside = self.repo / ".claude/agents/orca-scout.md", self.base / "outside"
        text = source.read_text(encoding="utf-8")
        for name in (str(outside), "../../../outside", ""):
            source.write_text(text.replace("name: orca-scout", f"name: {name}"), encoding="utf-8")
            with self.subTest(name):
                self.assertNotEqual(self.script("scripts/agentic/sync_agent_assets.py").returncode, 0)
                self.assertFalse(outside.with_suffix(".toml").exists())

    def test_given_two_agents_with_one_name_for_codex_when_generating_then_both_are_named_and_nothing_is_written(self) -> None:
        text = (self.repo / ".claude/agents/orca-scout.md").read_text(encoding="utf-8")
        second = self.repo / ".claude/agents/second.md"
        for name in ("orca_scout", "Orca-Scout"):
            with self.subTest(name):
                second.write_text(text.replace("name: orca-scout", f"name: {name}"), encoding="utf-8")
                out = self.script("scripts/agentic/sync_agent_assets.py")
                self.assertNotEqual(out.returncode, 0)
                self.assertRegex(out.stderr, r"second\.md: has the same name for Codex as \.claude/agents/orca-scout\.md")
                self.assertFalse((self.repo / ".pi/prompts/second.md").exists())

    def test_given_hand_edited_outputs_when_syncing_then_they_are_kept_and_reported(self) -> None:
        edited = self.repo / ".agents/rules/rust.md"
        taken = self.repo / ".pi/prompts/mine.md"
        edited.write_text("edited by hand\n", encoding="utf-8")
        taken.write_text("my prompt\n", encoding="utf-8")
        source = (self.repo / ".claude/agents/orca-scout.md").read_text(encoding="utf-8")
        (self.repo / ".claude/agents/mine.md").write_text(source.replace("name: orca-scout", "name: mine"), encoding="utf-8")
        out = self.script("scripts/agentic/sync_agent_assets.py")
        self.assertEqual(edited.read_text(encoding="utf-8"), "edited by hand\n")
        self.assertEqual(taken.read_text(encoding="utf-8"), "my prompt\n")
        self.assertIn(".agents/rules/rust.md", out.stdout)

    def test_given_interruption_while_judging_an_edit_when_replacing_then_the_edit_is_back(self) -> None:
        path = self.base / "a.md"
        path.write_text("edited", encoding="utf-8")
        with patch.object(sync_agent_assets, "_ours", side_effect=KeyboardInterrupt), self.assertRaises(KeyboardInterrupt):
            sync_agent_assets._replace(path, b"new", {})
        self.assertEqual(path.read_text(encoding="utf-8"), "edited")

    def test_given_generator_killed_before_judging_an_edit_when_it_runs_again_then_the_edit_is_back(self) -> None:
        edited, untouched = self.repo / ".agents/rules/rust.md", self.repo / ".agents/rules/docs.md"
        edited.write_text("edited by hand\n", encoding="utf-8")
        for path in (edited, untouched):
            aside = path.with_name(f".replacing-{path.stem}")
            aside.mkdir()
            (aside / sync_agent_assets.MARK).touch()
            path.rename(aside / path.name)
            (aside / sync_agent_assets.STAGED).write_text("half", encoding="utf-8")
            os.utime(aside / path.name, (0, 0))
        out = self.script("scripts/agentic/sync_agent_assets.py")
        self.assertEqual(edited.read_text(encoding="utf-8"), "edited by hand\n")
        self.assertEqual(untouched.read_bytes(), (self.repo / ".claude/rules/docs.md").read_bytes())
        self.assertEqual(list((self.repo / ".agents/rules").glob(".repl*")), [])
        self.assertIn(".agents/rules/rust.md", out.stdout)

    def test_given_generator_killed_with_a_file_called_new_when_it_runs_again_then_the_file_is_back(self) -> None:
        source = self.repo / ".claude/skills/feature/layout.new"
        source.write_text("text\n", encoding="utf-8")
        self.script("scripts/agentic/sync_agent_assets.py")
        path = self.repo / ".agents/skills/feature/layout.new"
        aside = path.with_name(".replacing-layout")
        for staged in ((), (sync_agent_assets.STAGED,)):
            with self.subTest(staged):
                path.write_text("edited by hand\n", encoding="utf-8")
                aside.mkdir()
                (aside / sync_agent_assets.MARK).touch()
                path.rename(aside / path.name)
                for name in staged:
                    (aside / name).write_text("half", encoding="utf-8")
                self.script("scripts/agentic/sync_agent_assets.py")
                self.assertEqual(path.read_text(encoding="utf-8"), "edited by hand\n")

    def test_given_generator_killed_without_a_record_when_it_runs_again_then_no_edit_is_lost(self) -> None:
        source = self.repo / ".claude/skills/feature/layout.new"
        source.write_text("text\n", encoding="utf-8")
        self.script("scripts/agentic/sync_agent_assets.py")
        path, stranger = self.repo / ".agents/skills/feature/layout.new", self.repo / ".agents/skills/feature/mine.new"
        (self.repo / ".git/agentic/generated.json").write_text("{", encoding="utf-8")
        source.rename(source.with_name("layout"))  # its copy has no source any more, and is still somebody's work
        for file in (path, stranger):
            aside = file.with_name(f".replacing-{file.stem}")
            aside.mkdir()
            (aside / sync_agent_assets.MARK).touch()
            (aside / file.name).write_text("edited by hand\n", encoding="utf-8")
            (aside / sync_agent_assets.STAGED).write_text("half", encoding="utf-8")
            file.unlink(missing_ok=True)
        self.script("scripts/agentic/sync_agent_assets.py")
        self.assertEqual([file.read_text(encoding="utf-8") for file in (path, stranger)], ["edited by hand\n"] * 2)

    def test_given_generator_killed_with_nothing_left_to_put_back_when_it_runs_again_then_no_extra_file_appears(self) -> None:
        path = self.repo / ".agents/rules/rust.md"
        for name in ("x", "y"):
            (path.parent / f".replacing-{name}").mkdir()
            (path.parent / f".replacing-{name}" / sync_agent_assets.MARK).touch()
        path.write_text("edited by hand\n", encoding="utf-8")
        os.link(path, path.parent / ".replacing-x/rust.md")
        (path.parent / ".replacing-y" / sync_agent_assets.STAGED).write_text("half", encoding="utf-8")
        before = sorted(f.name for f in path.parent.iterdir() if f.is_file())
        self.script("scripts/agentic/sync_agent_assets.py")
        self.assertEqual(sorted(f.name for f in path.parent.iterdir()), before)
        self.assertEqual(path.read_text(encoding="utf-8"), "edited by hand\n")

    def test_given_state_folder_that_cannot_be_written_when_generating_then_copies_are_still_updated(self) -> None:
        source, state = self.repo / ".claude/rules/rust.md", self.repo / ".git/agentic"
        state.mkdir(exist_ok=True)
        self.addCleanup(state.chmod, 0o700)
        for lock in (False, True):  # it is there after any earlier run
            with self.subTest(lock):
                source.write_text(f"# changed {lock}\n", encoding="utf-8")
                state.chmod(0o700)
                if lock:
                    self.script("scripts/agentic/sync_agent_assets.py")
                    self.git("add", ".agents")
                    self.git("commit", "-qm", "copies")
                    source.write_text("# changed again\n", encoding="utf-8")
                state.chmod(0o500)
                out = self.script("scripts/agentic/sync_agent_assets.py")
                self.assertEqual((self.repo / ".agents/rules/rust.md").read_bytes(), source.read_bytes())
                self.assertEqual((out.returncode, "cannot be written" in out.stderr), (0, True), out.stderr)

    def test_given_folder_of_somebody_else_called_like_one_of_a_killed_run_when_generating_then_it_stays(self) -> None:
        drafts = self.repo / ".agents/skills/.replacing-local"
        drafts.mkdir()
        for name in ("notes.md", "notes.md.new"):
            (drafts / name).write_text(name, encoding="utf-8")
        self.script("scripts/agentic/sync_agent_assets.py")
        self.assertEqual(sorted(file.name for file in drafts.iterdir()), ["notes.md", "notes.md.new"])

    def test_given_generator_killed_and_a_new_file_there_when_it_runs_again_then_both_versions_stay(self) -> None:
        path = self.repo / ".agents/rules/rust.md"
        (path.parent / ".replacing-x").mkdir()
        (path.parent / ".replacing-x" / sync_agent_assets.MARK).touch()
        (path.parent / ".replacing-x/rust.md").write_text("edited by hand\n", encoding="utf-8")
        self.script("scripts/agentic/sync_agent_assets.py")
        self.assertEqual(path.with_name("rust.md.edited").read_text(encoding="utf-8"), "edited by hand\n")
        self.assertEqual(path.read_bytes(), (self.repo / ".claude/rules/rust.md").read_bytes())

    def test_given_link_among_the_prompts_when_checking_then_it_is_not_followed(self) -> None:
        for name in ("missing", "private"):
            (self.repo / f".pi/prompts/{name}.md").symlink_to(self.base / name)
        (self.base / "private").write_text(sync_agent_assets.GENERATED_MARK, encoding="utf-8")
        out = self.script("scripts/agentic/sync_agent_assets.py", "--check")
        self.assertEqual((out.returncode, out.stderr), (0, ""))

    def test_given_file_system_without_links_when_replacing_then_edits_are_kept_and_new_content_arrives(self) -> None:
        path = self.base / "a.md"
        with patch.object(os, "link", side_effect=OSError(95, "not supported")):
            for ours, expected in ((False, "edited"), (True, "new")):
                path.write_text("edited", encoding="utf-8")
                with patch.object(sync_agent_assets, "_ours", return_value=ours), patch.object(sync_agent_assets, "_keep", return_value=True):
                    self.assertEqual(sync_agent_assets._replace(path, b"new", {}), ours)
                self.assertEqual(path.read_text(encoding="utf-8"), expected)

    def test_given_file_saved_over_a_copy_that_fails_when_placing_then_only_an_unfinished_copy_is_removed(self) -> None:
        folder, place = self.base / "folder", self.base / "a.md"
        folder.mkdir()
        (folder / "a.md").write_text("new", encoding="utf-8")
        for is_saved in (True, False):

            def fail(_: Path, is_saved: bool = is_saved) -> bytes:
                if is_saved:
                    (self.base / "saved").write_text("saved by an editor", encoding="utf-8")
                    (self.base / "saved").rename(place)
                raise OSError(28, "no space left")

            with self.subTest(is_saved), patch.object(os, "link", side_effect=OSError(95, "")), patch.object(Path, "read_bytes", fail):
                self.assertRaises(OSError, sync_agent_assets._place, folder / "a.md", place)
            self.assertEqual(place.exists() and place.read_text(encoding="utf-8"), is_saved and "saved by an editor")
            place.unlink(missing_ok=True)

    def test_given_changed_file_whose_name_is_not_text_when_stopping_then_everything_is_checked(self) -> None:
        blob = self.git("rev-parse", "HEAD:AGENTS.md").strip()
        for name in (b"notes-\xff.txt", b"docs/notes-\xff.md", b"scripts/notes-\xff.txt"):  # only the index has them: macOS cannot store such a name
            subprocess.run([b"git", b"update-index", b"--add", b"--cacheinfo", b"100644," + blob.encode() + b"," + name], cwd=self.repo, check=True)
        (self.repo / "docs/architecture.md").write_text("[x](missing.md)\n", encoding="utf-8")
        self.assertIn("missing.md", self.stop(self.repo, "a")["reason"])
        for script in ("doc_sync.py check --working", "lint_language.py", "doc_sync.py ack docs/agentic-workflow.md --reason nothing-to-change"):
            with self.subTest(script):
                name, *args = script.split()
                self.assertNotIn("Traceback", self.script(f"scripts/agentic/{name}", *args).stderr)
        self.assertIn("nothing-to-change", (self.repo / ".git/agentic/doc-acks.json").read_text(encoding="utf-8"))

    def test_given_source_renamed_in_letter_case_only_when_generating_then_the_copy_follows(self) -> None:
        for source in (self.repo / ".claude/rules/rust.md", self.repo / ".claude/agents/orca-scout.md"):
            source.rename(source.with_name(source.name.capitalize()))
        with (self.repo / ".claude/rules/Rust.md").open("a") as source:
            source.write("\nMore.\n")
        (self.repo / ".claude/skills/feature").rename(self.repo / ".claude/skills/Feature")
        (self.repo / ".agents/rules/aaa.md").symlink_to("rust.md")
        out = self.script("scripts/agentic/sync_agent_assets.py")
        left = [n for n in ("rust.md", "orca-scout.md", "feature") for top in (".agents/rules", ".pi/prompts", ".agents/skills") if n in os.listdir(self.repo / top)]
        if (self.repo / ".CLAUDE").exists():  # elsewhere the old copies are files without a source, which are only reported
            self.assertEqual(left, [], out.stdout)
            self.assertNotIn("Rust.md", out.stdout)
        self.assertIn("Rust.md", os.listdir(self.repo / ".agents/rules"))
        self.assertTrue((self.repo / ".agents/rules/aaa.md").is_symlink())

    def test_given_run_killed_before_it_noted_its_output_when_the_source_changes_again_then_the_output_is_no_edit(self) -> None:
        source, copy = self.repo / ".claude/rules/rust.md", self.repo / ".agents/rules/rust.md"
        source.write_text("# one\n", encoding="utf-8")
        script = self.repo / "scripts/agentic/sync_agent_assets.py"
        killed = "import os, runpy, sys; place = os.link\ndef link(a, b):\n place(a, b)\n os._exit(9) if str(b).endswith('rules/rust.md') else None\nos.link = link; runpy.run_path(sys.argv[1], run_name='__main__')"
        code = subprocess.run([sys.executable, "-B", "-c", killed, str(script)], cwd=self.repo, capture_output=True, check=False).returncode
        self.assertEqual((code, copy.read_text(encoding="utf-8")), (9, "# one\n"))
        source.write_text("# two\n", encoding="utf-8")
        out = self.script("scripts/agentic/sync_agent_assets.py")
        self.assertEqual((out.returncode, copy.read_text(encoding="utf-8")), (0, "# two\n"), out.stdout)

    def test_given_edit_that_shortened_a_file_when_a_run_was_killed_before_its_turn_then_the_edit_stays(self) -> None:
        path = self.repo / ".agents/rules/rust.md"
        whole = path.read_bytes()
        folder = path.parent / f"{sync_agent_assets.UNJUDGED}x"
        folder.mkdir()
        (folder / sync_agent_assets.MARK).write_text(path.name, encoding="utf-8")
        (folder / sync_agent_assets.STAGED).write_bytes(whole + b"more\n")
        path.write_bytes(whole[:40])
        out = self.script("scripts/agentic/sync_agent_assets.py")
        self.assertEqual((path.read_bytes(), folder.exists()), (whole[:40], False))
        self.assertIn(".agents/rules/rust.md", out.stdout + out.stderr)

    def test_given_no_links_when_a_copy_is_cut_off_then_the_note_names_it_and_a_whole_one_leaves_none(self) -> None:
        folder = self.base / "folder"
        folder.mkdir()
        (folder / "a.md").write_text("whole", encoding="utf-8")
        seen = []
        real = Path.read_bytes

        def look(file: Path) -> bytes:
            seen.append((folder / sync_agent_assets.BEGUN).read_text(encoding="utf-8") == str((self.base / "a.md").stat().st_ino))
            return real(file)

        with patch.object(os, "link", side_effect=OSError(95, "")), patch.object(Path, "read_bytes", look):
            sync_agent_assets._place(folder / "a.md", self.base / "a.md")
        self.assertEqual((seen, sorted(os.listdir(folder))), ([True], ["a.md"]))

    def test_given_run_killed_while_copying_when_syncing_then_the_part_is_replaced_and_other_files_stay(self) -> None:
        path, empty = self.repo / ".agents/rules/rust.md", self.repo / ".agents/rules/empty.md"
        whole = path.read_bytes()
        folder = path.parent / f"{sync_agent_assets.UNJUDGED}x"
        folder.mkdir()
        (folder / sync_agent_assets.MARK).write_text(path.name, encoding="utf-8")
        (folder / sync_agent_assets.STAGED).write_bytes(whole)
        path.write_bytes(whole[:40])
        (folder / sync_agent_assets.BEGUN).write_text(str(path.stat().st_ino), encoding="utf-8")
        empty.touch()
        with patch.object(sync_agent_assets, "ROOT", self.repo):
            sync_agent_assets._recover({})
        self.assertEqual((path.exists(), empty.exists(), folder.exists()), (False, True, False))

    def test_given_git_folder_elsewhere_when_a_file_without_source_was_deleted_then_the_next_run_leaves_it_deleted(self) -> None:
        (self.repo / ".git/agentic").mkdir(exist_ok=True)
        (self.repo / ".git/agentic/replaced").touch()  # so that nothing can be moved there
        (self.repo / ".claude/agents/orca-scout.md").unlink()
        codes = [self.script("scripts/agentic/sync_agent_assets.py").returncode for _ in range(2)]
        self.assertEqual((codes, (self.repo / ".pi/prompts/orca-scout.md").exists()), ([0, 0], False))

    def test_given_full_disk_when_putting_an_edit_back_then_its_only_copy_is_not_deleted(self) -> None:
        path = self.base / "a.md"
        path.write_text("edited", encoding="utf-8")
        with patch.object(os, "link", side_effect=OSError(95, "")), patch.object(sync_agent_assets, "_ours", return_value=False), \
                patch.object(sync_agent_assets, "_place", side_effect=OSError(28, "full")), self.assertRaises(OSError):  # fmt: skip
            sync_agent_assets._replace(path, b"new", {})
        self.assertEqual([f.read_text(encoding="utf-8") for f in self.base.glob(".replacing-*/a.md")], ["edited"])

    def test_given_editor_still_writing_when_an_edit_is_put_back_as_a_copy_then_its_text_can_be_found(self) -> None:
        path = self.base / "a.md"
        path.write_text("edited", encoding="utf-8")
        with path.open("a") as editor, patch.object(os, "link", side_effect=OSError(95, "")), patch.object(sync_agent_assets, "_ours", return_value=False):
            self.assertFalse(sync_agent_assets._replace(path, b"new", {}))
            editor.write(" late")
        self.assertEqual(path.read_text(encoding="utf-8"), "edited")
        self.assertEqual([f.read_text(encoding="utf-8") for f in self.base.glob(".replaced-*/a.md")], ["edited late"])

    def test_given_dependencies_that_cannot_be_resolved_when_released_then_the_code_is_still_checked_later(self) -> None:
        (self.repo / "crates/kw-core").mkdir(parents=True, exist_ok=True)
        (self.repo / "crates/kw-core/Cargo.toml").write_text("", encoding="utf-8")
        failed: list[str] = []
        with patch.object(doc_sync, "state_dir", return_value=self.base), patch.object(stop_gate, "resolve", return_value=["offline"]):
            self.assertEqual(stop_gate.rust_checks(self.repo, ["Cargo.toml"], None, failed), ["offline"])
        self.assertEqual(failed, [])

    def test_given_time_limits_when_adding_them_up_then_the_gate_ends_before_the_tools_end_it(self) -> None:
        settings = json.loads((ROOT / ".claude/settings.json").read_text(encoding="utf-8"))
        self.assertLess(sum(limit + 5 for limit in stop_gate.LIMITS.values()), settings["hooks"]["Stop"][0]["hooks"][0]["timeout"] - 60)

    def test_given_files_with_new_names_each_time_when_comparing_problems_then_they_are_the_same_problem(self) -> None:
        self.assertEqual(*(stop_gate.identity(f"{stop_gate.CHANGED}left.{name}") for name in ("abc", "xyz")))

    def test_given_link_to_a_file_elsewhere_when_linting_the_language_then_it_is_not_read(self) -> None:
        (self.base / "note.md").write_text("한글", encoding="utf-8")  # lang-ok
        (self.repo / "docs/note.md").symlink_to(self.base / "note.md")
        self.assertNotIn("note.md", "".join(lint_language.check(self.repo)))

    def test_given_program_still_writing_to_a_generated_file_when_syncing_then_its_text_can_be_found(self) -> None:
        with (self.repo / ".agents/rules/rust.md").open("a") as editor:
            for _ in range(2):  # the second time must not delete what the first one kept
                with (self.repo / ".claude/rules/rust.md").open("a") as source:
                    source.write("\nMore.\n")
                self.script("scripts/agentic/sync_agent_assets.py")
            editor.write("late text\n")
        stale = self.repo / ".git/agentic/replaced/old"
        stale.mkdir()
        os.utime(stale, (0, 0))
        sync_agent_assets._forget_old(stale.parent.iterdir())
        self.assertFalse(stale.exists())
        kept = [f.read_text(encoding="utf-8") for f in (self.repo / ".git/agentic/replaced").glob("*/.agents__rules__rust.md")]
        self.assertEqual((len(kept), sum("late text" in text for text in kept)), (2, 1))
        self.assertIn("More.", (self.repo / ".agents/rules/rust.md").read_text(encoding="utf-8"))

    def test_given_generated_file_called_new_when_replacing_then_the_open_file_is_not_deleted(self) -> None:
        path = self.base / "new"
        path.write_text("old", encoding="utf-8")
        with path.open("a") as editor, patch.object(sync_agent_assets, "_ours", return_value=True), patch.object(sync_agent_assets, "_keep", return_value=False):
            self.assertTrue(sync_agent_assets._replace(path, b"fresh", {}))
            editor.write(" late")
        self.assertEqual(path.read_text(encoding="utf-8"), "fresh")
        self.assertEqual([f.read_text(encoding="utf-8") for f in self.base.glob(".replaced-*/new")], ["old late"])

    def test_given_old_folder_called_like_a_kept_one_when_replacing_then_it_stays(self) -> None:
        stale = self.base / ".replaced-notes"
        stale.mkdir()
        os.utime(stale, (0, 0))
        with patch.object(sync_agent_assets, "_ours", return_value=True):
            sync_agent_assets._replace(self.base / "a.md", b"new", {})
        self.assertTrue(stale.exists())

    def test_given_two_sessions_when_both_ack_a_doc_then_neither_ack_is_lost(self) -> None:
        docs = ["docs/a.md", "docs/b.md", "docs/c.md", "docs/d.md"]
        everything = SimpleNamespace(docs_for=lambda _: docs)
        read = doc_sync.load_acks

        def slowly() -> dict[str, dict[str, str]]:
            acks = read()
            time.sleep(0.05)
            return acks

        with patch.object(doc_sync, "state_dir", return_value=self.base), patch.object(doc_sync, "load_map", return_value=everything), \
                patch.object(doc_sync, "working_changes", return_value={"x.rs": None}), patch.object(doc_sync, "_fingerprint", return_value="f"), \
                patch.object(doc_sync, "load_acks", side_effect=slowly), ThreadPoolExecutor() as pool:  # fmt: skip
            self.assertEqual(list(pool.map(doc_sync.cmd_ack, docs, ["same"] * 4)), [0] * 4)
        self.assertEqual(sorted(json.loads((self.base / "doc-acks.json").read_text(encoding="utf-8"))), docs)

    def test_given_noisy_failure_when_reporting_then_only_the_end_of_the_output_is_read(self) -> None:
        noisy = [sys.executable, "-c", "import sys; print('x' * 5_000_000); print('the end'); sys.exit(1)"]
        with patch.object(stop_gate, "TAIL", 20):
            self.assertEqual(stop_gate.run(noisy, self.repo, 60), "x" * 12 + "\nthe end")

    def test_given_program_that_ended_already_when_waiting_then_its_exit_code_can_still_be_read(self) -> None:
        process = subprocess.Popen([sys.executable, "-c", "raise SystemExit(3)"])
        self.assertTrue(stop_gate.has_exited(process, 60))
        self.assertTrue(stop_gate.has_exited(process, 0))
        self.assertEqual(process.wait(), 3)

    def test_given_git_folder_on_another_file_system_when_replacing_then_the_open_file_stays_beside(self) -> None:
        path = self.base / "a.md"
        path.write_text("old", encoding="utf-8")
        rename = os.rename

        def elsewhere(old: Path, new: Path) -> None:
            if new.is_relative_to(self.base / "x"):
                raise OSError(18, "")
            rename(old, new)

        with path.open("a") as editor, patch.object(sync_agent_assets, "_ours", return_value=True), \
                patch.object(sync_agent_assets, "_record_file", return_value=self.base / "x/generated.json"), \
                patch.object(sync_agent_assets, "_rel", return_value="a.md"), patch.object(os, "rename", side_effect=elsewhere):  # fmt: skip
            self.assertTrue(sync_agent_assets._replace(path, b"new", {}))
            editor.write(" late")
        self.assertEqual(path.read_text(encoding="utf-8"), "new")
        kept = [f.read_text(encoding="utf-8") for f in self.base.glob(".replaced-*/a.md")]
        self.assertEqual(kept, ["old late"])

    def test_given_code_that_was_switched_during_the_checks_when_they_pass_then_it_is_checked_again(self) -> None:
        source = self.repo / "crates/kw-core/src/lib.rs"
        source.parent.mkdir(parents=True, exist_ok=True)
        (self.repo / "crates/kw-core/Cargo.toml").write_text("", encoding="utf-8")
        source.write_text("broken", encoding="utf-8")

        def switched(_: Path) -> list[str]:
            source.write_text("fine", encoding="utf-8")
            source.write_text("broken", encoding="utf-8")
            return []

        with patch.object(doc_sync, "state_dir", return_value=self.base), patch.object(stop_gate, "rust_problems", side_effect=switched) as run:
            for _ in range(2):
                self.assertIn("was changed", "".join(stop_gate.rust_checks(self.repo, ["crates/kw-core/src/lib.rs"])))
        self.assertEqual(run.call_count, 2)

    def test_given_lock_file_that_changes_when_checking_then_only_a_change_before_the_checks_is_accepted(self) -> None:
        (self.repo / "crates/kw-core").mkdir(parents=True, exist_ok=True)
        (self.repo / "crates/kw-core/Cargo.toml").write_text("", encoding="utf-8")

        def locked(_: Path) -> list[str]:
            (self.repo / "Cargo.lock").write_text("new", encoding="utf-8")
            return []

        with patch.object(doc_sync, "state_dir", return_value=self.base):
            with patch.object(stop_gate, "resolve", return_value=[]), patch.object(stop_gate, "rust_problems", side_effect=locked):
                self.assertIn("Cargo.lock", "".join(stop_gate.rust_checks(self.repo, ["Cargo.toml"])))
            with patch.object(stop_gate, "resolve", side_effect=locked), patch.object(stop_gate, "rust_problems", return_value=[]) as run:
                self.assertEqual([stop_gate.rust_checks(self.repo, ["Cargo.toml"]) for _ in range(2)], [[], []])
        self.assertEqual(run.call_count, 1)

    def test_given_code_that_changed_while_it_failed_when_released_then_the_new_code_is_not_exempt(self) -> None:
        source = self.repo / "crates/kw-core/src/lib.rs"
        source.parent.mkdir(parents=True, exist_ok=True)
        (self.repo / "crates/kw-core/Cargo.toml").write_text("", encoding="utf-8")
        source.write_text("tested", encoding="utf-8")
        failed: list[str] = []

        def edited(_: Path) -> list[str]:
            source.write_text("untested", encoding="utf-8")
            return ["[tests] broken"]

        with patch.object(doc_sync, "state_dir", return_value=self.base):
            with patch.object(stop_gate, "rust_problems", side_effect=edited):
                found = stop_gate.rust_checks(self.repo, ["Cargo.toml"], None, failed)
            self.assertEqual((found, failed), (["[tests] broken", stop_gate.CHANGED + "crates/kw-core/src/lib.rs"], []))
            with patch.object(stop_gate, "rust_problems", return_value=["[tests] broken"]):
                stop_gate.rust_checks(self.repo, ["Cargo.toml"], None, failed)
            self.assertEqual(failed, [stop_gate.rust_fingerprint(self.repo)])

    def test_given_sources_behind_a_link_when_syncing_then_nothing_is_copied(self) -> None:
        shutil.move(self.repo / ".claude", self.base / "elsewhere")
        (self.repo / ".claude").symlink_to(self.base / "elsewhere")
        self.assertIn("points out of .claude/", self.script("scripts/agentic/sync_agent_assets.py").stderr)

    def test_given_state_that_cannot_be_kept_when_stopping_then_it_says_that_nothing_was_checked(self) -> None:
        (self.repo / ".git/agentic").write_text("in the way", encoding="utf-8")
        self.assertIn("not everything is verified", self.stop(self.repo, "a")["systemMessage"])

    def test_given_state_that_can_be_read_but_not_written_when_stopping_then_the_problems_are_still_reported(self) -> None:
        (self.repo / "docs/architecture.md").write_text("[x](missing.md)\n", encoding="utf-8")
        self.stop(self.repo, "a")
        folder = self.repo / ".git/agentic/stop-gate"
        for file in [*folder.iterdir(), folder]:
            file.chmod(0o500 if file == folder else 0o400)
        self.addCleanup(folder.chmod, 0o700)
        out = self.stop(self.repo, "a")
        self.assertEqual(out["decision"], "block")
        self.assertIn("missing.md", out["reason"])

    def test_given_source_linked_to_a_private_file_when_syncing_then_nothing_is_copied(self) -> None:
        private = self.base / "private.md"
        private.write_text("token\n", encoding="utf-8")
        (self.repo / ".claude/rules/mine.md").symlink_to(private)
        self.assertIn("points out of .claude/", self.script("scripts/agentic/sync_agent_assets.py").stderr)
        self.assertFalse((self.repo / ".agents/rules/mine.md").exists())

    def test_given_edit_saved_twice_when_putting_it_back_then_both_versions_remain(self) -> None:
        old, path = self.base / "old", self.base / "a.md"
        old.write_text("first", encoding="utf-8")
        path.write_text("second", encoding="utf-8")
        sync_agent_assets._put_back(old, path)
        self.assertEqual((path.read_text(), (self.base / "a.md.edited").read_text()), ("second", "first"))
        old.unlink()
        old.write_text("third", encoding="utf-8")
        sync_agent_assets._put_back(old, path)
        self.assertEqual([(self.base / f"a.md.edited{n}").read_text() for n in ("", "1")], ["first", "third"])

    def test_given_uncommitted_generated_output_when_source_changes_again_then_it_is_updated(self) -> None:
        source = self.repo / ".claude/rules/rust.md"
        for text in ("one\n", "two\n"):
            source.write_text(text, encoding="utf-8")
            self.script("scripts/agentic/sync_agent_assets.py")
        self.assertEqual((self.repo / ".agents/rules/rust.md").read_text(encoding="utf-8"), "two\n")

    def test_given_two_sessions_when_one_is_released_then_the_other_is_still_blocked(self) -> None:
        (self.repo / "docs/architecture.md").write_text("[x](missing.md)\n", encoding="utf-8")
        first = [self.stop(self.repo, "a") for _ in range(4)]
        self.assertEqual([r.get("decision") for r in first], ["block", "block", "block", None])
        self.assertEqual(self.stop(self.repo, "b")["decision"], "block")

    def test_given_broken_index_when_stopping_then_the_gate_blocks(self) -> None:
        (self.repo / ".git/index").write_bytes(b"broken")
        self.assertIn("Could not determine the changes", self.stop(self.repo, "a")["reason"])

    def test_given_personal_files_when_syncing_then_only_marked_leftovers_are_deleted(self) -> None:
        personal = self.repo / ".pi/prompts/personal.md"
        orphan = self.repo / ".agents/skills/mine/SKILL.md"
        orphan.parent.mkdir()
        personal.write_text("my prompt\n", encoding="utf-8")
        orphan.write_text("my skill\n", encoding="utf-8")
        (self.repo / ".claude/agents/orca-scout.md").unlink()
        out = self.script("scripts/agentic/sync_agent_assets.py")
        self.assertTrue(personal.exists())
        self.assertTrue(orphan.exists())
        self.assertFalse((self.repo / ".pi/prompts/orca-scout.md").exists())
        self.assertFalse((self.repo / ".codex/agents/orca_scout.toml").exists())
        self.assertIn(".agents/skills/mine/SKILL.md", out.stdout)

    def test_given_unusual_file_name_when_it_changes_after_an_ack_then_the_ack_expires(self) -> None:
        self.git("branch", "-f", "develop")
        for text in ("one\n\nDocs-Ack: docs/agentic-workflow.md: test", "two"):
            (self.repo / "scripts/agent-hooks/a\tb.py").write_text(text, encoding="utf-8")
            self.commit(text)
        self.assertIn("agentic-workflow.md", self.script("scripts/agentic/doc_sync.py", "check", "--range", "develop..HEAD").stdout)

    def test_given_link_to_a_file_outside_when_acking_then_only_where_it_leads_counts(self) -> None:
        private, link = self.base / "private", self.repo / "scripts/agentic/link.sh"
        private.write_text("one", encoding="utf-8")
        link.symlink_to(private)
        self.script("scripts/agentic/doc_sync.py", "ack", "docs/agentic-workflow.md", "--reason", "test")
        private.write_text("two", encoding="utf-8")
        same = self.script("scripts/agentic/doc_sync.py", "check", "--working").returncode
        link.unlink()
        link.symlink_to(self.base / "other")
        self.assertEqual((same, self.script("scripts/agentic/doc_sync.py", "check", "--working").returncode), (0, 1))

    def test_given_ack_before_a_later_code_change_when_checking_range_then_it_expires(self) -> None:
        target = self.repo / "scripts/agentic/orca_ref.sh"
        base = self.git("rev-parse", "HEAD").strip()
        check = ("scripts/agentic/doc_sync.py", "check", "--range", f"{base}..HEAD")
        target.write_text("# 1\n", encoding="utf-8")
        self.commit("refactor: a\n\nDocs-Ack: docs/agentic-workflow.md: same behavior")
        self.assertEqual(self.script(*check).returncode, 0)
        target.write_text("# 2\n", encoding="utf-8")
        self.commit("feat: b\n\nDocs-Ack: docs/agentic-workflow.md: body example\n\nthe last paragraph is not a trailer")
        self.assertEqual(self.script(*check).returncode, 1)
        self.git("commit", "-q", "--allow-empty", "-m", "docs: ack\n\nDocs-Ack: docs/agentic-workflow.md: checked")
        self.assertEqual(self.script(*check).returncode, 0)

    def test_given_code_mapped_to_a_folder_when_a_page_or_a_trailer_follows_then_only_code_before_it_is_covered(self) -> None:
        doc_map, page = self.repo / "docs/doc-map.toml", self.repo / "docs/pages/a.md"
        rule = '\n[[rule]]\ncode = ["crates/kw-new/**"]\ndocs = ["docs/pages/"]\n'
        doc_map.write_text(doc_map.read_text(encoding="utf-8") + rule, encoding="utf-8")
        page.parent.mkdir()
        page.write_text("One\n", encoding="utf-8")
        self.commit("docs: a page")
        base = self.git("rev-parse", "HEAD").strip()
        code = self.repo / "crates/kw-new/src/lib.rs"
        code.parent.mkdir(parents=True)
        steps = (
            ("feat: a", code, "// 1\n", 1),
            ("docs: a", page, "Two\n", 0),
            ("feat: b", code, "// 2\n", 1),
            ("docs: b\n\nDocs-Ack: docs/pages/: the same", page.with_name("b.png"), "x", 0),
            ("feat: c", code, "// 3\n", 1),
        )
        for message, path, text, returncode in steps:
            path.write_text(text, encoding="utf-8")
            self.commit(message)
            with self.subTest(message):
                self.assertEqual(self.script("scripts/agentic/doc_sync.py", "check", "--range", f"{base}..HEAD").returncode, returncode)
        code.write_text("// 4\n", encoding="utf-8")
        self.script("scripts/agentic/doc_sync.py", "ack", "docs/pages/", "--reason", "the same")
        self.assertEqual(self.script("scripts/agentic/doc_sync.py", "check", "--working").returncode, 0)

    def test_given_undone_change_after_the_doc_edit_when_checking_range_then_it_needs_no_doc(self) -> None:
        target, other = self.repo / "scripts/agentic/orca_ref.sh", self.repo / "scripts/agentic/cross_review.sh"
        base, original = self.git("rev-parse", "HEAD").strip(), other.read_text(encoding="utf-8")
        target.write_text("# 1\n", encoding="utf-8")
        self.commit("feat: a\n\nDocs-Ack: docs/agentic-workflow.md: same behavior")
        for text in ("# 2\n", original):
            other.write_text(text, encoding="utf-8")
            self.commit("b")
        self.assertEqual(self.script("scripts/agentic/doc_sync.py", "check", "--range", f"{base}..HEAD").returncode, 0)

    def test_given_doc_edit_before_a_later_code_change_when_checking_range_then_it_does_not_count(self) -> None:
        target, doc = self.repo / "scripts/agentic/orca_ref.sh", self.repo / "docs/agentic-workflow.md"
        base = self.git("rev-parse", "HEAD").strip()
        check = ("scripts/agentic/doc_sync.py", "check", "--range", f"{base}..HEAD")
        for message, code, returncode in (("feat: a", "# 1\n", 0), ("feat: b", "# 2\n", 1), ("docs: b", None, 0)):
            if code:
                target.write_text(code, encoding="utf-8")
            if message != "feat: b":
                doc.write_text(doc.read_text(encoding="utf-8") + f"\n{message}\n", encoding="utf-8")
            self.commit(message)
            with self.subTest(message):
                self.assertEqual(self.script(*check).returncode, returncode)


def hook_scripts(path: str) -> dict[str, str]:
    hooks = json.loads((ROOT / path).read_text(encoding="utf-8"))["hooks"]
    return {event: re.findall(r"agent-hooks/(\w+\.py)", groups[0]["hooks"][0]["command"])[0] for event, groups in hooks.items()}


class HarnessConfig(unittest.TestCase):
    def test_given_canonical_assets_when_comparing_then_generated_files_match(self) -> None:
        self.assertEqual(sync_agent_assets.drift(), [])

    def test_given_generated_codex_agents_when_parsing_then_instructions_survive(self) -> None:
        agent = tomllib.loads((ROOT / ".codex/agents/adversarial_reviewer.toml").read_text(encoding="utf-8"))
        self.assertEqual(agent["sandbox_mode"], "read-only")
        self.assertIn("### Verdict: BLOCK | FIX-THEN-SHIP | SHIP", agent["developer_instructions"])

    def test_given_both_hook_configs_when_reading_then_they_run_the_same_scripts(self) -> None:
        claude = hook_scripts(".claude/settings.json")
        self.assertEqual(claude, hook_scripts(".codex/hooks.json"))
        self.assertTrue(all((ROOT / "scripts/agent-hooks" / name).is_file() for name in claude.values()))

    def test_given_claude_settings_when_reading_then_every_guarded_tool_reaches_the_guard(self) -> None:
        hooks = json.loads((ROOT / ".claude/settings.json").read_text(encoding="utf-8"))["hooks"]
        matcher = set(hooks["PreToolUse"][0]["matcher"].split("|"))
        self.assertLessEqual({"Bash", "Read", "Glob", "Grep", "LS", "Edit", "Write", "NotebookEdit", "Delete"}, matcher)  # Grok has the last one
        self.assertLessEqual({"Edit", "Write", "NotebookEdit", "Delete"}, set(hooks["PostToolUse"][0]["matcher"].split("|")))
        self.assertTrue(guard_reason("Delete", {"file_path": ".agents/rules/rust.md"}))
        self.assertTrue(guard_reason("Delete", {"path": f"file://{ROOT}/.agents/rules/rust.md"}))

    def test_given_codex_hooks_when_reading_then_every_name_of_its_shell_reaches_the_guard(self) -> None:
        hooks = json.loads((ROOT / ".codex/hooks.json").read_text(encoding="utf-8"))["hooks"]
        matcher = set(hooks["PreToolUse"][0]["matcher"].split("|"))
        names = {name.lower() for name in matcher}
        self.assertLessEqual({"apply_patch", *_hookio.SHELL_TOOLS} - {"run_terminal_command", "run_terminal_cmd"}, names)


if __name__ == "__main__":
    unittest.main()
