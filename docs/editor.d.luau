-- Spark Editor - Luau type definitions for editor extensions (`*.editor.luau` files of a project).
-- An extension runs in the editor, not in the game: it has the global `editor` in place of the game API, and from
-- `spark.d.luau` only `vec3`, `Quat`, `Color` and the vector functions. The guide: docs/api/editor-extensions.md.

-- Icons of commands, panels and buttons.
export type EditorIcon =
    "anchor" | "brush" | "bug" | "camera" | "chart" | "check" | "code" | "copy" | "cube" | "eraser" | "eye" | "file"
    | "folder" | "gear" | "globe" | "grid" | "hammer" | "image" | "info" | "layers" | "light" | "link" | "list" | "lock"
    | "magnet" | "map" | "mountains" | "move" | "package" | "palette" | "path" | "plant" | "play" | "plus" | "puzzle"
    | "reload" | "save" | "search" | "sound" | "sparkle" | "table" | "tag" | "trash" | "tree" | "warning" | "water" | "wind"

export type EditorEvent = "selected" | "opened" | "changed" | "saved" | "files" | "play" | "stop"

export type EditorCommandOptions = {
    -- a submenu of the menu "Extensions"
    menu: string?,
    icon: EditorIcon?,
    -- like "Ctrl+Alt+G"; a key the editor itself uses stays with the editor
    key: string?,
}

export type EditorPanelOptions = {
    icon: EditorIcon?,
}

-- An object of the open scene. It stays valid while the object exists (`exists`), also after undo and redo.
declare extern type EditorNode with
    -- the id the scene file keeps
    id: string
    name: string
    -- relative to the parent; `rotation` is in radians as in the game, `get("transform.rotation")` in degrees as in the file
    position: vector
    rotation: vector
    quat: Quat
    scale: vector
    world_position: vector
    visible: boolean
    tags: { string }
    -- setting it keeps the place in the world; nil = the top of the scene
    parent: EditorNode?
    children: { EditorNode }
    -- names of the components it has
    components: { string }
    locked: boolean
    exists: boolean
    -- a field by the path the scene file uses: "light.intensity", "material.color", or a whole component: "body"
    function get(self, path: string): any
    -- texts, colors and tables turn into the type of the field; an unknown path is an error
    function set(self, path: string, value: any): ()
    function has(self, component: string): boolean
    -- with its default values, or with the fields given
    function add(self, component: string, fields: any?): ()
    function remove(self, component: string): ()
    function delete(self): ()
    function duplicate(self): EditorNode
    -- the corners of the box around it and its children, in the world; nothing for an object without a shape
    function bounds(self): (vector?, vector?)
end

export type EditorNodeFilter = {
    component: string?,
    tag: string?,
    -- the whole name
    name: string?,
}

-- Any component by its name, too: `light = { intensity = 3 }`, `body = { mass = 5 }`.
export type EditorNodeOptions = {
    parent: EditorNode?,
    position: vector?,
    rotation: (vector | Quat)?,
    scale: (vector | number)?,
    visible: boolean?,
    tags: { string }?,
    -- "cube", "sphere"..., a model file, or a table like { kind = "box", size = vec3(1, 2, 3) }
    mesh: any?,
    material: any?,
    [string]: any,
}

export type EditorPrefabOptions = {
    parent: EditorNode?,
    position: vector?,
    rotation: (vector | Quat)?,
    scale: (vector | number)?,
    name: string?,
}

export type EditorHit = {
    node: EditorNode,
    point: vector,
    normal: vector,
    distance: number,
}

-- The scene open in the editor. Everything one call of an extension changes is one undo step.
declare extern type EditorScene with
    -- whether a scene is open; everything below is an error without one
    is_open: () -> boolean
    path: () -> string
    -- in the order of the tree
    nodes: (filter: EditorNodeFilter?) -> { EditorNode }
    roots: () -> { EditorNode }
    find: (name: string) -> EditorNode?
    get: (id: string) -> EditorNode?
    selection: () -> { EditorNode }
    select: (nodes: (EditorNode | { EditorNode })?) -> ()
    create: (name: string, options: EditorNodeOptions?) -> EditorNode
    prefab: (path: string, options: EditorPrefabOptions?) -> EditorNode
    delete: (nodes: EditorNode | { EditorNode }) -> ()
    -- the first visible surface; `far` is 10000 when left out
    raycast: (origin: vector, direction: vector, far: number?) -> EditorHit?
    -- a field of the scene's environment: "ambient", "sun.intensity", "fog.far"
    environment: (path: string) -> any
    set_environment: (path: string, value: any) -> ()
    -- names the undo step of what `run` changes; an error that ends the whole call takes everything back
    edit: (label: string, run: () -> any) -> any
end

export type EditorLabelOptions = {
    color: ColorLike?,
    size: number?,
    strong: boolean?,
    mono: boolean?,
}

export type EditorButtonOptions = {
    enabled: boolean?,
    icon: EditorIcon?,
    tip: string?,
    -- the main action of the panel
    primary: boolean?,
    -- as wide as the panel
    wide: boolean?,
}

export type EditorNumberOptions = {
    min: number?,
    max: number?,
    step: number?,
    suffix: string?,
}

export type EditorSliderOptions = {
    step: number?,
    -- finer near the small end
    log: boolean?,
    suffix: string?,
}

export type EditorTextOptions = {
    hint: string?,
    -- more than one makes it a text area
    lines: number?,
}

export type EditorGroupOptions = {
    open: boolean?,
}

-- The widgets of a panel. The function of a panel runs every frame; a widget takes the present value and returns the new one and
-- whether it changed just now.
declare extern type EditorUi with
    -- of the free room, in points
    width: number
    function heading(self, text: string): ()
    function label(self, text: any, opts: EditorLabelOptions?): ()
    -- small and dim, for an explanation
    function note(self, text: string): ()
    function separator(self): ()
    function space(self, points: number?): ()
    -- true in the frame of the click
    function button(self, text: string, opts: EditorButtonOptions?): boolean
    function checkbox(self, label: string, value: boolean): (boolean, boolean)
    function slider(self, label: string, value: number, min: number, max: number, opts: EditorSliderOptions?): (number, boolean)
    function number(self, label: string, value: number, opts: EditorNumberOptions?): (number, boolean)
    function text(self, label: string, value: string, opts: EditorTextOptions?): (string, boolean)
    function choice(self, label: string, value: string?, list: { string }): (string?, boolean)
    -- a file of the project; `ending` is like ".png"
    function file(self, label: string, value: string?, ending: string?): (string?, boolean)
    function color(self, label: string, value: ColorLike): (Color, boolean)
    function vector(self, label: string, value: vector, opts: EditorNumberOptions?): (vector, boolean)
    -- an object of the scene: its button takes the selected one
    function node(self, label: string, value: EditorNode?): (EditorNode?, boolean)
    -- 0 to 1
    function progress(self, part: number, text: string?): ()
    -- a picture of the project; true when it was clicked
    function image(self, path: string, height: number?): boolean
    -- containers: the widgets `draw` makes go inside, through the same `ui`
    function row(self, draw: () -> ()): ()
    function group(self, title: string, draw: () -> (), opts: EditorGroupOptions?): ()
    function scroll(self, height: number, draw: () -> ()): ()
    function grid(self, columns: number, draw: () -> ()): ()
    -- the next row of a grid
    function end_row(self): ()
    function canvas(self, height: number, draw: (canvas: EditorCanvas) -> ()): ()
end

export type EditorShapeOptions = {
    radius: number?,
    -- the width of the line; without it the shape is filled
    outline: number?,
}

export type EditorCanvasTextOptions = {
    color: ColorLike?,
    size: number?,
    center: boolean?,
}

-- A rectangle to draw on: a chart, a map. Coordinates are points from its top left corner.
declare extern type EditorCanvas with
    width: number
    height: number
    -- nil while it is somewhere else
    mouse: vector?
    held: boolean
    clicked: boolean
    function line(self, x1: number, y1: number, x2: number, y2: number, color: ColorLike?, width: number?): ()
    function rect(self, x: number, y: number, w: number, h: number, color: ColorLike?, opts: EditorShapeOptions?): ()
    function circle(self, x: number, y: number, radius: number, color: ColorLike?, opts: EditorShapeOptions?): ()
    function text(self, x: number, y: number, text: string, opts: EditorCanvasTextOptions?): ()
end

export type EditorDrawOptions = {
    color: ColorLike?,
    -- of the lines, in points
    width: number?,
    -- of a point, a text or a handle, in points
    size: number?,
    -- of a path: back to its first point
    closed: boolean?,
    -- of a box
    rotation: (vector | Quat)?,
    -- of a circle: across it
    normal: vector?,
    -- of a handle: it moves only along this line, or only on the plane across `plane`
    axis: vector?,
    plane: vector?,
}

-- Marks over the scene view, in the coordinates of the world. They are drawn anew every frame.
declare extern type EditorDraw with
    function line(self, from: vector, to: vector, opts: EditorDrawOptions?): ()
    function path(self, points: { vector }, opts: EditorDrawOptions?): ()
    function arrow(self, from: vector, to: vector, opts: EditorDrawOptions?): ()
    function box(self, center: vector, size: vector, opts: EditorDrawOptions?): ()
    function circle(self, center: vector, radius: number, opts: EditorDrawOptions?): ()
    function sphere(self, center: vector, radius: number, opts: EditorDrawOptions?): ()
    function point(self, at: vector, opts: EditorDrawOptions?): ()
    function text(self, at: vector, text: string, opts: EditorDrawOptions?): ()
    -- a point to drag with the mouse: returns where it is now and whether it is held. `id` tells handles apart.
    function handle(self, id: string, at: vector, opts: EditorDrawOptions?): (vector, boolean)
end

declare editor: {
    -- "en" or "ru"
    language: string,
    -- the path of this extension in the project
    file: string,
    -- values kept between runs of the editor, on this computer only: numbers, texts, switches, vectors, colors and tables of them
    settings: { [string]: any },
    scene: EditorScene,

    -- an entry of the menu "Extensions" and of the command palette
    command: (name: string, run: () -> (), opts: EditorCommandOptions?) -> (),
    -- a tab to place like any other; `draw` runs every frame while it is seen
    panel: (title: string, draw: (ui: EditorUi) -> (), opts: EditorPanelOptions?) -> (),
    -- a section of the inspector for objects with the component; nil = for every object
    inspector: (title: string, component: string?, draw: (ui: EditorUi, node: EditorNode, nodes: { EditorNode }) -> ()) -> (),
    -- marks and handles in the scene view
    gizmo: (draw: (draw: EditorDraw) -> ()) -> (),
    -- "selected" gets the nodes, "opened" and "saved" the path, "files" the paths that changed on disk
    on: (event: EditorEvent, run: (...any) -> ()) -> (),
    -- 0.05 seconds or more
    every: (seconds: number, run: () -> ()) -> (),
    toast: (text: string, kind: ("info" | "success" | "warning" | "error")?) -> (),

    playing: () -> boolean,
    play: () -> (),
    stop: () -> (),
    -- the scene and all open files
    save: () -> (),
    open: (path: string, line: number?) -> (),

    -- paths are from the project folder; nothing outside it can be reached
    files: (ending: string?, folder: string?) -> { string },
    exists: (path: string) -> boolean,
    read: (path: string) -> string,
    -- makes the folders too
    write: (path: string, text: string) -> (),
}
