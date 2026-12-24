# The logo's files
One folder per style (`planet`, `phases`). The code knows only these names: to change a drawing, replace the files and nothing else.

**Here, for the page:** a drawing for each size it is shown at: `16-` (under 20 px), `24-` (20 to 27), `32-` (28 to 39), `48-` (40 to 89) and `large-` (from 90), each as `-dark.svg` and `-light.svg`.
Square viewBox, see-through background. A gap in the drawing must be see-through too (a mask), not painted black or white: the logo also stands on cards and marked rows.

**In `public/v2-assets/logo/<style>/`, for the browser and the home screen:** `icon.svg`, `icon-180.png`, `icon-192.png`, `icon-512.png` and `icon-maskable-512.png` on black with room around the logo,
`tab.svg` for the browser tab (the drawing for 16 px, light and dark by `prefers-color-scheme`) and `tab-32.png`, the same as a picture.

`tests/client/logo-styles.test.cjs` checks that every file is there and holds to this.
