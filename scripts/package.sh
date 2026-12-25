#!/bin/bash
# Build, sign and package Hotline as a drag-to-install disk image.
#
#   scripts/package.sh
#
# Environment:
#   SIGN_IDENTITY    codesign identity (default: the first "Developer ID Application" in the keychain)
#   NOTARY_PROFILE   notarytool keychain profile; when set, the DMG is notarized and stapled
#   DMGBUILD         path to dmgbuild (default: dmgbuild on PATH; `pip install dmgbuild`)
#
# The Telegram app key is compiled in by build.rs from HOTLINE_API_ID /
# HOTLINE_API_HASH or an untracked .env.local file.
set -euo pipefail
cd "$(dirname "$0")/.."

version="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"
app="dist/Hotline.app"
dmg="dist/Hotline-${version}.dmg"
identity="${SIGN_IDENTITY:-$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -1)}"
dmgbuild="${DMGBUILD:-dmgbuild}"

if [ -z "$identity" ]; then
  echo "error: no Developer ID Application identity found; set SIGN_IDENTITY" >&2
  exit 1
fi

scripts/bundle.sh release

echo "Signing with: $identity"
# The hardened runtime blocks the microphone and camera unless the app is
# entitled to them; calls and recording need both.
codesign --force --options runtime --timestamp --entitlements scripts/entitlements.plist --sign "$identity" "$app"
codesign --verify --strict --verbose=2 "$app"

# Retina-aware background: one TIFF holding the 1x and 2x renditions.
background="dist/dmg-background.tiff"
tiffutil -cathidpicheck assets/dmg-background.png assets/dmg-background@2x.png -out "$background" >/dev/null

rm -f "$dmg"
"$dmgbuild" -s scripts/dmg_settings.py -D app="$app" -D background="$background" \
  -D icon="$app/Contents/Resources/HotlineGhost.icns" "Hotline" "$dmg"
rm -f "$background"

codesign --force --timestamp --sign "$identity" "$dmg"

if [ -n "${NOTARY_PROFILE:-}" ]; then
  echo "Notarizing (this takes a few minutes)…"
  xcrun notarytool submit "$dmg" --keychain-profile "$NOTARY_PROFILE" --wait
  xcrun stapler staple "$dmg"
else
  echo "note: NOTARY_PROFILE not set, so the DMG is signed but not notarized."
fi

shasum -a 256 "$dmg"
echo "Built $dmg"
