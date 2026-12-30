# FilmClasp（影夹）Design System (`DESIGN.md`)

## 1. Visual World & Surface Mode

- **Brand**: **FilmClasp（影夹）** — Warm ceramic squircle + angled graphite film card + warm amber clasp icon (Option B), paired with tilted minimal template menu-bar/tray glyph and brushed-metal spring clip on the shelf cord.
- **Mode**: `Operate` — tactile, physical-metaphor desktop utility.
- **Metaphor**: **Darkroom Filmstrip Line (暗房菲林晾晒绳) + Mos-style Compact Popover Preferences**.
- **Core Principles**:
  1. **No heavy box around the shelf**: screenshots hang directly on a slender vertical darkroom cord along the right edge of the desktop with brushed-metal spring clips and subtle natural tilt (`±1.5°`), casting soft directional shadows directly onto the wallpaper.
  2. **Uniform hanging proportion, full-aspect hover magnification**: every clip-hung thumbnail shares a clean uniform `4:3` photographic frame so the hanging line stays rhythmic and scannable; hovering any photo straightens it and pops out an interactive, uncropped magnified preview to its left (`click` to copy lossless PNG, `drag > 5px` to natively drop into any app).
  3. **Minimalist Mos-style settings**: primary control lives in the macOS menu bar / Windows system tray icon; opening Preferences reveals a compact `390×510` popover with two tabs (`常规` / `同步`), always-visible permission & hotkey diagnostics on macOS, and single-URL direct server sync.
  4. **System-adaptive light & dark**: warm darkroom paper / film tones adapt cleanly to both light and dark wallpapers while maintaining ≥ 4.5:1 text contrast.
  5. **60 fps hardware-only motion**: fixed-size transparent shelf window (`460px` wide: right `160px` hanging cord + left `284px` interactive magnification stage), animating strictly `transform` and `opacity`.
