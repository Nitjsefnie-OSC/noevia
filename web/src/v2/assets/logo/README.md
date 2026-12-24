# The logo's files
One folder per style (`planet`, `phases`). The code knows only these names: to change a drawing, replace the files and nothing else.

**Here, for the page:** a drawing for each size it is shown at: `16.svg` (under 20 px), `24.svg` (20 to 27), `32.svg` (28 to 39) and `48.svg` (from 40).
Square viewBox, see-through background and gaps, no ids. Two colours only, `var(--logo-body,…)` and `var(--logo-ring,…)`: they follow the theme (end of `tokens.css`, `lib/logo-style.ts`), lighter tones are made with opacity.
A planet's ring has the same tilt and the same axis ratio in every file.

**In `public/v2-assets/logo/<style>/`, for the browser and the home screen, in the standard colours:** `icon.svg`, `icon-180.png`, `icon-192.png`, `icon-512.png` and `icon-maskable-512.png` on black with room
around the logo, `tab.svg` for the browser tab until the page has put its own colours in (light and dark by `prefers-color-scheme`), and `tab-32.png`, the same as a picture.

`tests/client/logo-styles.test.cjs` checks that every file is there and holds to this.
