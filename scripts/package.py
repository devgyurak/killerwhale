#!/usr/bin/env python3
"""Builds Seiren and puts what a user needs in one place.

macOS: Seiren.app with the window, `sr`, and `kw-computer`. Linux: an archive to unpack over ~/.local or /usr/local, and
with --formats also packages for apt, dnf, and zypper. Nothing is installed.

For others the app needs a certificate of Apple and its approval (.github/workflows/release.yml):
package.py --identity "Developer ID Application: ..." --notarize, with NOTARY_KEY_FILE, NOTARY_KEY_ID, and NOTARY_ISSUER
of App Store Connect in the environment. That makes a disk image.
"""

import argparse
import json
import os
import platform
import plistlib
import re
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

if sys.version_info < (3, 11):
    sys.exit("Python 3.11 or later is needed. The one of macOS is older.")

import tomllib

ROOT = Path(__file__).resolve().parent.parent
ICONS = ROOT / "assets/logo/app"
# They look for each other in their own folder.
PROGRAMS = ("seiren", "sr", "kw-computer")
# Names of before 0.2.0, which hooks, scripts, and menus of users still have. They are links, and go with 0.3.0.
OLD_COMMAND = {"kw": "sr"}
# An app of macOS has its name in its folder. Elsewhere, an archive that is unpacked over an older one replaces its window.
OLD_NAMES = {**OLD_COMMAND, "killerwhale": "seiren"}
# How the packages were called. Later versions still have to replace them.
OLD_PACKAGE = "killerwhale"
TEXTS = ("LICENSE", "NOTICE.md")
# Of what the terminal library of Ghostty brings along. No list of cargo has it.
MORE_LICENSES = ROOT / "assets/licenses"
ENTITLEMENTS = ROOT / "assets/mac/entitlements.plist"
# The oldest one that Apple still repairs and GitHub has computers with. Pictures of windows need 14.
OLDEST_MACOS = "15.0"
# Signed for this computer only.
NOBODY = "-"
IDENTITY = "dev.killerwhale"
ASKED = {
    "AppleEvents": "other applications",
    "BluetoothAlways": "Bluetooth",
    "Calendars": "your calendar",
    "CalendarsFullAccess": "your calendar",
    "Camera": "the camera",
    "Contacts": "your contacts",
    "LocalNetwork": "the local network",
    "Location": "your location",
    "Microphone": "the microphone",
    "PhotoLibrary": "your photos",
    "Reminders": "your reminders",
    "RemindersFullAccess": "your reminders",
    "SpeechRecognition": "speech recognition",
}
LICENSE_FILE = re.compile(r"(licen[sc]e|copying|notice|copyright|unlicense)", re.IGNORECASE)
HOMEPAGE = "https://seiren.dev"
LEADS_ON = "Brings Seiren, the new name of killerwhale, and can be removed"
MAINTAINER = "devgyurak <devgyurak@users.noreply.github.com>"
SUMMARY = "Work with coding agents in worktrees and terminals"
FORMATS = ("tar.gz", "deb", "rpm")
# How Debian calls what others call x86_64 and aarch64.
DEBIAN_COMPUTERS = {"x86_64": "amd64", "aarch64": "arm64"}
# The system library of Ubuntu 22.04, where releases are built. For .rpm it is found out from the programs. Vulkan is opened
# only when the window starts, and fontconfig says where fonts are.
DEBIAN_NEEDS = (
    "libc6 (>= 2.35)",
    "libgcc-s1",
    "libxcb1",
    "libxkbcommon0",
    "libxkbcommon-x11-0",
    "libfontconfig1",
    "libvulkan1",
    "mesa-vulkan-drivers | vulkan-icd",
    "git",
)
# Runs after installing or updating.
INSTALLED = ROOT / "assets/linux/installed.sh"
DESKTOP = """[Desktop Entry]
Type=Application
Name=Seiren
Comment=Work with coding agents in worktrees and terminals
Exec=seiren
Icon=seiren
Terminal=false
Categories=Development;
StartupWMClass=seiren
"""


def run(*command: str | Path, **more: str) -> None:
    subprocess.run([str(part) for part in command], cwd=ROOT, check=True, env={**os.environ, **more})


def metadata(*options: str) -> dict:
    command = ["cargo", "metadata", "--format-version", "1", "--locked", *options]
    return json.loads(subprocess.run(command, cwd=ROOT, check=True, capture_output=True, text=True).stdout)


def build() -> None:
    """Messages of a program name the file they come from. Its folder on this computer is nobody's business."""
    cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    # The last one that fits counts.
    folders = {Path.home(): "home", cargo: "cargo", ROOT: "seiren"}
    own = os.environ.get("RUSTFLAGS", "").split()
    flags = [*own, *(f"--remap-path-prefix={folder}={name}" for folder, name in folders.items())]
    # Libraries in C put it into the messages of their assertions.
    renamed = shlex.join(f"-ffile-prefix-map={folder}={name}" for folder, name in folders.items())
    in_c = {name: f"{os.environ.get(name, '')} {renamed}".strip() for name in ("CFLAGS", "CXXFLAGS")}
    packages = [part for name in ("kw", "kw-gui") for part in ("-p", name)]
    settings = {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags), "MACOSX_DEPLOYMENT_TARGET": OLDEST_MACOS}
    # A folder can have a space in its name.
    settings |= in_c | {"CC_SHELL_ESCAPED_FLAGS": "1"}
    run("cargo", "build", "--release", "--locked", *packages, **settings)


def version() -> str:
    return tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]


def host() -> str:
    command = ["rustc", "--print", "host-tuple"]
    return subprocess.run(command, cwd=ROOT, check=True, capture_output=True, text=True).stdout.strip()


def built_in(platform: str) -> list[dict]:
    """The libraries of others that are linked into the programs for this kind of computer."""
    told = metadata("--filter-platform", platform)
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


def texts_of(package: dict) -> list[str]:
    """Many libraries come without a text and only name a known license. MIT asks for a copy of itself, and of who made the
    library."""
    folder = Path(package["manifest_path"]).parent
    # A library of a workspace may have its license only at the root of the repository.
    for place in (folder, folder.parent.parent) if "git+" in package["source"] else (folder,):
        files = sorted(file for file in place.iterdir() if file.is_file() and LICENSE_FILE.match(file.name))
        if files:
            return [file.read_text(errors="replace").strip() for file in files]
    names = re.split(r"[\s/()]+", package["license"] or "")
    if "MIT" not in names or "AND" in names:
        if names == ["Apache-2.0"]:
            return [(MORE_LICENSES / "standard/Apache-2.0.txt").read_text().strip()]
        sys.exit(f"{package['name']} has no text of its license, {package['license']}. Look for it and add it here.")
    people = [re.sub(r"\s*<[^>]*>", "", author) for author in package["authors"]]
    makers = ", ".join(people) or f"the authors of {package['repository'] or package['name']}"
    allowed = "Permission is hereby granted"
    return [f"MIT License\n\nCopyright (c) {makers}\n\n{allowed}{(ROOT / 'LICENSE').read_text().split(allowed)[1].strip()}"]


def licenses(platform: str) -> str:
    """Which library has which license, then every text once."""
    texts: dict[str, list[str]] = {}
    lines = []
    for package in built_in(platform):
        name = f"{package['name']} {package['version']}"
        lines.append(f"{name}: {package['license'] or 'see its text'}")
        for text in texts_of(package):
            texts.setdefault(text, []).append(name)
    for file in sorted(MORE_LICENSES.glob("*.txt")):
        lines.append(f"{file.stem}: see its text")
        texts.setdefault(file.read_text().strip(), []).append(file.stem)
    parts = [f"{', '.join(dict.fromkeys(names))}\n\n{text}" for text, names in texts.items()]
    line = f"\n\n{'=' * 80}\n\n"
    return "Libraries of others in Seiren\n\n" + "\n".join(lines) + line + line.join(parts) + "\n"


def made_name(identity: str, format: str = "tar.gz", named: str | None = None, package: str = "seiren") -> str:
    if sys.platform != "darwin":
        return f"{package}-{named or version()}-linux-{platform.machine()}.{format}"
    return "Seiren.app" if identity == NOBODY else f"seiren-{version()}-macos-{platform.machine()}.dmg"


def sign(target: Path, identity: str, *options: str | Path) -> None:
    # Apple approves only what has a time of its own servers in the signature.
    when = "--timestamp=none" if identity == NOBODY else "--timestamp"
    run("codesign", "--force", "--sign", identity, when, *options, target)


def for_everybody(folder: Path) -> None:
    """Whoever installs it may not be the only one who uses it, and whoever builds it may keep new files to themselves."""
    for path in (folder, *folder.rglob("*")):
        path.chmod(0o755 if path.is_dir() or path.parent.name == "MacOS" else 0o644)


def app(built: Path, work: Path, identity: str) -> Path:
    bundle = work / "Seiren.app"
    programs, resources = bundle / "Contents/MacOS", bundle / "Contents/Resources"
    programs.mkdir(parents=True)
    resources.mkdir()
    for name in PROGRAMS:
        shutil.copy2(built / name, programs / name)
    for old, new in OLD_COMMAND.items():
        (programs / old).symlink_to(new)
    shutil.copy2(ICONS / "seiren.icns", resources / "seiren.icns")
    for name in TEXTS:
        shutil.copy2(ROOT / name, resources / name)
    (resources / "THIRD-PARTY.txt").write_text(licenses(host()))
    info = {
        "CFBundleIdentifier": IDENTITY,
        "CFBundleName": "Seiren",
        "CFBundleDisplayName": "Seiren",
        "CFBundleExecutable": "seiren",
        "CFBundleIconFile": "seiren",
        "CFBundlePackageType": "APPL",
        "CFBundleInfoDictionaryVersion": "6.0",
        # Numbers only, also for 1.0.0-rc.1.
        "CFBundleShortVersionString": version().split("-")[0],
        "CFBundleVersion": version().split("-")[0],
        "LSApplicationCategoryType": "public.app-category.developer-tools",
        "LSMinimumSystemVersion": OLDEST_MACOS,
        "NSHighResolutionCapable": True,
        "NSSupportsAutomaticGraphicsSwitching": True,
        # macOS counts what programs in terminals do as done by us, and refuses it without asking when these are missing.
        **{f"NS{key}UsageDescription": f"A program in a terminal wants to use {what}." for key, what in ASKED.items()},
    }
    (bundle / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
    # As strict as for others also when it is only for this computer, so that everybody runs the same.
    strict = ("--options", "runtime")
    terminals = (*strict, "--entitlements", ENTITLEMENTS)
    sign(programs / "kw-computer", identity, *strict, "--identifier", f"{IDENTITY}.kw-computer")
    # Nobody sees this name. With another one the keychain would ask before it gives out the key of the backups.
    sign(programs / "sr", identity, *terminals, "--identifier", f"{IDENTITY}.kw")
    sign(bundle, identity, *terminals)
    for_everybody(bundle)
    run("codesign", "--verify", "--strict", "--deep", bundle)
    return bundle


def notarize(file: Path) -> None:
    """Asks Apple to approve it, which takes some minutes."""
    # Only the name of the file with the key: arguments can be read by every program.
    key = ["--key", os.environ["NOTARY_KEY_FILE"], "--key-id", os.environ["NOTARY_KEY_ID"]]
    key += ["--issuer", os.environ["NOTARY_ISSUER"]]
    tool = ["xcrun", "notarytool"]
    submit = [*tool, "submit", file, "--wait", "--timeout", "45m", "--output-format", "json", *key]
    told = subprocess.run(submit, stdout=subprocess.PIPE, text=True)
    try:
        answer = json.loads(told.stdout)
    except ValueError:
        sys.exit(f"Apple gave no answer about {file.name}: {told.stdout.strip()}")
    if answer.get("status") != "Accepted":
        if "id" in answer:
            subprocess.run([*tool, "log", answer["id"], *key])
        sys.exit(f"Apple has not approved {file.name}: {answer.get('status')} {answer.get('message', '')}")


def image(bundle: Path, work: Path, identity: str, is_notarized: bool) -> Path:
    """The app next to the folder it belongs into. Both have the approval in them, so that they open without a network."""
    if is_notarized:
        packed = work / "seiren.zip"
        run("ditto", "-c", "-k", "--keepParent", bundle, packed)
        notarize(packed)
        run("xcrun", "stapler", "staple", bundle)
        # The approval is a new file in it.
        for_everybody(bundle)
        run("spctl", "--assess", "--type", "execute", "--verbose=2", bundle)
    shown = work / "image"
    shown.mkdir()
    shown.chmod(0o755)
    bundle.rename(shown / bundle.name)
    (shown / "Applications").symlink_to("/Applications")
    made = work / made_name(identity)
    run("hdiutil", "create", "-quiet", "-volname", "Seiren", "-srcfolder", shown, "-format", "UDZO", made)
    sign(made, identity)
    if is_notarized:
        notarize(made)
        run("xcrun", "stapler", "staple", made)
        run("spctl", "--assess", "--type", "open", "--context", "context:primary-signature", "--verbose=2", made)
    return made


def placed(built: Path, work: Path) -> dict[str, Path]:
    """What every package for Linux has, by its place below ~/.local, /usr/local, or /usr."""
    files = {
        **{f"bin/{program}": built / program for program in PROGRAMS},
        "share/icons/hicolor/scalable/apps/seiren.svg": ICONS / "app-icon.svg",
        **{f"share/doc/seiren/{name}": ROOT / name for name in TEXTS},
    }
    for place, text in {
        "share/doc/seiren/THIRD-PARTY.txt": licenses(host()),
        "share/applications/seiren.desktop": DESKTOP,
    }.items():
        files[place] = work / Path(place).name
        files[place].write_text(text)
    return files


def rights(place: str) -> int:
    return 0o755 if place.startswith("bin/") else 0o644


def archive(files: dict[str, Path], work: Path) -> Path:
    """It is unpacked right over ~/.local or /usr/local. So it has no folders, whose rights would replace those of the ones
    that are there, and the files belong to whoever unpacks them."""

    def of_nobody(member: tarfile.TarInfo) -> tarfile.TarInfo:
        member.uid = member.gid = 0
        member.uname = member.gname = ""
        member.mode = rights(member.name)
        return member

    made = work / made_name(NOBODY)
    with tarfile.open(made, "w:gz") as tar:
        for place, source in files.items():
            tar.add(source.resolve(), arcname=place, filter=of_nobody)
        for old, new in OLD_NAMES.items():
            link = tarfile.TarInfo(f"bin/{old}")
            link.type, link.linkname = tarfile.SYMTYPE, new
            tar.addfile(of_nobody(link))
    return made


def ordered(named: str) -> str:
    """For apt and rpm, 1.0.0~rc.1 comes before 1.0.0."""
    return named.replace("-", "~", 1).replace("-", ".")


def as_installed(files: dict[str, Path], root: Path) -> None:
    for place, source in files.items():
        path = root / "usr" / place
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, path)
    for old, new in OLD_NAMES.items():
        (root / "usr/bin" / old).symlink_to(new)
    for path in (root, *root.rglob("*")):
        path.chmod(0o755 if path.is_dir() else rights(str(path.relative_to(root / "usr"))))


def deb(files: dict[str, Path], work: Path, named: str) -> Path:
    """For apt."""
    root = work / "deb"
    as_installed(files, root)
    size = sum(path.stat().st_size for path in root.rglob("*") if path.is_file() and not path.is_symlink())
    fields = {
        "Package": "seiren",
        "Version": ordered(named),
        "Architecture": DEBIAN_COMPUTERS[platform.machine()],
        "Maintainer": MAINTAINER,
        "Installed-Size": str(size // 1024),
        "Depends": ", ".join(DEBIAN_NEEDS),
        # The packages under the old name had the same files. The one below, which has none, may stay.
        "Breaks": f"{OLD_PACKAGE} (<< {ordered(named)})",
        "Replaces": f"{OLD_PACKAGE} (<< {ordered(named)})",
        # It has a /usr/bin/sr as well. Without this, an update would fail when half of it is done.
        "Conflicts": "surfraw",
        "Section": "devel",
        "Priority": "optional",
        "Homepage": HOMEPAGE,
        "Description": SUMMARY,
    }
    about = described(root, fields)
    shutil.copyfile(INSTALLED, about / "postinst")
    (about / "postinst").chmod(0o755)
    made = work / made_name(NOBODY, "deb", named)
    run("dpkg-deb", "--root-owner-group", "-Zxz", "--build", root, made)
    return made


def described(root: Path, fields: dict[str, str]) -> Path:
    about = root / "DEBIAN"
    about.mkdir(mode=0o755)
    (about / "control").write_text("".join(f"{name}: {value}\n" for name, value in fields.items()))
    return about


def bridge(work: Path, named: str) -> Path:
    """apt looks for new versions of a package under its name only. So the old one goes on without files, and brings the
    new one along. In this section, apt remembers that the user has asked for the new one, too."""
    root = work / "bridge"
    root.mkdir(mode=0o755)
    fields = {
        "Package": OLD_PACKAGE,
        "Version": ordered(named),
        "Architecture": DEBIAN_COMPUTERS[platform.machine()],
        "Maintainer": MAINTAINER,
        "Depends": f"seiren (>= {ordered(named)})",
        "Section": "oldlibs",
        "Priority": "optional",
        "Homepage": HOMEPAGE,
        "Description": LEADS_ON,
    }
    described(root, fields)
    made = work / made_name(NOBODY, "deb", named, OLD_PACKAGE)
    run("dpkg-deb", "--root-owner-group", "-Zxz", "--build", root, made)
    return made


def rpm(files: dict[str, Path], work: Path, named: str) -> Path:
    """For dnf and zypper. Which libraries it needs is found out from the programs, with names that all of them know."""
    root = work / "rpm"
    as_installed(files, root / "files")
    owned = "\n".join(f'"/usr/{place}"' for place in (*files, *(f"bin/{old}" for old in OLD_NAMES)))
    # Programs stay as they were built, without the links that rpm adds for debuggers.
    spec = f"""%global debug_package %{{nil}}
%global __os_install_post %{{nil}}
%global _build_id_links none
%global _binary_payload w9.xzdio
Name: seiren
Version: {ordered(named)}
Release: 1
Summary: {SUMMARY}
License: MIT
URL: {HOMEPAGE}
# With both, the package that had the old name is replaced, also when somebody installs only this one.
Provides: {OLD_PACKAGE} = {ordered(named)}
Obsoletes: {OLD_PACKAGE} < {ordered(named)}
# It has a /usr/bin/sr as well. Without this, an update of the whole system would fail, and not only leave this one out.
Conflicts: surfraw
Requires: libvulkan.so.1()(64bit)
Requires: fontconfig
Requires: git-core
Recommends: mesa-vulkan-drivers
Recommends: libvulkan_lvp

%description
{SUMMARY}.

%install
cp -a "{root / 'files'}/." "%{{buildroot}}/"

%post
{INSTALLED.read_text().split(chr(10), 1)[1]}
%files
%defattr(-,root,root,-)
{owned}
"""
    return built_rpm(spec, root, work / made_name(NOBODY, "rpm", named))


def built_rpm(spec: str, root: Path, made: Path) -> Path:
    (root / "seiren.spec").write_text(spec)
    run("rpmbuild", "-bb", "--define", f"_topdir {root / 'made'}", root / "seiren.spec")
    [built] = (root / "made/RPMS").rglob("*.rpm")
    return built.rename(made)


def bridge_rpm(work: Path, named: str) -> Path:
    """The same as for apt. `zypper update killerwhale`, as the window has told its users, finds nothing without it."""
    root = work / "bridge-rpm"
    root.mkdir()
    spec = f"""Name: {OLD_PACKAGE}
Version: {ordered(named)}
Release: 1
Summary: {LEADS_ON}
License: MIT
URL: {HOMEPAGE}
Requires: seiren >= {ordered(named)}

%description
{LEADS_ON}.

%files
"""
    return built_rpm(spec, root, work / made_name(NOBODY, "rpm", named, OLD_PACKAGE))


def for_linux(built: Path, work: Path, formats: list[str], named: str) -> list[Path]:
    files = placed(built, work)
    make = {
        "tar.gz": lambda: [archive(files, work)],
        "deb": lambda: [deb(files, work, named), bridge(work, named)],
        "rpm": lambda: [rpm(files, work, named), bridge_rpm(work, named)],
    }
    return [made for format in formats for made in make[format]()]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, default=ROOT / "target" / "package")
    steps = parser.add_mutually_exclusive_group()
    steps.add_argument("--no-build", action="store_true", help="take the release build that is there")
    steps.add_argument("--only-build", action="store_true", help="package nothing yet")
    parser.add_argument("--identity", default=NOBODY, help="the certificate to sign with (macOS)")
    parser.add_argument("--notarize", action="store_true", help="ask Apple to approve it (macOS)")
    parser.add_argument("--formats", nargs="+", choices=FORMATS, default=["tar.gz"], help="what to make (Linux)")
    parser.add_argument("--named", metavar="VERSION", help="to try an update: a .deb or .rpm that says it is this version")
    options = parser.parse_args()
    if options.notarize and options.identity == NOBODY:
        parser.error("Apple approves only what is signed with a certificate: --identity is missing")
    if options.named and "tar.gz" in options.formats:
        parser.error("--named is only for --formats deb rpm")
    if options.only_build:
        build()
        return 0
    out = options.out.resolve()
    formats = options.formats if sys.platform != "darwin" else ["app"]
    named = options.named or version()
    # In the order of `for_linux`.
    called = {"deb": ("seiren", OLD_PACKAGE), "rpm": ("seiren", OLD_PACKAGE)}
    names = [(format, name) for format in formats for name in called.get(format, ("seiren",))]
    targets = [out / made_name(options.identity, format, named, name) for format, name in names]
    for target in targets:
        if target.exists():
            # It may be running or not be ours.
            print(f"{target} exists. Move it away first.", file=sys.stderr)
            return 1
    if not options.no_build:
        build()
    built = Path(metadata("--no-deps")["target_directory"]) / "release"
    telling = [name for name in PROGRAMS if str(Path.home()).encode() in (built / name).read_bytes()]
    if telling:
        print(f"{', '.join(telling)} would tell others the name of your home folder.", file=sys.stderr)
        return 1
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out) as work:
        if sys.platform != "darwin":
            made = for_linux(built, Path(work), formats, named)
        else:
            made = [app(built, Path(work), options.identity)]
            if options.identity != NOBODY:
                made = [image(made[0], Path(work), options.identity, options.notarize)]
        for one, target in zip(made, targets, strict=True):
            one.rename(target)
    print(*targets, sep="\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
