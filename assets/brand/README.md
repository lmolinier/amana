# Amana brand kit

Version 1 — 2026-12-03. Symbol "shared sun" (1c), palette "Terre v2".

Design canvas (owner only): https://claude.ai/artifact/KsQSLEh2iz27jcUVtB97kK

## Concept

Four tiles hold one sun. Each tile is a member of the community keeping a fragment; the sun (the memory, the data) is only whole when the fragments are put back together. The name comes from the Arabic *amāna*: trust, and the deposit kept for someone and returned intact.

## Palette

| Token | Hex | Use |
|---|---|---|
| `terracotta` | `#A8492F` | Symbol tiles on light backgrounds, primary buttons, links |
| `terracotta-light` | `#B5523B` | Symbol tiles on ink (dark) backgrounds, accent in dark mode |
| `saffron` | `#F2C46B` | The sun in the symbol, nothing else |
| `ivory` | `#F6F1E7` | Light backgrounds, text on terracotta |
| `ink` | `#2B1D17` | Body text, dark-mode background |
| `sandstone` | `#5A4A40` | Secondary text on light backgrounds |

Measured contrast (WCAG 2.x ratio):

| Pair | Ratio | Allowed for |
|---|---|---|
| saffron / terracotta | 3.52 | Symbol (graphic, ≥ 3:1) |
| saffron / terracotta-light | 3.04 | Symbol on dark |
| ivory / terracotta | 5.10 | Text |
| sandstone / ivory | 7.50 | Text |
| ivory / ink | 14.45 | Text |
| terracotta-light / ink | 3.28 | Icons, borders, large text only — not body text |

## Rules

1. The saffron sun never sits on a terracotta background. On terracotta, use the `reversed` variant: ivory tiles, the sun left as a hole.
2. On light backgrounds use `light`; on ink use `dark` (lighter tiles).
3. One colour only (print, embroidery, stamps): `mono-black` or `mono-white`, sun left as a hole.
4. Clear space around the logo: at least one tile width (half the symbol height).
5. Minimum size: 16 px for the symbol, 80 px wide for the horizontal logo.
6. Do not recolour the tiles individually, rotate the symbol, or add effects.

## Files

```
logo/      symbol-*.svg, logo-horizontal-*.svg, logo-vertical-*.svg
           variants: light, dark, reversed, mono-black, mono-white
           png/ raster previews of the main variants
apple/ios/        AppIcon-1024.png (+ -dark, -tinted) for a single-size Xcode asset
apple/macos/      AppIcon.appiconset (drop-in for Assets.xcassets)
android/res/      adaptive icon (vector foreground, monochrome for themed icons),
                  legacy mipmaps, amana_colors.xml
android/play-store-512.png
web/       favicon.svg (adapts to dark mode), favicon.ico, apple-touch-icon.png,
           icon-192/512.png, icon-maskable-512.png, site.webmanifest
social/    avatar-1024.png, banner-1500x500.png
tokens/    colors.json, colors.css (light and dark custom properties)
fonts/     Outfit 600 (wordmark font), SIL Open Font License
```

The wordmark is outlined in every logo file, so no font is needed to display it. Outfit is included only for UI text that should match the wordmark; it is licensed under the SIL OFL 1.1 (`fonts/OFL-Outfit.txt`).

## Not done yet

- No kerning was applied to the outlined wordmark (default advances, tracking −1 %).
- The iOS app does not exist yet; its icon is ready.
- The icons have not been tested on real devices or in the Finder.
