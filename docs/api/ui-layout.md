# UI layout

> Flex rows and columns: grow, shrink, basis, gap, padding, alignment and wrapping.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## UI layout (ui.flex)

`ui.flex(x, y, w, h, options)` returns one `{ x, y, w, h }` per item in `options.items`, in order: the flex layout of
a row or a column, with growth, shrink, limits, alignment and wrapping. Every size is in virtual pixels (the same
space as `ui.split`). `options` keys:

- `direction` = `"row"` (default) lays items left to right; `"column"` lays them top to bottom.
- `gap` = 0: space between items, and between wrapped lines, in virtual pixels.
- `padding` = 0: space between the rectangle's edge and the content, in virtual pixels; one number for all four sides.
- `align` = `"stretch"`: where items sit on the **cross axis** (top/bottom in a row, left/right in a column);
  `"start"`, `"center"`, `"end"` or `"stretch"` (fills the line).
- `justify` = `"start"`: where the items sit as a group on the **main axis**; `"start"`, `"center"` or `"end"`.
- `wrap` = false: start a new line when the items do not fit. With no explicit `cross` on the items, the container's
  cross axis is divided evenly between the lines.
- `items` (required, at least one), each `{ basis = 0, grow = 0, shrink = 1, min_size = 0, max_size = no limit, cross = nil }`:
  `grow` and `shrink` are **unitless weights** (2 takes twice the free space, or gives up twice the overflow, of 1);
  `basis`, `min_size`, `max_size` and `cross` are **virtual pixels**. `basis` is the main-axis size before growing
  and shrinking, and also takes `"*"` / `"2*"` as a share weight (basis 0, grow 1 / 2; an explicit `grow` overrides
  the share weight), exactly like a `ui.split` size. `cross = nil` fills the line. The limits are called `min_size` /
  `max_size` (not `min` / `max`), because a slider node uses `min` / `max` for its range.

```lua
-- menu row: File and Edit start at 80 px and grow by one share, Help by two; 8 px gaps
local file, edit, help = table.unpack(ui.flex(16, 16, 480, 32, { gap = 8, items = {
    { basis = 80, grow = 1 }, { basis = 80, grow = 1 }, { grow = 2 },
} }))
ui.button("file", file.x, file.y, file.w, file.h, "File")
ui.button("edit", edit.x, edit.y, edit.w, edit.h, "Edit")
ui.button("help", help.x, help.y, help.w, help.h, "Help")

-- padded column: 40 px rows with 6 px gaps do not fit 140 px, so it wraps into a second column
local rows = ui.flex(16, 160, 240, 140, { direction = "column", padding = 12, gap = 6, wrap = true, items = {
    { basis = 40 }, { basis = 40 }, { basis = 40 }, { basis = 40 },
} })
for i, r in rows do ui.button("menu" .. i, r.x, r.y, r.w, r.h, "Item " .. i) end
```

## Retained view layout

A `row` or `column` container of a retained view lays its children out with the same solver as `ui.flex` when its
style sets `align`, `justify` or `wrap`, or when any child sets `grow`, `shrink`, `basis`, `min_size`, `max_size`
or `cross`. `pad` and `gap` keep their meaning, in virtual pixels. On a child, `grow` and `shrink` are unitless
weights, `basis` is a number of virtual pixels or `"*"` / `"2*"` shares, `min_size` / `max_size` are main-axis
limits in virtual pixels, and `cross` is the cross-axis size in virtual pixels (omitted: fill the line). A child
with no `basis` inherits its `size`: a number becomes the basis in pixels, `"*"` / `"2*"` becomes basis 0 with
grow 1 / 2, and a child with neither a `size` nor a `grow` takes one share, the same as `"*"` under `ui.split` —
so adding an `align` key to an existing row never collapses its unsized buttons. A row or column with none of those
keys keeps the old `ui.split` behavior exactly. `min` and `max` on a `slider` node still mean its value range;
that is why the flex limits are called `min_size` / `max_size`.

```lua
ui.mount("menu", {
    kind = "row", style = { gap = 8, align = "center" },
    children = {
        { kind = "label", text = "File", basis = 64, cross = 24 },
        { kind = "button", id = "save", text = "Save", grow = 1 },
    },
})
```

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `UiFlexItem` (type)

```luau
type UiFlexItem = { basis: (number | string)?, grow: number?, shrink: number?, min_size: number?, max_size: number?, cross: number?, }
```

One item of a ui.flex layout. Main-axis and cross-axis sizes are virtual pixels, the same space as ui.split.

- `basis`: `(number | string)?` - Main-axis size before growing or shrinking: a number of virtual pixels, or "*" / "2*" for a share weight (basis 0 and grow 1 / 2), exactly like a ui.split size. An explicit grow overrides the share weight. Default 0.
- `grow`: `number?` - Unitless weight of the free main-axis space the item takes: 2 takes twice as much as 1. Default 0 (no growth).
- `shrink`: `number?` - Unitless weight of the overflow the item gives up when space is short: 0 keeps its basis. Default 1.
- `min_size`: `number?` - Main-axis minimum, in virtual pixels. Default 0. The name avoids min, which a slider node uses for its range.
- `max_size`: `number?` - Main-axis maximum, in virtual pixels. Default no limit (math.huge).
- `cross`: `number?` - Cross-axis size, in virtual pixels. Default nil: fill the line (the cross size the layout gives).

### `UiFlexOptions` (type)

```luau
type UiFlexOptions = { direction: ("row" | "column")?, gap: number?, padding: number?, align: ("start" | "center" | "end" | "stretch")?, justify: ("start" | "center" | "end")?, wrap: boolean?, items: { UiFlexItem }, }
```

Options of ui.flex. All sizes are virtual pixels, the same space as ui.split.

- `direction`: `("row" | "column")?` - Main axis: "row" (default) lays items left to right, "column" lays them top to bottom.
- `gap`: `number?` - Space between items and between wrapped lines, in virtual pixels. Default 0.
- `padding`: `number?` - Space between the rectangle's edge and the content, in virtual pixels; one number for all four sides. Default 0.
- `align`: `("start" | "center" | "end" | "stretch")?` - Where items sit on the cross axis (top/bottom in a row, left/right in a column): "start", "center", "end" or "stretch" (fills the line). Default "stretch".
- `justify`: `("start" | "center" | "end")?` - Where the items sit as a group on the main axis. Default "start".
- `wrap`: `boolean?` - Start a new line when the items do not fit. Default false. With no explicit cross, the container's cross axis is divided evenly between the lines.
- `items`: `{ UiFlexItem }` - The items to lay out, in drawing order. Required: at least one item.

### `UiViewStyle` (type)

```luau
type UiViewStyle = { name: string?, pad: number?, gap: number?, background: ColorLike?, border: ColorLike?, color: ColorLike?, text: ColorLike?, text_size: number?, align: ("start" | "center" | "end" | "stretch")?, justify: ("start" | "center" | "end")?, wrap: boolean?, hover: ColorLike?, pressed: ColorLike?, radius: (number | { number })?, border_width: number?, gradient: Gradient2d?, shadow: BoxShadow?, blur: number?, image: (Texture | string)?, image_border: (number | { number })?, image_scale: number?, image_tile: boolean?, outline: number?, outline_color: ColorLike?, glow: number?, glow_color: ColorLike?, transition: number?, }
```

Style of a retained-view node. pad and gap are virtual pixels, as in ui.split. align/justify/wrap switch a row or column to flex layout (see ui.flex).

- `name`: `string?` - A named style from ui.define_style: its fields fill in whatever this table leaves unset.
- `pad`: `number?` - Space between the container's edge and its children, in virtual pixels. Default 0.
- `gap`: `number?` - Space between the children of a row, column or grid, in virtual pixels. Default 0.
- `background`: `ColorLike?` - The text colour (`text`, or its old name `color`) and size: both inherit to child nodes unless they set their own.
- `border`: `ColorLike?`
- `color`: `ColorLike?`
- `text`: `ColorLike?`
- `text_size`: `number?`
- `align`: `("start" | "center" | "end" | "stretch")?` - Cross-axis alignment of a row/column's children: start, center, end or stretch (default). Uses the ui.flex solver.
- `justify`: `("start" | "center" | "end")?` - Main-axis distribution of a row/column's children: start (default), center or end. Uses the ui.flex solver.
- `wrap`: `boolean?` - Wrap a row/column's children onto new lines (default false); with no explicit cross, lines share the cross axis evenly.
- `hover`: `ColorLike?`
- `pressed`: `ColorLike?`
- `radius`: `(number | { number })?`
- `border_width`: `number?`
- `gradient`: `Gradient2d?`
- `shadow`: `BoxShadow?`
- `blur`: `number?`
- `image`: `(Texture | string)?`
- `image_border`: `(number | { number })?`
- `image_scale`: `number?`
- `image_tile`: `boolean?`
- `outline`: `number?`
- `outline_color`: `ColorLike?`
- `glow`: `number?`
- `glow_color`: `ColorLike?`
- `transition`: `number?`

### `UiViewNode` (type)

```luau
type UiViewNode = { kind: "row" | "column" | "grid" | "overlay" | "scroll" | "panel" | "label" | "rich_text" | "button" | "checkbox" | "slider" | "text_field" | "text_area" | "image" | "progress" | "dropdown", id: string?, children: { UiViewNode }?, style: (UiViewStyle | string)?, anchor: UiAnchor?, size: (number | string)?, grow: number?, shrink: number?, basis: (number | string)?, min_size: number?, max_size: number?, cross: number?, columns: { number | string }?, rows: { number | string }?, text: string?, text_key: string?, spans: { UiSpan }?, value: UiViewValue?, label: string?, min: number?, max: number?, text_align: ("left" | "center" | "right")?, text_valign: ("top" | "middle" | "bottom")?, texture: (Texture | string)?, tint: ColorLike?, options: { string }?, visible: boolean?, tooltip: string?, }
```

One node of a retained view. A child of a row or column also takes the flex keys below; a slider's min/max stay its value range.

- `kind`: `"row" | "column" | "grid" | "overlay" | "scroll" | "panel" | "label" | "rich_text" | "button" | "checkbox" | "slider" | "text_field" | "text_area" | "image" | "progress" | "dropdown"`
- `id`: `string?` - A style name (a string) or inline fields, which may carry name = "a style" for the fields they leave unset.
- `children`: `{ UiViewNode }?`
- `style`: `(UiViewStyle | string)?`
- `anchor`: `UiAnchor?`
- `size`: `(number | string)?`
- `grow`: `number?` - Flex key of a child of a row/column: unitless weight of the free main-axis space (default 0). Any flex key switches the container to the ui.flex solver.
- `shrink`: `number?` - Flex key: unitless weight of the overflow the child gives up when space is short (default 1).
- `basis`: `(number | string)?` - Flex key: main-axis size in virtual pixels, or "*" / "2*" for a share weight. Default: inherited from size, else 0.
- `min_size`: `number?` - Flex key: main-axis minimum in virtual pixels (default 0). Not the slider range, which is min/max.
- `max_size`: `number?` - Flex key: main-axis maximum in virtual pixels (default no limit).
- `cross`: `number?` - Flex key: cross-axis size in virtual pixels. Default nil: fill the line.
- `columns`: `{ number | string }?`
- `rows`: `{ number | string }?`
- `text`: `string?`
- `text_key`: `string?`
- `spans`: `{ UiSpan }?`
- `value`: `UiViewValue?`
- `label`: `string?`
- `min`: `number?`
- `max`: `number?`
- `text_align`: `("left" | "center" | "right")?` - where the text of a label sits in its cell
- `text_valign`: `("top" | "middle" | "bottom")?`
- `texture`: `(Texture | string)?` - of an `image`; `tint` also colors a `progress`
- `tint`: `ColorLike?`
- `options`: `{ string }?` - of a `dropdown`, whose value is the number of the chosen one
- `visible`: `boolean?` - false leaves the node out; it keeps its place
- `tooltip`: `string?` - shown next to the mouse that rests on the node

