# Color swatches and image captions

Color values and previews fill item tiles. Copy and drag preserve the original content.

## Behavior and format boundaries

Only a complete text payload that parses as a color becomes a swatch. The tile uses a **COLOR** label and fills with the color, including alpha. The label retains the supplied syntax. A note such as `red` followed by another line of prose stays a text item, even though its shortened title may be `red`. File names, links and image captions are never interpreted as swatches. Copying preserves the original bytes, whitespace and spelling.

The existing locked `color` 0.3.3 dependency now supplies parsing and conversion directly to the UI; no additional crate versions were introduced. Supported literal formats follow [CSS Color 4](https://www.w3.org/TR/css-color-4/):

| Format | Examples |
| --- | --- |
| Named colors and transparency | `rebeccapurple`, `transparent` |
| Hexadecimal, including alpha | `#f00`, `#f008`, `#ff0000`, `#ff000080` |
| RGB, modern or legacy separators | `rgb(255, 0, 0)`, `rgba(100% 0% 0% / 50%)` |
| HSL and HWB | `hsl(0.5turn 100% 50%)`, `hwb(120 0% 0%)` |
| Lab/LCH and Oklab/OKLCH | `lab(60% 20 30)`, `oklch(70% 0.2 45)` |
| Predefined spaces through `color()` | `srgb`, `srgb-linear`, `display-p3`, `a98-rgb`, `prophoto-rgb`, `rec2020`, `xyz`/`xyz-d65`, `xyz-d50` |

Missing components (`none`) and alpha are handled by the parser. Wide-gamut values convert to sRGB and clip to the renderer's gamut. Context-dependent values such as `currentColor` and `var(...)`, relative colors, and expressions such as `color-mix(...)` remain plain text. Non-CSS forms such as bare hexadecimal and HSV are not swatches. This scope covers the listed literal forms; full stylesheet evaluation, color-expression evaluation and display-profile management are outside it.

Pasted images and supported referenced images are center-cropped to fill their
square previews. The preview worker applies source orientation before cropping
and downsampling. Captions overlay the preview, and translucent swatches choose
contrasting text against the tile’s composited background.

The transfer path retains the original image bytes or file references. See the
[preview verification](preview-correctness.md) and
[plain-view checks](plain-view.md#verification).
