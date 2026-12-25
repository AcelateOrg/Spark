# UI widgets

> Immediate-mode widgets, text editing, tabs, modals, lists, tables and jobs.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## UI widgets (ui)

Immediate-mode widgets on the UI layer, in the same virtual pixels as `draw` (top-left origin). Call them every
frame from `render()` (or `update()`); they draw themselves and return the result right away. Interactive widgets take
an **id** first: any string or integer that stays the same every frame (a click is a press and a release in
different frames).

```lua
local volume, music = 0.5, true
function render()
    ui.panel(10, 10, 240, 150)
    if ui.button("play", 20, 20, 220, 36, "Play") then start_game() end
    volume = ui.slider("volume", 20, 70, 220, 16, volume, 0, 1)
    music = ui.checkbox("music", 20, 100, 20, music)
    ui.label(50, 102, "Music")
    ui.progress(20, 135, 220, 10, hp / max_hp, "#e04040")
end
function update(dt)
    if input.mouse_pressed("left") and not ui.hovered() then shoot() end   -- clicks on the UI don't shoot
end
```

- `ui.button(id, x, y, w, h, text)` -> true on the frame it is clicked (pressed and released over it)
- `ui.slider(id, x, y, w, h, value, min = 0, max = 1)` -> the value (changed while dragged)
- `ui.checkbox(id, x, y, size, checked)` -> the state (flipped when clicked)
- `ui.panel(x, y, w, h, color?, border_color?)` -> true when the mouse is over it
- `ui.label(x, y, text, size = 16, color = white)` - text, top-left at x, y
- `ui.image(x, y, w, h, texture)` - Texture or image path, stretched over the rect
- `ui.progress(x, y, w, h, t, color?)` - bar filled to t (0..1)
- `name, done = ui.text_field(id, x, y, w, h, name, { hint = "Name", max = 20 })` - one line of text; click to type,
  `done` is true on the frame Enter is pressed. Escape leaves it. While `ui.focused()` the game should ignore its own keys.
- `ui.scroll(id, x, y, w, h, content_height, function(top) ... end)` - draws what the function draws, cut to the rectangle;
  place things from `top` down, the wheel scrolls
- `ui.split(x, y, w, h, "column" | "row", { 40, "*", "2*" }, gap = 0)` -> cells `{ x, y, w, h }`: pixels, or shares of the rest
- Flex rows and columns (grow, shrink, basis, gap, padding, alignment, wrapping): see [UI layout](ui-layout.md#ui-layout-uiflex).
- `ui.navigation(true)`: arrows, Tab, d-pad and left stick move the focus between buttons, checkboxes, sliders and text
  fields; Enter / pad A presses it, Shift + left / right moves a slider. `ui.focus(id)` sets it, `ui.focused(id?)` asks. Off by default.
- `ui.hovered()` -> true when the mouse is over UI drawn this or the previous frame
- Widgets never change `draw.layer` or the draw transform. Only the left mouse button interacts.

### Moving, dragging, hints

```lua
local slots = { "sword", "apple", nil, nil }
function render()
    for i = 1, 4 do
        local x = 20 + (i - 1) * 70
        local lit = ui.animate(`slot {i}`, if ui.dragging() then 1 else 0, 0.2)   -- goes there smoothly
        draw.rect(x, 20, 64, 64, Color.rgb(0.1, 0.1 + lit * 0.1, 0.2), { radius = 8 })
        local dropped = ui.drop(`to {i}`, x, 20, 64, 64)
        if dropped then slots[dropped], slots[i] = slots[i], slots[dropped] end
        local item = slots[i]
        if item then
            ui.label(x + 8, 40, item)
            ui.drag(`from {i}`, x, 20, 64, 64, i, function(px, py) ui.label(px + 8, py + 20, item) end)
            ui.tooltip(x, 20, 64, 64, `A {item}`)
        end
    end
end
```

- `ui.drag(id, x, y, w, h, payload, preview?)` -> `"click"`, `"start"`, `"drag"`, `"drop"` or nil. With `ui.navigation(true)` the accept
  button picks up and puts down. Escape and `ui.cancel_drag()` let go.
- `ui.drop(id, x, y, w, h, accepts?)` -> what was dropped, what hangs over it. `ui.dragging()` -> the payload in the air.

### Interfaces in files

A `*.ui.toml` file holds the tree of `ui.mount` and its styles. Spark Editor opens it as a picture: elements are added, moved and styled
with the mouse, drawn by the game's own code.

```toml
# hud.ui.toml
size = [1280, 720]

[styles.card]
background = "#141824d0"
radius = 12
blur = 12

[root]
kind = "overlay"

[[root.children]]
kind = "label"
id = "score"
text = "0"
text_align = "center"
text_valign = "middle"
style = { name = "card", text_size = 28 }
anchor = { x0 = 0.5, y0 = 0, x1 = 0.5, y1 = 0, left = -80, right = -80, top = 16, bottom = -64 }
```

```text
ui.mount("hud", "hud.ui.toml")
ui.view_set("hud", "score", { text = tostring(score), visible = playing })
for _, e in ui.view("hud", 0, 0, screen.width, screen.height) do print(e.id, e.kind, e.value) end
```

`anchor` holds an element to parts of its parent: `x0 y0 x1 y1` are fractions of it, `left top right bottom` pixels inwards from there. A
file that is saved while the game runs shows at once; what the player entered stays.

### An interface in the world

```lua
local target = Texture.target(512, 320)
local monitor, on = nil, false
function start()
    monitor = spawn(Mesh.quad(1.6, 1), Material.texture(target):with_unlit(), { position = vec3(0, 1.5, 0) })
    camera.position = vec3(0, 1.5, 2)
    camera:look_at(monitor.position)
end
function render()
    ui.surface(target, { object = monitor, reach = 4 }, function()
        if ui.button("lamp", 156, 130, 200, 60, if on then "Off" else "On") then on = not on end
    end)
end
```

The widgets work through the mouse, or through the middle of the view while the mouse is locked. Something in the way or a menu over
the world stops it. `screen.width`, `screen.height` and `screen.mouse()` inside are those of the surface.

### Named styles

A node's `style` is a style name or a table of fields, and `ui.define_style` names a set of fields once so a node or a
whole `ui.with_style` block uses them instead of repeating them. `extends` starts from another named style.

```lua
ui.define_style("menu", { background = "#1e2430", text = "#e6edf2", text_size = 18, pad = 10, gap = 6 })
ui.define_style("primary", { extends = "menu", background = "#2f6fdb", text = "#ffffff" })
ui.mount("menu", { kind = "column", style = "menu", children = {
    { kind = "label", text = "Options" },
    { kind = "button", id = "go", style = { name = "primary", pad = 6 }, text = "Go" },
} })
```

A field resolves lowest first: (1) the theme from `ui.theme`, (2) the named style chain, `extends` root first and the
style itself last, (3) what the parent node hands down - text colour and text size only, (4) the node's own inline
fields or the scope `ui.push_style` / `ui.with_style` opened. `pad` and `gap` are per-node layout values and are never
inherited. `ui.style(name)` returns the resolved fields (colours as `"#rrggbbaa"`), `ui.style_fields(name)` only the ones
the chain sets, `ui.styles()` the sorted names. An unknown name is the coded error `ui.style.unknown_style` naming the
styles that do exist; `ui.mount` raises it while the tree is mounted, so a typo never draws.

Looks of a style: `hover`, `pressed`, `radius`, `border_width`, `gradient`, `shadow`, `blur`, `image` with `image_border` (a frame picture),
`outline`, `glow` of the text, and `transition`: the seconds a change of color takes. `ui.theme({ radius = 6, transition = 0.12 })` does it for
every widget.

### Focus order

Enable `ui.navigation(true)` for focus navigation. With `ui.initial_focus(true)`, focus starts at the first eligible
widget in drawing order. `ui.focus_skip(id)` leaves a widget out of that order, and `ui.focus_first()` jumps to its start. A direction key
picks the nearest widget ahead along that axis, counting sideways distance three times, and ties by drawing order; with
nothing ahead it wraps to the farthest widget behind, nearest sideways first. Tab and Shift + Tab walk drawing order and
wrap. The d-pad and a left-stick push are the same steps as the arrow keys, and the stick moves once per push.

## Application widgets, text editing and jobs

`ui.tabs`, `ui.dropdown`, `ui.modal`, `ui.confirm`, `ui.list` (virtual: only the visible rows are drawn), `ui.table` and `ui.tree` are
written in Luau on top of `ui.button` / `ui.scroll` / `ui.split` (source: `crates/spark-script/src/ui_widgets.luau`). Call them every
frame and keep the value they return. Draw a modal or dropdown after the controls it covers. While open, it receives UI
pointer and keyboard input ahead of the background controls.
`ui.grid(x, y, w, h, columns, rows, column_gap?, row_gap?)` returns cells indexed by row and column. Use numbers for
fixed sizes and `"*"` or `"2*"` for shares of available space. `ui.theme(options)` sets widget colors and button text size.
Pass no options to restore the default theme. Dropdown placeholders, modal close labels and confirmation labels can use `tr`.

`ui.text_field` selects with Shift+arrows / Home / End or the mouse. Ctrl+Left / Right move by word, and Ctrl+Backspace /
Delete remove a word. Command also works on macOS.
Ctrl+A selects all. Windowed games use the system text clipboard on copy, cut and paste when available. `clipboard.get()`
returns the engine's last copied or pasted text. `clipboard.set(text)` sets it and publishes it to the system clipboard in the
windowed runner. Headless runs keep the clipboard in memory. An active IME composition is underlined at the caret and becomes
field text when committed. `jobs.read_text(path)` reads a UTF-8 game file (up to 16 MiB) on a worker thread.

`ui.text_area` edits multiple lines with the same selection, paste and IME behavior. Enter inserts a line break and Ctrl+Enter
submits. Unicode text shapes with font fallback and bidirectional layout; ship fonts that cover the languages used in the app.
`ui.rich_text` draws a line of colored spans. Button captions, text controls and sliders appear in the system accessibility
tree. Use `ui.describe(id, label)` to give controls a localized screen reader label. A primary touch can operate pointer-based
widgets. `ui.navigation(true)` enables arrows, Tab, and gamepad navigation.

**Retained views.** Mount a tree once with `ui.mount(id, root)` and draw it from `render()` with `ui.view(id, x, y, w, h)`.
The view owns its control values and returns a list of click, change and submit events. `ui.view_value` reads or changes a
specific node value. Nodes can use rows, columns, grids, anchored overlays and scrolling containers. Call `ui.unmount(id)`
when the tree is no longer needed. Retained trees and immediate widgets can share a frame.

```lua
ui.mount("settings", {
    kind = "row", style = { gap = 8 }, children = {
        { kind = "label", text = "Volume", size = 96 },
        { kind = "slider", id = "volume", value = 0.7, min = 0, max = 1 },
    },
})
-- In render:
for _, event in ui.view("settings", 16, 16, 360, 42) do
    print(event.id, event.value)
end
```

**Application services.** These calls return a `Loading` handle. Check `ready` and `failed` before calling `:get()`.

- `jobs.compute(source, input?, options?)` runs a Luau chunk in a fresh VM on another core. The chunk receives plain data as
  `...` and returns plain data (up to 16 MiB each way). It shares no game globals. It may run for 0.25 s and use 16 MiB of
  memory; `{ time_limit = 5, memory_limit = 128 }` raises that, up to 60 s and 512 MiB. Start several jobs to use several
  cores: there is one worker per core, less the one that draws the game.
- `http.get(url)`, `http.post(url, body)` and `http.request({ url, method, headers, body, timeout })` talk to the hosts in `http_hosts`
  of `game.toml`; the answer is `{ status, ok, headers, text, json }`. A table as the body goes out as JSON. The rules of
  `jobs.fetch` hold, with up to 16 MiB each way and 120 seconds. While a game is made, `"localhost:8080"` in the list allows a
  server on this computer without TLS.
- `http.socket("wss://...")` opens a WebSocket: `socket:send(text_or_table_or_buffer)`, `for message in socket:messages() do ... end`,
  `socket.state`, `socket.error`, `socket:close()`.
- `jobs.fetch(url)` gets UTF-8 from an HTTPS host declared in `http_hosts` in `game.toml`, returning `{ status, text }`.
  It uses port 443, public DNS addresses, TLS verification, a 1 MiB body limit and a ten-second request budget.
- `storage.read_text(name)`, `storage.write_text(name, text)`, `storage.list()` and `storage.remove(name)` use the game's
  private save directory. Names are case-insensitive ASCII letters, numbers, underscores and hyphens. The quota is
  1 MiB per file, 32 MiB total and 256 files.
- `dialogs.open_text(title?)` opens a native picker after an input action and returns `{ name, text }` or nil on dismissal.
  `dialogs.save_text(text, title?)` lets the user choose a destination. Both limit text to 1 MiB.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

### `ui` (table)

```luau
ui.theme(options: UiTheme?)
ui.define_style(name: string, fields: UiStyleFields)
ui.style(name: string) -> { name: string, background: string, border: string, text: string, text_size: number, pad: number, gap: number }
ui.define_styles(styles: { [string]: UiStyleFields })
ui.style_fields(name: string) -> UiStyleFields
ui.styles() -> { string }
ui.push_style(name: string?, fields: UiStyleFields?)
ui.pop_style() -> boolean
ui.with_style(name: string, draw: () -> ())
ui.mount(id: WidgetId, root: UiViewNode | string)
ui.load(path: string) -> UiViewNode
ui.unmount(id: WidgetId)
ui.view(id: WidgetId, x: number, y: number, w: number, h: number) -> { UiViewEvent }
ui.view_value(id: WidgetId, node: string, value: UiViewValue?) -> UiViewValue?
ui.view_set(id: WidgetId, node: string, fields: UiViewChange)
ui.view_rect(id: WidgetId, node: string) -> UiRect?
ui.animate: ((id: WidgetId, target: number, seconds: number?) -> number) & ((id: WidgetId, target: ColorLike, seconds: number?) -> Color)
ui.surface(texture: Texture | GameWindow, options: UiSurfaceOptions?, body: () -> ()) -> boolean
ui.drag(id: WidgetId, x: number, y: number, w: number, h: number, payload: any, preview: ((x: number, y: number, payload: any) -> ())?) -> ("click" | "start" | "drag" | "drop")?
ui.drop(id: WidgetId, x: number, y: number, w: number, h: number, accepts: ((payload: any) -> boolean)?) -> (any, any)
ui.dragging() -> any
ui.cancel_drag()
ui.tooltip(x: number, y: number, w: number, h: number, text: string, delay: number?) -> boolean
ui.anchor(x: number, y: number, w: number, h: number, left: number, top: number, right: number, bottom: number, offsets: UiAnchor?) -> UiRect
ui.describe(id: WidgetId, label: string)
ui.button(id: WidgetId, x: number, y: number, w: number, h: number, text: string) -> boolean
ui.slider(id: WidgetId, x: number, y: number, w: number, h: number, value: number, min: number?, max: number?) -> number
ui.checkbox(id: WidgetId, x: number, y: number, size: number, checked: boolean) -> boolean
ui.panel(x: number, y: number, w: number, h: number, color: ColorLike?, border: ColorLike?) -> boolean
ui.label(x: number, y: number, text: string, size: number?, color: ColorLike?)
ui.measure(text: string, size: number?) -> (number, number)
ui.rich_text(x: number, y: number, spans: { UiSpan }, size: number?) -> number
ui.image(x: number, y: number, w: number, h: number, texture: Texture | string, tint: ColorLike?)
ui.progress(x: number, y: number, w: number, h: number, t: number, color: ColorLike?)
ui.text_field(id: WidgetId, x: number, y: number, w: number, h: number, text: string, opts: { hint: string?, max: number? }?) -> (string, boolean)
ui.text_area(id: WidgetId, x: number, y: number, w: number, h: number, text: string, opts: { hint: string?, max: number? }?) -> (string, boolean)
ui.scroll(id: WidgetId, x: number, y: number, w: number, h: number, content_height: number, body: (top: number) -> ())
ui.split(x: number, y: number, w: number, h: number, direction: "row" | "column", sizes: { number | string }, gap: number?) -> { UiRect }
ui.flex(x: number, y: number, w: number, h: number, options: UiFlexOptions) -> { UiRect }
ui.grid(x: number, y: number, w: number, h: number, columns: { number | string }, rows: { number | string }, column_gap: number?, row_gap: number?) -> { { UiRect } }
ui.tabs(id: WidgetId, x: number, y: number, w: number, h: number, names: { string }, selected: number, accent: ColorLike?) -> number
ui.dropdown(id: WidgetId, x: number, y: number, w: number, h: number, options: { string }, selected: number?, placeholder: string?) -> number?
ui.modal(id: WidgetId, w: number, h: number, title: string, body: (x: number, y: number, w: number, h: number) -> (), close_text: string?) -> boolean
ui.confirm(id: WidgetId, title: string, message: string, ok_text: string?, cancel_text: string?) -> ("ok" | "cancel")?
ui.list(id: WidgetId, x: number, y: number, w: number, h: number, count: number, row_height: number, row: (index: number, y: number, w: number) -> ()) -> number
ui.table(id: WidgetId, x: number, y: number, w: number, h: number, columns: { { title: string, width: (number | string)?, color: ColorLike? } }, count: number, row_height: number, cell: (row: number, column: number, x: number, y: number, w: number, h: number) -> ()) -> number
ui.tree(id: WidgetId, x: number, y: number, w: number, row_height: number, nodes: { { label: string, id: string?, children: { any }? } }) -> (string?, number)
ui.navigation(on: boolean?) -> boolean
ui.focus(id: WidgetId?)
ui.focused(id: WidgetId?) -> boolean
ui.initial_focus(on: boolean?) -> boolean
ui.focus_skip(id: WidgetId, skip: boolean?)
ui.focus_first() -> boolean
ui.hovered() -> boolean
```

- `theme`: sets widget colors and label size; omitted fields use defaults, no argument restores the default theme
- `define_style`: defines (or redefines) a named style; extends names a style whose fields it starts from
- `style`: the named style resolved over the theme: every field filled in, colours as "#rrggbbaa"
- `define_styles`: defines several styles by name; one may extend another of them
- `style_fields`: only the fields the style and the styles it extends actually set
- `styles`: every defined style name, sorted
- `push_style`: pushes a named style and/or inline fields as the active style; an unknown name is an error
- `pop_style`: pops the innermost pushed style; true when there was one
- `with_style`: calls draw with the named style pushed, and pops it even when draw raises
- `mount`: mounts a copy of the widget tree and owns its control values across frames a path of a `*.ui.toml` file mounts that file; while the game is made, a saved change shows at once
- `load`: defines the styles of a `*.ui.toml` file and returns its tree
- `view`: draws a mounted tree and returns control events in drawing order
- `view_set`: changes a mounted node: its text, picture, options, whether it is there
- `view_rect`: where a node was drawn last; nil when it was not
- `animate`: a number or a color on its way to `target`, which it reaches in `seconds` (default 0.15); call it every frame
- `surface`: draws an interface into a Texture.target or a window of window:open; true while the player points at it
- `drag`: something to pick up and carry; preview(x, y, payload) draws the copy under the mouse. "drop" on the frame it is let go
- `drop`: a place to drop things on: what was dropped here this frame, and what hangs over it now
- `dragging`: what is being carried
- `tooltip`: a hint next to the mouse that rests on the rectangle for `delay` seconds (default 0.4); true while it is shown
- `describe`: assigns a screen reader label to a widget just drawn this frame
- `text_field`: the text (changed by typing), and true on the frame Enter was pressed in it
- `text_area`: Enter inserts a line break and Ctrl+Enter submits
- `scroll`: calls `body(top)` with the y where the content starts; what sticks out is cut off, the wheel scrolls
- `split`: cells of a rectangle: pixels, or "*" / "2*" for shares of the rest
- `flex`: flex layout of one row or column: one rect per item, in order (see UiFlexOptions)
- `grid`: grid[row][column]; sizes are pixels or shares, as in ui.split
- `tabs`: a row of tab buttons; returns the number of the selected tab (1-based)
- `dropdown`: a button that opens a list of options below it; returns the number of the selected option
- `modal`: a dialog over a dimmed backdrop; body(x, y, w, h) draws the content; true on the frame it is closed (Close or Escape)
- `confirm`: a yes/no dialog on ui.modal; returns "ok" or "cancel" (Close, Escape) on the frame it is answered, nil while it is open
- `list`: a scrolling list of rows of one height; row(index, y, width) is called only for visible rows (1-based); returns how many it drew
- `table`: a table with a header and a virtual list of rows; columns width is pixels or "*" / "2*"; cell(row, column, x, y, w, h) draws a cell; returns how many rows it drew
- `tree`: nodes { label, id?, children? } one row each; "+" / "-" open nodes; returns the path of the node clicked this frame ("/Root/Child") and the height used
- `navigation`: arrows, Tab and gamepad move the focus; Enter / A presses the focused widget
- `initial_focus`: starts the focus order at the first focusable widget that is not skipped (true), or leaves it free (false)
- `focus_skip`: keeps a widget out of the focus order (default true)
- `focus_first`: moves the focus to the first focusable widget; false when there is none

### `jobs` (table)

Background jobs: the work runs on a worker thread, the frame only collects the result (one worker per CPU core less one, at least 4).

```luau
jobs.read_text(path: string) -> Loading
jobs.compute(source: string, input: any?, options: { time_limit: number?, memory_limit: number? }?) -> Loading
jobs.fetch(url: string) -> Loading
```

- `read_text`: a UTF-8 text file of the game (at most 16 MiB); handle:get() is its text
- `compute`: runs a Luau chunk in a fresh bounded VM on another core; the chunk receives input as ... and returns plain data. time_limit in seconds (default 0.25, up to 60), memory_limit in MiB (default 16, up to 512)
- `fetch`: UTF-8 HTTPS GET from a hostname in game.toml http_hosts; get() returns { status, text }

### `http` (table)

Requests to the hosts in `http_hosts` of game.toml, on worker threads. get() of the handle returns
{ status, ok, headers, text, json }: `ok` is true for 200..299, `json` the parsed body of a JSON answer.

```luau
http.get(url: string, opts: HttpOptions?) -> Loading
http.post(url: string, body: (string | buffer | { [any]: any })?, opts: HttpOptions?) -> Loading
http.request(request: HttpRequest) -> Loading
http.socket(url: string, opts: { headers: { [string]: string }? }?) -> Socket
```

- `socket`: a WebSocket (wss://); at most 16 are open at a time

### `HttpOptions` (type)

```luau
type HttpOptions = { headers: { [string]: string }?, timeout: number?, }
```

- `headers`: `{ [string]: string }?`
- `timeout`: `number?` - in seconds, 0.1..120 (default 10)

### `HttpRequest` (type)

```luau
type HttpRequest = { url: string, method: ("GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE")?, headers: { [string]: string }?, body: (string | buffer | { [any]: any })?, timeout: number?, }
```

- `url`: `string`
- `method`: `("GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE")?`
- `headers`: `{ [string]: string }?`
- `body`: `(string | buffer | { [any]: any })?` - a string goes out as it is, a table as JSON, a buffer as bytes
- `timeout`: `number?`

### `Socket` (class)

A WebSocket from http.socket. What is sent before it is open waits.

```luau
socket.state: "connecting" | "open" | "closed"
socket.error: string?
socket:send(message: string | buffer | { [any]: any }) -> boolean
socket:receive() -> (string | buffer)?
socket:messages() -> () -> (string | buffer)?
socket:close()
```

- `error`: why it closed, when that was not on purpose
- `send`: a string goes out as text, a table as JSON, a buffer as bytes; false when the socket is closed
- `receive`: the next message that came in, or nil; a text is a string, bytes are a buffer
- `messages`: for message in socket:messages() do ... end: everything that came in since

### `dialogs` (table)

```luau
dialogs.open_text(title: string?) -> Loading
dialogs.save_text(text: string, title: string?) -> Loading
```

### `clipboard` (table)

The text copied by Ctrl+C / Ctrl+X in a text field (inside the engine: the operating system clipboard is not connected).

```luau
clipboard.get() -> string
clipboard.set(text: string)
```

### `Align` (type)

```luau
type Align = "top_left" | "top" | "top_right" | "left" | "center" | "right" | "bottom_left" | "bottom" | "bottom_right"
```

### `WidgetId` (type)

```luau
type WidgetId = string | number
```

### `UiRect` (type)

```luau
type UiRect = { x: number, y: number, w: number, h: number }
```

- `x`: `number`
- `y`: `number`
- `w`: `number`
- `h`: `number`

### `UiSpan` (type)

```luau
type UiSpan = { text: string?, text_key: string?, color: ColorLike? }
```

- `text`: `string?`
- `text_key`: `string?`
- `color`: `ColorLike?`

### `UiAnchor` (type)

```luau
type UiAnchor = { x0: number?, y0: number?, x1: number?, y1: number?, left: number?, top: number?, right: number?, bottom: number? }
```

- `x0`: `number?`
- `y0`: `number?`
- `x1`: `number?`
- `y1`: `number?`
- `left`: `number?`
- `top`: `number?`
- `right`: `number?`
- `bottom`: `number?`

### `UiViewValue` (type)

```luau
type UiViewValue = string | number | boolean
```

### `UiViewEvent` (type)

```luau
type UiViewEvent = { id: string, kind: "click" | "change" | "submit", value: UiViewValue }
```

- `id`: `string`
- `kind`: `"click" | "change" | "submit"`
- `value`: `UiViewValue`

### `UiTheme` (type)

```luau
type UiTheme = { panel: ColorLike?, widget: ColorLike?, widget_hover: ColorLike?, widget_pressed: ColorLike?, border: ColorLike?, track: ColorLike?, fill: ColorLike?, fill_hover: ColorLike?, check: ColorLike?, text: ColorLike?, focus: ColorLike?, button_text_size: number?, radius: number?, transition: number?, }
```

- `panel`: `ColorLike?`
- `widget`: `ColorLike?`
- `widget_hover`: `ColorLike?`
- `widget_pressed`: `ColorLike?`
- `border`: `ColorLike?`
- `track`: `ColorLike?`
- `fill`: `ColorLike?`
- `fill_hover`: `ColorLike?`
- `check`: `ColorLike?`
- `text`: `ColorLike?`
- `focus`: `ColorLike?`
- `button_text_size`: `number?`
- `radius`: `number?` - corner radius of the widgets, and seconds their colors take to change
- `transition`: `number?`

### `UiStyleFields` (type)

```luau
type UiStyleFields = { extends: string?, background: ColorLike?, border: ColorLike?, text: ColorLike?, text_size: number?, pad: number?, gap: number?, hover: ColorLike?, pressed: ColorLike?, radius: (number | { number })?, border_width: number?, gradient: Gradient2d?, shadow: BoxShadow?, blur: number?, image: (Texture | string)?, image_border: (number | { number })?, image_scale: number?, image_tile: boolean?, outline: number?, outline_color: ColorLike?, glow: number?, glow_color: ColorLike?, transition: number?, }
```

What a style can say; see ui.define_style. Colors, border and corners of a style with `transition` change over that many seconds.

- `extends`: `string?`
- `background`: `ColorLike?`
- `border`: `ColorLike?`
- `text`: `ColorLike?`
- `text_size`: `number?`
- `pad`: `number?`
- `gap`: `number?`
- `hover`: `ColorLike?` - background under the mouse and while pressed
- `pressed`: `ColorLike?`
- `radius`: `(number | { number })?`
- `border_width`: `number?`
- `gradient`: `Gradient2d?`
- `shadow`: `BoxShadow?`
- `blur`: `number?`
- `image`: `(Texture | string)?` - a frame picture instead of the plain box, tinted by the background (see draw.nine)
- `image_border`: `(number | { number })?`
- `image_scale`: `number?`
- `image_tile`: `boolean?`
- `outline`: `number?` - outline and glow of the text
- `outline_color`: `ColorLike?`
- `glow`: `number?`
- `glow_color`: `ColorLike?`
- `transition`: `number?`

### `UiViewChange` (type)

```luau
type UiViewChange = { text: string?, text_key: string?, value: UiViewValue?, visible: boolean?, texture: (Texture | string)?, tint: ColorLike?, spans: { UiSpan }?, options: { string }?, tooltip: string?, }
```

What ui.view_set changes.

- `text`: `string?`
- `text_key`: `string?`
- `value`: `UiViewValue?`
- `visible`: `boolean?`
- `texture`: `(Texture | string)?`
- `tint`: `ColorLike?`
- `spans`: `{ UiSpan }?`
- `options`: `{ string }?`
- `tooltip`: `string?`

### `UiSurfaceOptions` (type)

```luau
type UiSurfaceOptions = { width: number?, height: number?, background: ColorLike?, object: Object?, reach: number?, }
```

- `width`: `number?` - size of the screen the function draws on, in its own pixels; default that of the texture, or of the window in logical pixels
- `height`: `number?`
- `background`: `ColorLike?`
- `object`: `Object?` - the object that shows the texture: the player points at it with the mouse, or with the middle of the view while the mouse is locked
- `reach`: `number?` - from how far, in metres (default 3)

