#!/bin/sh
# Assembles the public site into _site/ (used by .github/workflows/pages.yml; run it locally to preview).
# The brand files and the guide stay where they are in the repository: they are copied, not duplicated.
set -eu
cd "$(dirname "$0")/.."
out=${1:-_site}
rm -rf "$out"; mkdir -p "$out/assets" "$out/docs"
cp site/index.html site/style.css "$out/"
b=assets/brand
cp $b/logo/logo-horizontal-light.svg $b/logo/logo-horizontal-dark.svg "$out/assets/"
cp $b/web/favicon.svg $b/web/favicon.ico $b/web/apple-touch-icon.png "$out/assets/"
cp $b/fonts/outfit-latin-600-normal.woff2 "$out/assets/"
cp $b/social/banner-1500x500.png "$out/assets/banner.png"
# The manifest refers to icons by absolute path; on a project page they live under assets/.
sed 's#"/icon-#"icon-#' $b/web/site.webmanifest > "$out/assets/site.webmanifest"
cp $b/web/icon-192.png $b/web/icon-512.png $b/web/icon-maskable-512.png "$out/assets/"
"${PYTHON:-python3}" site/render_doc.py docs/getting-started.md "$out/docs/getting-started.html"
"${PYTHON:-python3}" site/render_doc.py docs/privacy.md "$out/docs/privacy.html"
touch "$out/.nojekyll"
echo "site built in $out"
