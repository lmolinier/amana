"""Renders a Markdown guide of the repository as a page of the site (same look, same header)."""
import html, re, sys
import markdown

src, dst = sys.argv[1], sys.argv[2]
text = open(src, encoding="utf-8").read()
title = re.search(r"^# (.+)$", text, re.M).group(1)
# Links between repository files point to GitHub; links to other guides stay on the site.
base = "https://github.com/lmolinier/amana/blob/main/"
def fix(m):
    t = m.group(2)
    if re.match(r"(https?:|#|mailto:)", t):
        return m.group(0)
    if re.match(r"(getting-started|privacy)\.md", t):
        return m.group(0).replace(".md", ".html")
    path = re.sub(r"^(\.\./)+", "", t) if t.startswith("../") else "docs/" + t
    return f"{m.group(1)}({base}{path})"
text = re.sub(r"(\[[^\]]*\])\(([^)]+)\)", fix, text)
body = markdown.markdown(text, extensions=["fenced_code", "tables", "toc"])
page = f"""<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{html.escape(title)} · Amana</title>
<link rel="icon" href="../assets/favicon.svg" type="image/svg+xml">
<link rel="stylesheet" href="../style.css"></head>
<body>
<header class="top">
  <a class="brand" href="../"><img class="logo-light" src="../assets/logo-horizontal-light.svg" alt="Amana" height="36">
  <img class="logo-dark" src="../assets/logo-horizontal-dark.svg" alt="" height="36"></a>
  <nav><a href="../">Home</a><a href="privacy.html">Privacy</a><a href="https://github.com/lmolinier/amana">GitHub</a></nav>
</header>
<main class="doc">{body}</main>
</body></html>
"""
open(dst, "w", encoding="utf-8").write(page)
