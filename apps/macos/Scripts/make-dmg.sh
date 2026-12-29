#!/bin/bash
# The disk image of the app: Amana.app, a shortcut to /Applications, and a background that says
# what to do. Usage: make-dmg.sh Amana.app out.dmg
# The window is laid out through the Finder (AppleScript); if the Finder cannot be driven (no
# session), the image is still made, without the layout.
set -euo pipefail
app="$1"; out="$2"
here="$(cd "$(dirname "$0")/.." && pwd)"
vol="Amana"
work="$(mktemp -d)"; rw="$work/rw.dmg"
trap 'hdiutil detach "/Volumes/$vol" -force >/dev/null 2>&1 || true; rm -rf "$work"' EXIT

mkdir "$work/src" "$work/src/.background"
ditto "$app" "$work/src/Amana.app"
ln -s /Applications "$work/src/Applications"
cp "$here/dmg/background.png" "$work/src/.background/background.png"

hdiutil detach "/Volumes/$vol" -force >/dev/null 2>&1 || true
hdiutil create -quiet -volname "$vol" -srcfolder "$work/src" -fs HFS+ -format UDRW -ov "$rw"
hdiutil attach -quiet -readwrite -noverify -noautoopen "$rw"

# Window 660 x 400 (content; 28 more for the title bar), icons at (180, 215) and (480, 215).
osascript <<A || echo "warning: the Finder could not lay out the window; the image has no layout" >&2
tell application "Finder"
  tell disk "$vol"
    open
    set current view of container window to icon view
    set toolbar visible of container window to false
    set statusbar visible of container window to false
    set the bounds of container window to {200, 120, 860, 548}
    set opts to the icon view options of container window
    set arrangement of opts to not arranged
    set icon size of opts to 112
    set text size of opts to 13
    set background picture of opts to file ".background:background.png"
    set position of item "Amana.app" of container window to {180, 215}
    set position of item "Applications" of container window to {480, 215}
    update without registering applications
    delay 2
    close
  end tell
end tell
A
sync
hdiutil detach -quiet "/Volumes/$vol"
hdiutil convert -quiet "$rw" -format UDZO -imagekey zlib-level=9 -ov -o "$out"
echo "$out"
