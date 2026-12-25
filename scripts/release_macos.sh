#!/usr/bin/env bash
# Signs the release build with the certificate of the project, has it approved by Apple, and writes a disk image.
# For GitHub Actions only: it puts a keychain of its own in front of those of the user.
#
#   scripts/release_macos.sh <folder>
set -euo pipefail

[ -n "${RUNNER_TEMP:-}" ] || { echo "only for GitHub Actions" >&2; exit 2; }
for name in CERTIFICATE CERTIFICATE_PASSWORD NOTARY_KEY NOTARY_KEY_ID NOTARY_ISSUER; do
  [ -n "${!name:-}" ] || { echo "::error::The secret for $name is missing. See README.md#releases." >&2; exit 1; }
done

umask 077
work=$(mktemp -d "$RUNNER_TEMP/signing.XXXXXX")
keychain="$work/signing.keychain-db"
trap 'security delete-keychain "$keychain" 2>/dev/null || true; rm -rf "$work"' EXIT

printf %s "$CERTIFICATE" | base64 --decode > "$work/certificate.p12"
printf %s "$NOTARY_KEY" > "$work/notary.p8"
password=$(openssl rand -hex 24)
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 10800 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$work/certificate.p12" -k "$keychain" -f pkcs12 -P "$CERTIFICATE_PASSWORD" -T /usr/bin/codesign >/dev/null
# Otherwise codesign asks somebody at the screen.
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain" login.keychain-db

# The number of the certificate, because names can be there twice.
identity=$(security find-identity -v -p codesigning "$keychain" | awk '/"Developer ID Application: / { print $2; exit }')
[ -n "$identity" ] || { echo "::error::There is no valid \"Developer ID Application\" certificate in MACOS_CERTIFICATE." >&2; exit 1; }

unset CERTIFICATE CERTIFICATE_PASSWORD NOTARY_KEY
export NOTARY_KEY_FILE="$work/notary.p8"
python3 scripts/package.py --no-build --out "$1" --identity "$identity" --notarize
