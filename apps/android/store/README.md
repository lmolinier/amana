# Play Store assets

- `listing-en.md`, `listing-fr.md`: name, short and full descriptions (English is the default language).
- `icon-512.png`: the 512×512 icon (from `assets/brand/android/play-store-512.png`).
- `feature-graphic-1024x500.png`: the feature graphic (the logo on ivory).
- `screenshots/en/`, `screenshots/fr/`: phone screenshots, 1080×2160 (the Play Store takes at most 2:1,
  the emulator screen is 1080×2400: `adb shell wm size 1080x2160`, then `wm size reset`).
  Gallery, map of the places, files. Order: 1 gallery, 2 places, 3 files.

## What is in the screenshots

A demo node with no personal data: 26 photos of the Earth taken from the International Space Station
(NASA, images-api.nasa.gov; NASA media is generally not copyrighted, see
https://www.nasa.gov/nasa-brand-center/images-and-media/), with dates and GPS coordinates written
into their metadata so that the timeline and the map have something to show (the places are made up).
Never put real photos of people in the store screenshots.

Rebuild it: `amana init` and `amanad run` on a throwaway data dir, `amana space create Photos`,
`amana files add Photos <file> --as Camera/2026/<month>/<name>`, `amana remote pair`, and paste the
code in the app.
