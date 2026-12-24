#!/usr/bin/env python3
"""Crate layer check (docs/architecture.md#layers).

Each crates/*/Cargo.toml declares its layer:
    [package.metadata.killerwhale]
    layer = "core" | "app" | "adapter" | "bin"

- An inner layer may not depend on an outer crate. adapters may not depend on each other either.
- core may not depend on I/O or runtime crates.
- Every crate needs `[lints] workspace = true`, and the root must enable the required lints.
dev-dependencies are not checked.
"""

from __future__ import annotations

import sys
import tomllib
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
ALLOWED = {
    "core": {"core"},
    "app": {"core", "app"},
    "adapter": {"core", "app"},
    "bin": {"core", "app", "adapter", "bin"},
}
IO_CRATES = {
    "tokio", "async-std", "smol", "mio", "libc", "nix", "rustix", "portable-pty", "git2", "gix", "notify",
    "rusqlite", "sqlx", "reqwest", "hyper", "axum", "ureq", "windows", "windows-sys",
    "tempfile", "walkdir", "ignore", "fs-err", "dirs", "socket2", "signal-hook", "sysinfo", "which", "interprocess",
}  # fmt: skip
REQUIRED_LINTS = {
    "rust": ("unsafe_code",),
    "clippy": ("undocumented_unsafe_blocks", "unwrap_used", "expect_used", "todo", "dbg_macro", "await_holding_lock"),
}


def _dependencies(manifest: dict[str, Any], workspace_deps: dict[str, Any]) -> set[str]:
    tables = [manifest, *manifest.get("target", {}).values()]
    names: set[str] = set()
    for table in tables:
        for key in ("dependencies", "build-dependencies"):
            for name, spec in table.get(key, {}).items():
                source = workspace_deps.get(name) if isinstance(spec, dict) and spec.get("workspace") else spec
                names.add(source.get("package", name) if isinstance(source, dict) else name)
    return names


def _level(value: Any) -> str:
    return str(value.get("level", "")) if isinstance(value, dict) else str(value)


def check(root: Path = ROOT) -> list[str]:
    manifests = {p.parent.name: tomllib.loads(p.read_text(encoding="utf-8")) for p in root.glob("crates/*/Cargo.toml")}
    if not manifests:
        return []
    problems: list[str] = []
    root_manifest = root / "Cargo.toml"
    workspace = tomllib.loads(root_manifest.read_text(encoding="utf-8")).get("workspace", {}) if root_manifest.exists() else {}
    lints = workspace.get("lints", {})
    for group, keys in REQUIRED_LINTS.items():
        for key in keys:
            if _level(lints.get(group, {}).get(key, "")) not in {"deny", "forbid"}:
                problems.append(f"Cargo.toml: [workspace.lints.{group}] {key} = \"deny\" is required")

    layers: dict[str, str] = {}
    for folder, manifest in sorted(manifests.items()):
        package = manifest.get("package", {})
        layer = package.get("metadata", {}).get("killerwhale", {}).get("layer")
        if layer not in ALLOWED:
            problems.append(f"crates/{folder}/Cargo.toml: [package.metadata.killerwhale] layer must be one of {', '.join(ALLOWED)}")
            continue
        layers[package.get("name", folder)] = layer
    for folder, manifest in sorted(manifests.items()):
        if manifest.get("lints", {}).get("workspace") is not True:
            problems.append(f"crates/{folder}/Cargo.toml: [lints] workspace = true is required")
        name = manifest.get("package", {}).get("name", folder)
        layer = layers.get(name)
        if layer is None:
            continue
        for dep in sorted(_dependencies(manifest, workspace.get("dependencies", {}))):
            target = layers.get(dep)
            if target and target not in ALLOWED[layer]:
                problems.append(f"crates/{folder}: the {layer} layer may not depend on {dep}({target})")
            if layer == "core" and dep in IO_CRATES:
                problems.append(f"crates/{folder}: the core layer may not use the I/O crate {dep} — put a port in app and implement it in an adapter")
    return problems


def main() -> int:
    problems = check()
    print("\n".join(problems) if problems else "Crate layers OK")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
