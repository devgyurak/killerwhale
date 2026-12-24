#!/usr/bin/env bash
# Puts the Zig that builds libghostty-vt at .tools/zig. Nothing is installed system-wide.
set -euo pipefail

version=0.17.1
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64)  target=aarch64-macos sum=75f1bc7a1e9852f17ec9a0c1895f767c4ec56d46bc8a834920eece1d0359dd8d ;;
  Darwin-x86_64) target=x86_64-macos  sum=9af07b20319fbd0c92ee46ad23e81d6a782b1aaea2cfb8dcbff35f1d2c7ddbb7 ;;
  Linux-aarch64) target=aarch64-linux sum=a1546d5646eb184437918d6635ca6b762a0e889eac09cef720ee7a1ed3fe7795 ;;
  Linux-x86_64)  target=x86_64-linux  sum=3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a ;;
  *) echo "unsupported platform: $(uname -sm)" >&2; exit 1 ;;
esac

root=$(cd "$(dirname "$0")/.." && pwd)
name="zig-$target-$version"
# Shared by all worktrees of this repository, so each one does not download its own copy.
cache="$(cd "$root" && cd "$(git rev-parse --git-common-dir)" && pwd)/tools"

if [ ! -x "$cache/$name/zig" ]; then
  mkdir -p "$cache"
  tmp=$(mktemp -d "$cache/tmp.XXXXXX")
  trap 'rm -rf "$tmp"' EXIT
  curl -fL --retry 3 -o "$tmp/zig.tar.xz" "https://ziglang.org/download/$version/$name.tar.xz"
  if command -v sha256sum >/dev/null; then found=$(sha256sum "$tmp/zig.tar.xz"); else found=$(shasum -a 256 "$tmp/zig.tar.xz"); fi
  [ "${found%% *}" = "$sum" ] || { echo "checksum mismatch: ${found%% *}" >&2; exit 1; }
  tar -xJf "$tmp/zig.tar.xz" -C "$tmp"
  # A half-extracted directory never gets the final name.
  mv "$tmp/$name" "$cache/$name" 2>/dev/null || [ -x "$cache/$name/zig" ]
fi

mkdir -p "$root/.tools"
ln -sfn "$cache/$name" "$root/.tools/zig"
"$root/.tools/zig/zig" version
