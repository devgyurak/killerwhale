#!/usr/bin/env python3
"""Builds killerwhale and puts what a user needs in one place.

macOS: killerwhale.app with the window, `kw`, and `kw-computer`. Linux: an archive to unpack over ~/.local or /usr/local.
Nothing is installed. Usage: package.py [--out <folder>] [--no-build]
"""

import argparse
import json
import os
import platform
import plistlib
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
# They look for each other in their own folder.
PROGRAMS = ("killerwhale", "kw", "kw-computer")
TEXTS = ("LICENSE", "NOTICE.md")
IDENTITY = "dev.killerwhale"
LICENSE_FILE = re.compile(r"(licen[sc]e|copying|notice|copyright|unlicense)", re.IGNORECASE)
DESKTOP = """[Desktop Entry]
Type=Application
Name=killerwhale
Comment=Work with coding agents in worktrees and terminals
Exec=killerwhale
Icon=killerwhale
Terminal=false
Categories=Development;
StartupWMClass=killerwhale
"""


def run(*command: str | Path) -> None:
    subprocess.run([str(part) for part in command], cwd=ROOT, check=True)


def version() -> str:
    return tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]


def built_in() -> list[dict]:
    """The libraries of others that are linked into the programs for this computer."""
    host = subprocess.run(["rustc", "--print", "host-tuple"], cwd=ROOT, check=True, capture_output=True, text=True)
    command = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", host.stdout.strip()]
    told = json.loads(subprocess.run(command, cwd=ROOT, check=True, capture_output=True, text=True).stdout)
    packages = {package["id"]: package for package in told["packages"]}
    needs = {
        node["id"]: [dep["pkg"] for dep in node["deps"] if any(kind["kind"] is None for kind in dep["dep_kinds"])]
        for node in told["resolve"]["nodes"]
    }
    open_ones = [key for key, package in packages.items() if package["name"] in ("kw", "kw-gui")]
    found = set()
    while open_ones:
        key = open_ones.pop()
        if key not in found:
            found.add(key)
            open_ones.extend(needs[key])
    others = [packages[key] for key in found if packages[key]["source"]]
    return sorted(others, key=lambda package: (package["name"], package["version"]))


def licenses() -> str:
    """Which library has which license, then every text once. A library without a text is named with what it declares."""
    texts: dict[str, list[str]] = {}
    lines = []
    for package in built_in():
        name = f"{package['name']} {package['version']}"
        lines.append(f"{name}: {package['license'] or 'see its text'}")
        folder = Path(package["manifest_path"]).parent
        # A library of a workspace may have its license only at the root of the repository.
        for place in (folder, folder.parent.parent) if "git+" in package["source"] else (folder,):
            files = sorted(file for file in place.iterdir() if file.is_file() and LICENSE_FILE.match(file.name))
            for file in files:
                texts.setdefault(file.read_text(errors="replace").strip(), []).append(name)
            if files:
                break
    parts = [f"{', '.join(dict.fromkeys(names))}\n\n{text}" for text, names in texts.items()]
    line = f"\n\n{'=' * 80}\n\n"
    return "Libraries of others in killerwhale\n\n" + "\n".join(lines) + line + line.join(parts) + "\n"


def made_name() -> str:
    is_mac = sys.platform == "darwin"
    return "killerwhale.app" if is_mac else f"killerwhale-{version()}-linux-{platform.machine()}.tar.gz"


def icons(work: Path) -> Path:
    """The sizes macOS wants, in one file."""
    folder = work / "killerwhale.iconset"
    folder.mkdir()
    for points in (16, 32, 128, 256, 512):
        for scale, suffix in ((1, ""), (2, "@2x")):
            pixels = str(points * scale)
            target = folder / f"icon_{points}x{points}{suffix}.png"
            quiet = subprocess.DEVNULL
            command = ["sips", "-z", pixels, pixels, ASSETS / "icon.png", "--out", target]
            subprocess.run(command, check=True, stdout=quiet)
    made = work / "killerwhale.icns"
    run("iconutil", "-c", "icns", folder, "-o", made)
    return made


def app(built: Path, work: Path) -> Path:
    bundle = work / made_name()
    programs, resources = bundle / "Contents/MacOS", bundle / "Contents/Resources"
    programs.mkdir(parents=True)
    resources.mkdir()
    for name in PROGRAMS:
        shutil.copy2(built / name, programs / name)
    shutil.copy2(icons(work), resources / "killerwhale.icns")
    for name in TEXTS:
        shutil.copy2(ROOT / name, resources / name)
    (resources / "THIRD-PARTY.txt").write_text(licenses())
    info = {
        "CFBundleIdentifier": IDENTITY,
        "CFBundleName": "killerwhale",
        "CFBundleDisplayName": "killerwhale",
        "CFBundleExecutable": "killerwhale",
        "CFBundleIconFile": "killerwhale",
        "CFBundlePackageType": "APPL",
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleShortVersionString": version(),
        "CFBundleVersion": version(),
        "LSApplicationCategoryType": "public.app-category.developer-tools",
        "LSMinimumSystemVersion": "14.0",
        "NSHighResolutionCapable": True,
        "NSSupportsAutomaticGraphicsSwitching": True,
    }
    (bundle / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
    # Signed for this computer only. For others it needs a certificate of Apple, which nobody has set up.
    for name in ("kw", "kw-computer"):
        run("codesign", "--force", "--sign", "-", "--identifier", f"{IDENTITY}.{name}", programs / name)
    run("codesign", "--force", "--sign", "-", bundle)
    run("codesign", "--verify", "--strict", "--deep", bundle)
    return bundle


def archive(built: Path, work: Path) -> Path:
    name = made_name().removesuffix(".tar.gz")
    root = work / name
    files = {
        **{f"bin/{program}": built / program for program in PROGRAMS},
        "share/icons/hicolor/scalable/apps/killerwhale.svg": ASSETS / "icon.svg",
        **{f"share/doc/killerwhale/{name}": ROOT / name for name in TEXTS},
    }
    for place, source in files.items():
        target = root / place
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, target)
    (root / "share/doc/killerwhale/THIRD-PARTY.txt").write_text(licenses())
    entry = root / "share/applications/killerwhale.desktop"
    entry.parent.mkdir(parents=True)
    entry.write_text(DESKTOP)
    made = work / f"{name}.tar.gz"
    with tarfile.open(made, "w:gz") as tar:
        tar.add(root, arcname=name)
    return made


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, default=ROOT / "target" / "package")
    parser.add_argument("--no-build", action="store_true", help="take the release build that is there")
    options = parser.parse_args()
    out = options.out.resolve()
    target = out / made_name()
    if target.exists():
        # It may be running or not be ours.
        print(f"{target} exists. Move it away first.", file=sys.stderr)
        return 1
    if not options.no_build:
        packages = [part for name in ("kw", "kw-gui") for part in ("-p", name)]
        run("cargo", "build", "--release", "--locked", *packages)
    built = ROOT / os.environ.get("CARGO_TARGET_DIR", "target") / "release"
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out) as work:
        made = app(built, Path(work)) if sys.platform == "darwin" else archive(built, Path(work))
        made.rename(target)
    print(target)
    return 0


if __name__ == "__main__":
    sys.exit(main())
