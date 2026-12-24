# The logo's files
One folder per style (`planet`, `phases`). The code knows only these names: to change a drawing, replace the files and nothing else.

**Here, for the page:** `full-` (from 90 px), `middle-` (28 to 89 px) and `small-` (under 28 px), each as `-dark.svg` and `-light.svg`.
Square viewBox, see-through background. A gap in the drawing must be see-through too (a mask), not painted black or white: the logo also stands on cards and marked rows.

**In `public/v2-assets/logo/<style>/`, for the browser and the home screen:** `icon.svg` and `icon-maskable.svg` on black with room around them, and `tab.svg` for the browser tab
(the small drawing, light and dark by `prefers-color-scheme`). Then `node scripts/logo-pngs.cjs <style>` draws the PNG files from them.

`tests/client/logo-styles.test.cjs` checks that every file is there and holds to this.
