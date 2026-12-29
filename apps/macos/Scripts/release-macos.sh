#!/bin/bash
# Builds the macOS app signed with a Developer ID, notarizes it, and makes the disk image (also
# signed, notarized and stapled). The same script runs on CI (.github/workflows/apps.yml) and by hand.
#
#   TAG=v0.13.2 apps/macos/Scripts/release-macos.sh
#
# Environment:
#   TAG              version tag ("v0.13.2"); "dev" if not given. The version of the app is TAG without the "v".
#   OUT              where the files go (default apps/macos/dist).
#   SIGN_IDENTITY    name or hash of the "Developer ID Application" identity. Default: the one of the team
#                    JV4S7D5867 found in the keychains. "-" signs ad hoc (to test this script, nothing more).
#   Notarization (skipped, with a message, if none is given):
#     NOTARY_KEY_PATH, NOTARY_KEY_ID, NOTARY_ISSUER   an App Store Connect API key (the .p8 file, its id, the issuer)
#     NOTARY_PROFILE                                  or a profile made by `xcrun notarytool store-credentials`
set -euo pipefail

HERE="$(cd "$(dirname "$0")/.." && pwd)"
TAG="${TAG:-dev}"
VERSION="${TAG#v}"; [ "$VERSION" = dev ] && VERSION=0.0.0
OUT="${OUT:-$HERE/dist}"
TEAM=JV4S7D5867
cd "$HERE"

identity="${SIGN_IDENTITY:-}"
if [ -z "$identity" ]; then
  identity="$(security find-identity -v -p codesigning | grep "Developer ID Application" | grep "($TEAM)" | head -1 | awk '{print $2}')"
  [ -n "$identity" ] || { echo "error: no 'Developer ID Application' identity of team $TEAM in the keychains" >&2; exit 1; }
fi
stamp=(--timestamp); [ "$identity" = "-" ] && stamp=(--timestamp=none)

notarize_mode=none
if [ -n "${NOTARY_KEY_PATH:-}" ] && [ -n "${NOTARY_KEY_ID:-}" ] && [ -n "${NOTARY_ISSUER:-}" ]; then notarize_mode=key
elif [ -n "${NOTARY_PROFILE:-}" ]; then notarize_mode=profile; fi
[ "$identity" = "-" ] && notarize_mode=none

notary_args() {
  case "$notarize_mode" in
    key) echo --key "$NOTARY_KEY_PATH" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" ;;
    profile) echo --keychain-profile "$NOTARY_PROFILE" ;;
  esac
}

# Sends a file to Apple and waits; on a refusal, prints Apple's log and fails.
notarize() {
  local file="$1" result id status
  # shellcheck disable=SC2046
  # Submit first so the id is in the log, then wait: a new team's first
  # submissions can sit in Apple's queue for a long time.
  result="$(xcrun notarytool submit "$file" $(notary_args) --output-format json)"
  id="$(echo "$result" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("id",""))')"
  echo "submitted: $file (id $id)"
  # shellcheck disable=SC2046
  result="$(xcrun notarytool wait "$id" $(notary_args) --timeout "${NOTARY_TIMEOUT:-100m}" --output-format json || true)"
  status="$(echo "$result" | python3 -c 'import json,sys
try: print(json.load(sys.stdin).get("status",""))
except Exception: print("no answer")')"
  if [ "$status" != Accepted ]; then
    echo "error: the notarization of $file ended with: $status" >&2
    # shellcheck disable=SC2046
    [ -n "$id" ] && xcrun notarytool log "$id" $(notary_args) >&2 || true
    exit 1
  fi
  echo "notarized: $file"
}

mkdir -p "$OUT"
APP="$HERE/build/Build/Products/Release/Amana.app"

echo "==> Library, bindings and project"
"$HERE/Scripts/build-rust.sh"
xcodegen generate

echo "==> Build, signed with: $identity"
rm -rf "$HERE/build/Build/Products/Release"
xcodebuild -project Amana.xcodeproj -scheme Amana -configuration Release -derivedDataPath build \
  CODE_SIGN_IDENTITY="$identity" CODE_SIGNING_ALLOWED=YES CODE_SIGNING_REQUIRED=YES \
  OTHER_CODE_SIGN_FLAGS="${stamp[*]}" \
  MARKETING_VERSION="$VERSION" CURRENT_PROJECT_VERSION="${GITHUB_RUN_NUMBER:-1}" build
test -d "$APP/Contents/PlugIns/AmanaFileProvider.appex"

echo "==> Checks"
codesign --verify --deep --strict --verbose=2 "$APP"
for f in "$APP/Contents/Helpers/"*; do
  codesign --verify --strict "$f"
  codesign -dv "$f" 2>&1 | grep -q "flags=.*runtime" || { echo "error: $f has no hardened runtime" >&2; exit 1; }
done
for b in "$APP" "$APP/Contents/PlugIns/AmanaFileProvider.appex"; do
  codesign -d --entitlements - "$b" 2>/dev/null | grep -q "$TEAM.eu.molinier.amana" \
    || { echo "error: $b does not carry the app group $TEAM.eu.molinier.amana" >&2; exit 1; }
  # A debugging entitlement: the notarization refuses it.
  ! codesign -d --entitlements - "$b" 2>/dev/null | grep -q "get-task-allow" \
    || { echo "error: $b carries com.apple.security.get-task-allow" >&2; exit 1; }
  [ "$identity" = "-" ] || codesign -dv "$b" 2>&1 | grep -q "TeamIdentifier=$TEAM" \
    || { echo "error: $b is not signed by team $TEAM" >&2; exit 1; }
done

if [ "$notarize_mode" != none ]; then
  echo "==> Notarization of the app"
  tmp="$(mktemp -d)"
  ditto -c -k --keepParent "$APP" "$tmp/Amana.zip"
  notarize "$tmp/Amana.zip"
  xcrun stapler staple "$APP"
  rm -rf "$tmp"
else
  echo "==> No notarization (no credentials given)"
fi

echo "==> Zip and disk image"
zip="$OUT/amana-$TAG-macos-app.zip"; dmg="$OUT/amana-$TAG-macos-app.dmg"
rm -f "$zip" "$dmg"
ditto -c -k --keepParent "$APP" "$zip"
"$HERE/Scripts/make-dmg.sh" "$APP" "$dmg"
codesign --force --sign "$identity" "${stamp[@]}" "$dmg"
if [ "$notarize_mode" != none ]; then
  notarize "$dmg"
  xcrun stapler staple "$dmg"
  spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg"
  spctl --assess --type execute --verbose=2 "$APP"
fi
( cd "$OUT" && shasum -a 256 "$(basename "$zip")" > "$(basename "$zip").sha256" && shasum -a 256 "$(basename "$dmg")" > "$(basename "$dmg").sha256" )
echo "==> Done"; ls -l "$OUT"
