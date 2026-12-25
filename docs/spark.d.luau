-- Spark Engine - Luau type definitions for luau-lsp (autocomplete + type checking in VS Code / Zed / Neovim).
-- Generated for the API in docs/SPARK_API.md. Do not edit inside a game:
-- `spark docs .` overwrites it with the version that matches the engine.
--
-- VS Code: install "Luau Language Server" (JohnnyMorganz.luau-lsp); `spark new` writes .vscode/settings.json:
--   "luau-lsp.types.definitionFiles": ["docs/spark.d.luau"], "luau-lsp.platform.type": "standard"
-- Runtime check without an editor: `spark check .` (add --json for a machine-readable report).

-- ===================================================================== shared types

-- Keys accepted by input.down / pressed / released / repeated and sent by key_pressed / key_released
-- (physical US-layout positions). Aliases: shift ctrl alt super esc return - = [ ] \ ; ' , . / ` del ins pgup pgdn ...
export type Key =
    "a" | "b" | "c" | "d" | "e" | "f" | "g" | "h" | "i" | "j" | "k" | "l" | "m"
    | "n" | "o" | "p" | "q" | "r" | "s" | "t" | "u" | "v" | "w" | "x" | "y" | "z"
    | "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"
    | "space" | "enter" | "escape" | "tab" | "backspace" | "left" | "right" | "up" | "down"
    | "lshift" | "rshift" | "lctrl" | "rctrl" | "lalt" | "ralt" | "lsuper" | "rsuper"
    | "shift" | "ctrl" | "control" | "alt" | "super" | "meta" | "cmd" | "win" | "esc" | "return"
    | "f1" | "f2" | "f3" | "f4" | "f5" | "f6" | "f7" | "f8" | "f9" | "f10" | "f11" | "f12"
    | "f13" | "f14" | "f15" | "f16" | "f17" | "f18" | "f19" | "f20" | "f21" | "f22" | "f23" | "f24"
    | "minus" | "equal" | "bracketleft" | "bracketright" | "backslash" | "semicolon" | "quote"
    | "comma" | "period" | "slash" | "backquote"
    | "-" | "=" | "[" | "]" | "\\" | ";" | "'" | "," | "." | "/" | "`"
    | "insert" | "delete" | "home" | "end" | "pageup" | "pagedown" | "del" | "ins" | "pgup" | "pgdn"
    | "capslock" | "numlock" | "scrolllock" | "printscreen" | "pause" | "menu"
    | "numpad0" | "numpad1" | "numpad2" | "numpad3" | "numpad4" | "numpad5" | "numpad6" | "numpad7" | "numpad8" | "numpad9"
    | "numpad_add" | "numpad_subtract" | "numpad_multiply" | "numpad_divide" | "numpad_decimal"

-- Render layers: one number 1 to 32, a list of them, "all" or "none".
export type Layers = number | { number } | "all" | "none"
export type MouseButton = "left" | "right" | "middle" | "back" | "forward"

export type PadButton =
    "a" | "b" | "x" | "y" | "lb" | "rb" | "lt" | "rt" | "back" | "start" | "lstick" | "rstick"
    | "up" | "down" | "left" | "right"

export type PadAxis = "left_x" | "left_y" | "right_x" | "right_y" | "lt" | "rt"

-- "red", "#ff8800", "#f80", "#rrggbbaa", 0xff8800, Color.rgb(...), vec3(r, g, b) or {r, g, b}
export type ColorLike = string | number | Color | vector | { number }

export type Ease =
    "linear" | "in" | "out" | "in_out" | "smooth" | "in_quad" | "out_quad" | "in_out_quad"
    | "in_cubic" | "out_cubic" | "in_out_cubic" | "in_sine" | "out_sine" | "in_out_sine"
    | "in_expo" | "out_expo" | "in_back" | "out_back" | "out_elastic" | "in_bounce" | "out_bounce"

export type Align =
    "top_left" | "top" | "top_right" | "left" | "center" | "right" | "bottom_left" | "bottom" | "bottom_right"

export type BodyType = "dynamic" | "static" | "kinematic"

export type BlendMode = "auto" | "opaque" | "alpha" | "additive"

-- @generated components begin
export type ColliderPart = {
    -- Primitive shape of this part. `auto` and `convex` are a ball of radius 0.5, independent of the object's mesh.
    -- Default "box".
    shape: ("auto" | "box" | "sphere" | "capsule" | "cylinder" | "convex")?,
    -- Full size (width, height, depth).
    -- Default vec3(1, 1, 1).
    -- Used by "box".
    size: (number | vector)?,
    -- Radius.
    -- Greater than 0. Default 0.5.
    -- Used by "sphere", "capsule", "cylinder".
    radius: number?,
    -- "capsule": Total height including the caps. Greater than 0. Default 2.
    -- "cylinder": Height. Greater than 0. Default 1.
    height: number?,
    -- Most pieces; 1 = one hull around everything.
    -- Range 1 to 64. Default 16.
    -- Used by "convex".
    pieces: number?,
    -- Offset from the body origin before the object's scale is applied.
    -- Unit: m. Default vec3(0, 0, 0).
    position: vector?,
    -- Local pitch, yaw and roll relative to the body. Scene files use degrees; Luau uses radians.
    rotation: vector?,
}

export type BodySpec = {
    -- How the body moves.
    -- Default "dynamic".
    type: BodyType?,
    -- Collision shape in the object's local space.
    -- Default "auto".
    shape: ("auto" | "box" | "sphere" | "capsule" | "cylinder" | "convex")?,
    -- Full size (width, height, depth).
    -- Default vec3(1, 1, 1).
    -- Used by "box".
    size: (number | vector)?,
    -- Radius.
    -- Greater than 0. Default 0.5.
    -- Used by "sphere", "capsule", "cylinder".
    radius: number?,
    -- "capsule": Total height including the caps. Greater than 0. Default 2.
    -- "cylinder": Height. Greater than 0. Default 1.
    height: number?,
    -- Most pieces; 1 = one hull around everything.
    -- Range 1 to 64. Default 16.
    -- Used by "convex".
    pieces: number?,
    -- A nonempty list replaces `shape` with one compound collider. Parts share the body's material, layer and sensor flag.
    colliders: { ColliderPart }?,
    -- Explicit mass in kg. Assigning `nil` lets the physics engine compute it from the volume (density 1).
    -- Greater than 0.
    mass: number?,
    -- Surface friction (0 = ice).
    -- At least 0. Default 0.5.
    friction: number?,
    -- 0 = no bounce, 1 = perfectly elastic.
    -- Default 0.
    bounciness: number?,
    -- Collision layer: any name (`"player"`, `"debris"`), empty = `"default"`. Layers collide unless
    -- `Physics::set_layers_collide` says otherwise; queries can look at some layers only. At most 32 names.
    layer: string?,
    -- Sensors detect overlaps (collision events) but don't push anything.
    -- Default false.
    sensor: boolean?,
    -- Keeps the body upright (characters).
    -- Default false.
    lock_rotation: boolean?,
    -- Multiplier of the world gravity for this body (0 = floats, negative = rises).
    -- Default 1.
    gravity_scale: number?,
    -- Slows the linear velocity down over time.
    -- Default 0.
    damping: number?,
    -- Slows the rotation down over time.
    -- Default 0.05.
    angular_damping: number?,
    -- Continuous collision detection for fast objects (bullets).
    -- Default false.
    ccd: boolean?,
    -- Extra solver passes for this body and everything it touches, on top of the engine's own: a crane's hook or the
    -- bottom of a tall stack stays firm without making the whole world more expensive.
    -- Range 0 to 64. Default 0.
    solver_iterations: number?,
    -- What it is made of: a name from `surfaces.toml`. Its friction, bounce and density replace the ones here.
    surface: string?,
    -- Speed of the surface, in the space of the object: a conveyor belt or an escalator. The body itself stays.
    -- Unit: m/s. Default vec3(0, 0, 0).
    conveyor: vector?,
    -- Things pass through from below and land on top (along the object's up).
    -- Default false.
    one_way: boolean?,
    -- Characters climb it: a ladder, a net, ivy. It may be a sensor.
    -- Default false.
    climbable: boolean?,
    -- Gravity and wind inside the collider.
    zone: ForceZone?,
    -- World-space velocity (m/s). Written back by the simulation; set it to change it.
    -- Unit: m/s. Default vec3(0, 0, 0).
    velocity: vector?,
    -- World-space angular velocity (rad/s).
    -- Unit: rad/s. Default vec3(0, 0, 0).
    angular_velocity: vector?,
}

export type ColliderPart2d = {
    -- Default "box".
    shape: ("box" | "circle" | "capsule" | "polygon")?,
    -- Full width and height.
    -- At least 0.0001. Default vec3(1, 1, 0).
    -- Used by "box".
    size: vector?,
    -- At least 0.0001. Default 0.5.
    -- Used by "circle", "capsule".
    radius: number?,
    -- Total height including the caps (at least the diameter).
    -- At least 0.0001. Default 2.
    -- Used by "capsule".
    height: number?,
    -- Three to eight corners in any order, relative to the center of the body.
    -- Used by "polygon".
    points: { vector }?,
    -- Offset in the body's rigid frame.
    -- Default vec3(0, 0, 0).
    position: vector?,
    -- Turn from the body axes, in radians.
    rotation: number?,
}

export type Body2dSpec = {
    -- Static, kinematic or dynamic body.
    -- Default "dynamic".
    type: BodyType?,
    -- Shape used when no compound collider parts are present.
    -- Default "box".
    shape: ("box" | "circle" | "capsule" | "polygon")?,
    -- Full width and height.
    -- At least 0.0001. Default vec3(1, 1, 0).
    -- Used by "box".
    size: vector?,
    -- At least 0.0001. Default 0.5.
    -- Used by "circle", "capsule".
    radius: number?,
    -- Total height including the caps (at least the diameter).
    -- At least 0.0001. Default 2.
    -- Used by "capsule".
    height: number?,
    -- Three to eight corners in any order, relative to the center of the body.
    -- Used by "polygon".
    points: { vector }?,
    -- If nonempty, replaces `shape`. Parts share the body's sensor, mass, layer and material.
    colliders: { ColliderPart2d }?,
    -- Total mass in kg, or density 1 across the collider if absent.
    -- Greater than 0.
    mass: number?,
    -- Friction coefficient shared by the collider parts.
    -- At least 0. Default 0.5.
    friction: number?,
    -- Restitution coefficient between zero and one.
    -- Range 0 to 1. Default 0.
    bounciness: number?,
    -- Collision layer name.
    layer: string?,
    -- Reports overlaps without applying contact forces.
    -- Default false.
    sensor: boolean?,
    -- Prevents rotation around the Z axis.
    -- Default false.
    lock_rotation: boolean?,
    -- Multiplier applied to the 2D world's gravity.
    -- Default 1.
    gravity_scale: number?,
    -- Rate at which linear movement slows down.
    -- At least 0. Default 0.
    damping: number?,
    -- Rate at which angular movement slows down.
    -- At least 0. Default 0.05.
    angular_damping: number?,
    -- Enables continuous collision detection for fast bodies.
    -- Default false.
    ccd: boolean?,
    -- Extra solver passes for this body and everything it touches, on top of the engine's own: a crane's hook or the
    -- bottom of a tall stack stays firm without making the whole world more expensive.
    -- Range 0 to 64. Default 0.
    solver_iterations: number?,
    -- Current linear velocity in world XY coordinates.
    -- Default vec3(0, 0, 0).
    velocity: vector?,
    -- Current angular velocity around Z.
    -- Unit: rad/s. Default 0.
    angular_velocity: number?,
}

export type LightOptions = {
    -- Point, spot or rectangle (Luau: `light.type`, `"point"` / `"spot"` / `"rect"`).
    -- Default "point".
    type: ("point" | "spot" | "rect")?,
    -- Light color.
    -- Default rgba(1, 1, 1, 1).
    color: ColorLike?,
    -- Brightness multiplier (0 = off). Must be 0 or more.
    -- At least 0. Default 1.
    intensity: number?,
    -- Distance in meters where the light has faded out completely. Must be 0.01 m or more.
    -- At least 0.01 m.
    -- Defaults to 10 m for point lights and 15 m for spot lights.
    range: number?,
    -- Casts shadows (see `RenderSettings::light_shadows`).
    -- Default false.
    shadows: boolean?,
    -- Render layers the light works on, one bit each: it lights, and takes shadows from, only objects that share a
    -- layer with it (`Material::layers`).
    -- Default 1048575.
    layers: number?,
    -- Picture the light is multiplied by, like a slide in a projector: stretched over the cone of a spot light, wrapped
    -- around a point light (longitude / latitude), shown on the face of a rectangle light.
    cookie: Texture?,
    -- Measured distribution of a real lamp, loaded from an `.ies` file: how bright the light is in each direction.
    profile: Texture?,
    -- The light of this lamp on what stands still comes from `graphics.lightmap`, shadows included: many such lamps
    -- cost little. Things that move are still lit live.
    -- Default false.
    baked: boolean?,
    -- Full cone angle of a spot light in degrees, 1 to 179 (new spot lights: 45).
    -- Used by "spot".
    angle: number?,
    -- 0..1 = blurry edge.
    -- Range 0 to 1. Default 0.3.
    -- Used by "spot".
    softness: number?,
    -- Side along the object's X in meters.
    -- Range 0.01 to 1000 m. Default 1.
    -- Used by "rect".
    width: number?,
    -- Side along the object's Y in meters.
    -- Range 0.01 to 1000 m. Default 1.
    -- Used by "rect".
    height: number?,
}

export type LightSpec = {
    -- Point, spot or rectangle (Luau: `light.type`, `"point"` / `"spot"` / `"rect"`).
    -- Default "point".
    type: ("point" | "spot" | "rect")?,
    -- Light color.
    -- Default rgba(1, 1, 1, 1).
    color: ColorLike?,
    -- Brightness multiplier (0 = off). Must be 0 or more.
    -- At least 0. Default 1.
    intensity: number?,
    -- Distance in meters where the light has faded out completely. Must be 0.01 m or more.
    -- At least 0.01 m.
    -- Defaults to 10 m for point lights and 15 m for spot lights.
    range: number?,
    -- Casts shadows (see `RenderSettings::light_shadows`).
    -- Default false.
    shadows: boolean?,
    -- Render layers the light works on, one bit each: it lights, and takes shadows from, only objects that share a
    -- layer with it (`Material::layers`).
    -- Default 1048575.
    layers: number?,
    -- Picture the light is multiplied by, like a slide in a projector: stretched over the cone of a spot light, wrapped
    -- around a point light (longitude / latitude), shown on the face of a rectangle light.
    cookie: Texture?,
    -- Measured distribution of a real lamp, loaded from an `.ies` file: how bright the light is in each direction.
    profile: Texture?,
    -- The light of this lamp on what stands still comes from `graphics.lightmap`, shadows included: many such lamps
    -- cost little. Things that move are still lit live.
    -- Default false.
    baked: boolean?,
    -- Full cone angle of a spot light in degrees, 1 to 179 (new spot lights: 45).
    -- Used by "spot".
    angle: number?,
    -- 0..1 = blurry edge.
    -- Range 0 to 1. Default 0.3.
    -- Used by "spot".
    softness: number?,
    -- Side along the object's X in meters.
    -- Range 0.01 to 1000 m. Default 1.
    -- Used by "rect".
    width: number?,
    -- Side along the object's Y in meters.
    -- Range 0.01 to 1000 m. Default 1.
    -- Used by "rect".
    height: number?,
    -- Position of the light object.
    position: vector?,
    -- Rotation of the light object (spot lights shine along -Z).
    rotation: vector?,
    -- Parent object.
    parent: Object?,
    -- Name of the light object.
    name: string?,
}

export type SpawnProps = {
    -- Name shown in the hierarchy and used by `find(name)`.
    name: string?,
    -- Drawn (children inherit it being off).
    -- Default true.
    visible: boolean?,
    -- Position in meters.
    -- Unit: m. Default vec3(0, 0, 0).
    position: vector?,
    -- Rotation as Euler angles in radians: (pitch, yaw, roll) = rotation around X, Y, Z, applied Y, then X, then Z. Relative to the parent.
    rotation: vector?,
    -- Scale per axis (1 = original size).
    -- Default vec3(1, 1, 1).
    scale: (number | vector)?,
    -- Base color (multiplied with the texture).
    -- Default rgba(1, 1, 1, 1).
    color: ColorLike?,
    -- Up to four numbers for custom shaders (`object.data` in WGSL). Read the values as `x`, `y`, `z`, `w`, not array indices.
    -- Default {0, 0, 0, 0}.
    data: (number | vector | { number } | { x: number, y: number, z: number, w: number })?,
    -- Blending with the background (see `BlendMode`).
    -- Default "auto".
    blend: BlendMode?,
    -- Draw back faces too (leaves, flags, planes seen from below).
    -- Default false.
    double_sided: boolean?,
    -- Casts a shadow from the sun (`RenderSettings::shadows`).
    -- Default true.
    cast_shadow: boolean?,
    -- Physically based shading. An explicit `pbr` in a spawn table takes priority over `metallic` and `roughness`.
    -- Default false.
    pbr: boolean?,
    -- 0 = dielectric (plastic, wood, stone), 1 = metal. Assigning this field clamps it to 0..1 and enables PBR.
    -- Range 0 to 1. Default 0.
    metallic: number?,
    -- 0 = mirror-smooth, 1 = fully rough. Assigning this field clamps it to 0..1 and enables PBR.
    -- Range 0 to 1. Default 0.5.
    roughness: number?,
    -- Light the surface emits by itself, added after lighting (black = none). Works in every mode.
    -- Default rgba(0, 0, 0, 1).
    emissive: ColorLike?,
    -- Opaque surfaces: pixels with less alpha are cut out (leaves, fences). Blended surfaces ignore it.
    -- Range 0 to 1. Default 0.3.
    alpha_cutoff: number?,
    -- Render layers the object is on, one bit each (`MAX_RENDER_LAYERS` of them): a camera draws, a light lights and a
    -- decal marks only objects that share a layer with it.
    -- Default 1048575.
    render_layers: number?,
    -- A flat surface that shows the scene exactly: a mirror, a polished floor, still water. The scene is drawn once more
    -- for it (see `RenderSettings::mirrors`). Only on flat meshes with a low roughness, when `pbr` is on.
    -- Default false.
    mirror: boolean?,
    -- A thin film over the surface whose reflection changes color with the angle: soap bubbles, petrol on water, beetles,
    -- tempered steel. 0 = none, 1 = full. Used when `pbr` is on.
    -- Range 0 to 1. Default 0.
    iridescence: number?,
    -- Thickness of that film in nanometres. It sets the colors: 100 to 300 pale gold and blue, 300 to 600 vivid, above
    -- 1000 pink and green bands.
    -- Range 0 to 2000. Default 400.
    iridescence_thickness: number?,
    -- Index of refraction of that film (1.33 = water and soap, 1.5 = oil and lacquer).
    -- Range 1 to 3. Default 1.33.
    iridescence_ior: number?,
    -- Stretches highlights along one direction of the surface: brushed metal, hair, a vinyl record. -1..1, 0 = round
    -- highlights; positive stretches them along the texture's U, negative along V. Used when `pbr` is on.
    -- Range -1 to 1. Default 0.
    anisotropy: number?,
    -- Turns the stretch direction counter-clockwise from the texture's U, radians.
    anisotropy_rotation: number?,
    -- Depth of the height map as a share of one texture repeat (0.05 = a 5 cm deep joint on a 1 m tile).
    -- Range 0 to 0.5. Default 0.05.
    height_scale: number?,
    -- Repeats of the detail maps over one repeat of the base texture.
    -- Range 0.01 to 1000. Default 8.
    detail_tiling: number?,
    -- Strength of both detail maps, 0..1.
    -- Range 0 to 1. Default 1.
    detail_strength: number?,
    -- Shifts the texture, in repeats: scrolling water, a frame of a sprite sheet. Only the part after the point counts.
    -- Default vec3(0, 0, 0).
    offset: vector?,
    -- The object turns to the camera by itself.
    -- Default "none".
    billboard: ("none" | "full" | "upright")?,
    -- Width of the line around the object, in pixels of a 1080 pixels high screen (0 = no outline).
    -- Range 0 to 32. Default 0.
    outline_width: number?,
    -- Color of the outline.
    -- Default rgba(1, 0.8, 0.2, 1).
    outline_color: ColorLike?,
    -- The outline shows through whatever stands in front of the object.
    -- Default false.
    outline_through: boolean?,
    -- How much the wind of the scene bends the object: 0 = not at all, 1 = like grass. It bends more towards the top.
    -- Range 0 to 4. Default 0.
    wind: number?,
    -- Parent object; position, rotation and scale are then relative to it.
    parent: Object?,
    -- Adds a rigid body: a type name, `true` (dynamic) or a spec table.
    body: (BodyType | true | BodySpec)?,
    -- Adds an XY rigid body. Cannot be used together with `body`.
    body2d: (BodyType | true | Body2dSpec)?,
    -- Adds a point (`true`), spot or rect light. Set position, rotation, parent and name on the object, not inside `light`.
    light: (true | "point" | "spot" | "rect" | LightOptions)?,
    -- Custom surface shader.
    shader: Shader?,
    -- Normal map: a texture or an image path; `false` removes it.
    normal_map: (Texture | string | false)?,
    -- Occlusion / roughness / metallic map: a texture or an image path; `false` removes it.
    orm_map: (Texture | string | false)?,
    -- Where the surface glows (times `emissive`): a texture or an image path; `false` removes it.
    emissive_map: (Texture | string | false)?,
    -- Relief (parallax): a grey image, white = high; `false` removes it.
    height_map: (Texture | string | false)?,
    -- Fine color for close-ups, repeated `detail_tiling` times; `false` removes it.
    detail_map: (Texture | string | false)?,
    -- Fine relief for close-ups, repeated `detail_tiling` times; `false` removes it.
    detail_normal_map: (Texture | string | false)?,
    -- spawn(model, { node = "name" }): only that node of a model (and its children), moved to the origin in X / Z
    node: string?,
    -- Level-of-detail meshes: `{ distance, mesh }` pairs.
    lod: { LodLevel }?,
}
-- @generated components end

-- Options of `obj:destructible`: how many chunks an object breaks into, how hard a hit must be, how long debris stays.
-- The fracture is built now from the mesh and the meshes below the object; the same seed always gives the same chunks.
export type DestructibleSpec = {
    -- How many chunks the object breaks into; a chunk that falls apart by itself counts once.
    -- Default 12.
    pieces: number?,
    -- "mesh": the chunks keep the surface of a closed mesh. "box": they are cut from the box around the object, which is
    -- also what happens to an open mesh.
    -- Default "mesh".
    shape: ("mesh" | "box")?,
    -- What the breaks look like: a material, a texture or a colour. Default the material of the surface.
    inside: (Material | Texture | ColorLike)?,
    -- Impact force that breaks it. A contact uses the reduced mass times its impact speed; the hit breaks it only when
    -- the force is strictly above this.
    -- Default 100.
    strength: number?,
    -- Seed of the fracture pattern: the same seed gives the same chunks.
    -- Default 1.
    seed: number?,
    -- Seconds until the debris is removed (0 keeps it).
    -- Default 10.
    debris_life: number?,
    -- Multiplier of the speed chunks fly away from the hit point.
    -- Default 1.
    impulse_scale: number?,
}

-- `{distance, mesh}`: from `distance` meters away the object draws `mesh`.
export type LodLevel = { number | Mesh }

-- `surface` = what it is made of there: the name on the body, or the layer of the terrain.
export type Hit = { object: Object, point: vector, normal: vector, distance: number, surface: string? }
-- What things are made of. Keys the engine does not know are kept for the game.
export type SurfaceSpec = {
    -- Instead of the friction of the body.
    friction: number?,
    -- Instead of the bounciness of the body.
    bounciness: number?,
    -- kg per cubic metre, for bodies without a mass.
    density: number?,
    [string]: any,
}
export type CollisionInfo = { speed: number, sensor: boolean }
-- What a physics query looks at: `layers` = only these, `sensors` = sensors too, `one_way = false` = without the
-- platforms that are open from below.
export type QueryOptions = { ignore: Object?, layers: (string | { string })?, sensors: boolean?, one_way: boolean? }
export type ShapeQueryOptions = { ignore: Object?, layers: (string | { string })?, sensors: boolean?, one_way: boolean?, rotation: vector? }
export type ShapeQueryOptions2d = { ignore: Object?, layers: (string | { string })?, sensors: boolean?, rotation: number? }
export type QueryShape2d = number | vector | { shape: ("box" | "circle" | "capsule" | "polygon")?, size: vector?, radius: number?, height: number?, points: { vector | { number } }? }
-- A sphere radius, a box size or a shape with its keys.
export type QueryShape = number | vector | { shape: string, size: vector?, radius: number?, height: number? }
-- One axis of a joint: held, free, between two limits, or driven. `x`, `y`, `z` are in metres, `rx`, `ry`, `rz` in radians.
export type JointAxis = "locked" | "free" | { number } | {
    limits: ("free" | { number })?,
    -- Where the drive pulls it, with `stiffness` (N/m or N m/rad).
    position: number?,
    -- The speed the drive keeps, with `damping` (N s/m or N m s/rad).
    speed: number?,
    stiffness: number?,
    damping: number?,
    -- Strongest force or torque of the drive. Default no limit.
    force: number?,
}
export type JointOptions = {
    type: ("fixed" | "hinge" | "slider" | "ball" | "rope" | "spring" | "axes")?,
    anchor: (vector | Object)?,
    axis: vector?,
    limits: { number }?,
    motor: { speed: number, force: number? }?,
    length: number?,
    stiffness: number?,
    damping: number?,
    collide: boolean?,
    -- For `type = "axes"`: how each axis moves. The ones left out are locked.
    axes: { x: JointAxis?, y: JointAxis?, z: JointAxis?, rx: JointAxis?, ry: JointAxis?, rz: JointAxis? }?,
    -- Force (N) that tears the joint: event "joint_broken". Default none.
    break_force: number?,
    -- Torque (N m) that twists it off. Default none.
    break_torque: number?,
    -- Solve the pair as one articulation with its neighbours, so a long chain stays together under load. Default false.
    multibody: boolean?,
    -- Constraint softness: 0 = rigid, 1 = springy. Default 0.
    softness: number?,
}
export type JointOptions2d = {
    type: ("fixed" | "hinge" | "slider" | "rope" | "spring")?,
    anchor: (vector | Object)?,
    axis: vector?,
    limits: { number }?,
    motor: { speed: number, force: number? }?,
    length: number?,
    stiffness: number?,
    damping: number?,
    collide: boolean?,
}
-- How `physics.rope` builds a rope.
export type RopeOptions = {
    -- Capsule segments from 2 to 128. Default 16.
    segments: number?,
    -- Capsule radius in metres. Default 0.03 m.
    radius: number?,
    -- Total rest length in metres between the tie points; default their distance (taut).
    length: number?,
    -- Collision layer of the segments; it never collides with itself. Default "rope".
    layer: string?,
    -- Surface friction of the capsules. Default 0.5.
    friction: number?,
    -- 0 = no bounce, 1 = perfectly elastic. Default 0.
    bounciness: number?,
    -- Mass per metre in kg. Default 0.25 kg/m.
    density: number?,
    -- 0 = a springy cable, 1 = a rigid chain. Default 1.
    stiffness: number?,
    -- Local point on the first object where the rope is tied; default the surface facing the other end.
    anchor_a: vector?,
    -- Local point on the second object where the rope is tied; default the surface facing the other end.
    anchor_b: vector?,
}
export type RagdollOptions = {
    layer: string?,
    friction: number?,
    bounciness: number?,
    radius: number?,
    collide: boolean?,
    -- Per-bone cone limits in radians: swing away from the parent and twist around the bone.
    -- Bones not named use defaults chosen by their name (spine, upper_arm, thigh, shin, head, ...).
    limits: { [string]: { swing: number?, twist: number? } }?,
}
export type CharacterOptions = {
    -- Capsule radius in meters. Default: the radius of the object's capsule collider.
    radius: number?,
    -- Standing capsule height in meters. Default: the height of the object's capsule collider.
    height: number?,
    -- Capsule height while crouching. Default: 0.55 * height.
    crouch_height: number?,
    -- Tallest step the character climbs, in meters. Default: 0.45.
    max_step: number?,
    -- Width of the ledge a step may land on, in meters. Default: 0.2.
    step_width: number?,
    -- How far down the character snaps to the ground, in meters. Default: 0.3.
    snap: number?,
    -- Steepest walkable slope in radians. Default: 50 degrees.
    max_slope: number?,
    -- Slope in radians where the character starts sliding down. Default: 45 degrees.
    slide_slope: number?,
    -- Top horizontal speed in m/s. Default: 6.
    speed: number?,
    -- How fast the horizontal velocity approaches the input on the ground, 1/s. Default: 60.
    acceleration: number?,
    -- The same in the air, 1/s. Default: 12.
    air_acceleration: number?,
    -- Fraction (0..1) of `air_acceleration` that air input may use. Default: 0.35.
    air_control: number?,
    -- Upward speed of a jump in m/s. Default: 6.
    jump_speed: number?,
    -- Multiplier of world gravity. Default: 1.
    gravity_scale: number?,
    -- Largest downward speed in m/s. Default: 40.
    terminal_velocity: number?,
    -- How long after leaving the ground a jump still works, in seconds. Default: 0.12.
    coyote_time: number?,
    -- How long before landing a jump press is remembered, in seconds. Default: 0.12.
    jump_buffer: number?,
    -- Dynamic bodies at or below this mass are pushed, kg. Default: 80.
    push_mass: number?,
    -- Force applied to a pushed body, in newtons. Default: 120.
    push_force: number?,
    -- Up axis of the character. Default: (0, 1, 0).
    up: vector?,
    -- Speed on ladders in m/s; 0 = does not climb. Default: 3.
    climb_speed: number?,
    -- Speed in water in m/s. Default: 3.5.
    swim_speed: number?,
    -- Share of the capsule under water at which it swims; above 1 = never. Default: 0.7.
    swim_depth: number?,
}
export type WaveSpec = {
    -- Peak height of the wave sum, in metres.
    -- At least 0. Default 0.25.
    amplitude: number?,
    -- Wavelength of the main wave, in metres.
    -- Greater than 0. Default 8.
    length: number?,
    -- Phase speed of the main wave, in metres per second; negative moves backwards.
    -- Default 1.
    speed: number?,
    -- Horizontal direction the main wave travels in; Y is ignored.
    -- Default vec3(1, 0, 0).
    direction: vector?,
}
export type WaterSpec = {
    -- Lower corner of the volume in world space.
    min: vector,
    -- Upper corner of the volume in world space. The top surface is `level`, not `max.y`.
    max: vector,
    -- Height of the top surface in world space, in metres.
    level: number,
    -- Mass of a cubic metre of the liquid, in kg/m³. Fresh water is 1000.
    -- Greater than 0. Default 1000.
    density: number?,
    -- How quickly a body is pulled towards the volume's flow, in 1/s.
    -- At least 0. Default 2.
    drag: number?,
    -- How quickly a spinning body slows down in the water, in 1/s.
    -- At least 0. Default 0.5.
    angular_drag: number?,
    -- Velocity of the water itself, in m/s; floating bodies are carried along by it.
    -- Default vec3(0, 0, 0).
    flow: vector?,
    -- Waves on top of `level`; the surface is flat when this is absent.
    waves: WaveSpec?,
    -- Draws the surface: true for the usual look, or a table. Without it the volume is invisible.
    -- Default none.
    look: (boolean | WaterLook)?,
}
-- How a water volume is drawn: reflections, depth color, shore foam, light on the floor and the view from below.
export type WaterLook = {
    -- Color of deep water.
    color: ColorLike?,
    -- How many metres one can see through it.
    clarity: number?,
    -- Foam at the shore and on steep waves, 0..1.
    foam: number?,
    -- Strength of the small ripples; 0 is a mirror.
    ripples: number?,
    -- Strength of the moving light on the floor.
    caustics: number?,
    -- Reflect the shore and what floats exactly: the scene is drawn once more for it (see graphics.mirrors). Default false.
    mirror: boolean?,
}
export type ListenerOptions = { priority: number?, owner: Object?, once: boolean? }
export type TweenOptions = {
    ease: Ease?,
    delay: number?,
    loop: boolean?,
    yoyo: boolean?,
    unscaled: boolean?,
    done: (() -> ())?,
    owner: Object?,
}
export type TextOptions = {
    size: number?,
    color: ColorLike?,
    align: Align?,
    font: Font?,
    width: number?,
    line_height: number?,
    shadow: (boolean | ColorLike)?,
    -- width of a line around the letters, and its color (default black)
    outline: number?,
    outline_color: ColorLike?,
    -- how far the letters glow, and in what color (default: that of the text)
    glow: number?,
    glow_color: ColorLike?,
    -- drawn from a shape that stays sharp at any size and rotation: for text that is scaled every frame
    smooth: boolean?,
}
-- A second color, or a table: `angle` in radians (0 = to the right, default a quarter turn = down), `radial` = from the middle.
export type Gradient2d = ColorLike | { to: ColorLike, angle: number?, radial: boolean? }
-- `true`, a color, or a table; `spread` makes it larger than the box.
export type BoxShadow = boolean | ColorLike | { x: number?, y: number?, blur: number?, spread: number?, color: ColorLike? }
export type RectOptions = {
    align: Align?,
    -- only an outline, this wide
    line: number?,
    -- corner radius: one, or top left, top right, bottom right, bottom left
    radius: (number | { number })?,
    gradient: Gradient2d?,
    border: number?,
    border_color: ColorLike?,
    shadow: BoxShadow?,
    -- blurs what was drawn behind the box, 0..64 (on the ui layer)
    blur: number?,
    texture: (Texture | string)?,
    -- the part of the texture, in pixels: x, y, width, height
    region: { number }?,
    filter: ("nearest" | "linear")?,
}
export type NineOptions = {
    -- width of the frame in texture pixels: one, or left, top, right, bottom
    border: (number | { number })?,
    -- size of the frame on the screen against its size in the texture (default 1)
    scale: number?,
    color: ColorLike?,
    -- repeat the edges and the middle instead of stretching them
    tile: boolean?,
    -- false leaves the middle out
    fill: boolean?,
    region: { number }?,
    filter: ("nearest" | "linear")?,
}
export type SoundOptions = {
    -- quieter and duller behind walls (physics bodies); for sounds with `at`, the filter is built when the sound starts
    occlusion: boolean?,
    -- behind a wall it is heard from the corner it comes around, when there is one; turns `occlusion` on
    bend: boolean?,
    -- pitch follows the relative speed of the source and the listener; for sounds with `at`
    doppler: boolean?,
    -- analytic binaural spatialization for headphone playback (requires `at`)
    hrtf: boolean?,
    volume: number?,
    pitch: number?,
    pan: number?,
    loop: boolean?,
    fade_in: number?,
    bus: (string | Bus)?,
    at: (vector | Object)?,
    -- silent from here on, in metres (default 20)
    range: number?,
    -- full volume up to here, in metres (default 0)
    near: number?,
    -- how it gets quieter in between: a name, or points { share of the way 0..1, volume } (default "smooth")
    falloff: (SoundFalloff | { { number } })?,
    -- who is heard when there are more sounds than voices, 0..1 (default 0.5)
    priority: number?,
    -- what a player who cannot hear it reads (a text or the key of one), and who says it
    caption: string?,
    speaker: string?,
    -- spoken: played in the language of the game (see locale.asset), with the `.srt` or `.vtt` file next to it as subtitles
    voice: boolean?,
}
-- How a mouth moves (`obj:lips`).
export type LipsOptions = {
    -- 1 = as heard, more is livelier
    strength: number?,
    -- which morph target makes which shape, when their names are not the usual ones
    targets: { aa: string?, ee: string?, ih: string?, oh: string?, ou: string?, ss: string? }?,
    -- a bone that opens by up to `jaw_angle` degrees (20) around an axis of its own (x)
    jaw: string?,
    jaw_angle: number?,
    jaw_axis: vector?,
}
-- How another player is heard (`voice.set`).
export type VoiceOptions = {
    volume: number?,
    muted: boolean?,
    -- where the voice comes from: a place, an object, or false for everywhere (default)
    at: (vector | Object | false)?,
    range: number?,
    near: number?,
    falloff: (SoundFalloff | { { number } })?,
    occlusion: boolean?,
    bend: boolean?,
    hrtf: boolean?,
    bus: (string | Bus)?,
}
-- "smooth" falls fast at first, "inverse" is the open air (half as loud at every doubling of the distance beyond
-- `near`), "flat" is equally loud everywhere within the range.
export type SoundFalloff = "smooth" | "linear" | "inverse" | "flat"
export type SoundFile = {
    path: string,
    volume: number?,
    pitch: number?,
    -- how often it comes with `pick = "random"`, against the others (default 1)
    weight: number?,
}
export type Wave = "sine" | "triangle" | "saw" | "square" | "noise" | "pink" | "brown"
-- A frequency in Hz, or a note: "A4", "C#5", "Eb3".
export type Pitch = number | string
-- How a made sound is made (`sound.synth`, `sound.render`). Every field may be left out.
export type SynthPatch = {
    -- default "sine"; `pulse` is the share of the period a square is up (default 0.5)
    wave: Wave?,
    pulse: number?,
    -- several at once instead of `wave`, at most 16; `ratio` multiplies the frequency
    waves: { Wave | { wave: Wave?, ratio: number?, volume: number?, pulse: number? } }?,
    -- default 440
    frequency: Pitch?,
    -- seconds up to full volume (0.005), down to `sustain` (0), and away after the end (0.05)
    attack: number?,
    decay: number?,
    -- volume after the decay, 0..1 (default 1)
    sustain: number?,
    release: number?,
    -- seconds until the release begins; without it the sound goes on until `release()`
    length: number?,
    -- the frequency glides to another one
    sweep: { to: Pitch, time: number }?,
    -- the pitch trembles: times a second (5) and semitones (0.3)
    vibrato: { rate: number?, depth: number? }?,
    -- the volume trembles: times a second (5) and how much, 0..1 (0.5)
    tremolo: { rate: number?, depth: number? }?,
    -- a second sine bends the first (bells, metal): its frequency as a multiple (1), how much (1), seconds to half of that (0 = stays)
    fm: { ratio: number?, depth: number?, decay: number? }?,
    -- semitones played one after another, `rate` a second (12)
    arpeggio: { notes: { number }, rate: number? }?,
    -- cutoff in Hz (1000), q (0.7; more whistles), and the octaves the volume envelope opens it by (0)
    filter: { type: ("lowpass" | "highpass" | "bandpass")?, cutoff: number?, q: number?, envelope: number? }?,
    -- overdrive in decibels, up to 60
    drive: number?,
    -- of the noise: the same number is the same noise
    seed: number?,
}
-- A sound with a name (`sound.define`, `sounds.toml`).
export type SoundSpec = {
    -- one path, or a list of paths and tables
    files: string | { string | SoundFile },
    -- "shuffle" (default) plays all of them in a random order and never one twice in a row
    pick: ("shuffle" | "random" | "order")?,
    -- a number, or { min, max } to be a little different every time
    volume: (number | { number })?,
    pitch: (number | { number })?,
    bus: string?,
    range: number?,
    near: number?,
    falloff: SoundFalloff?,
    looping: boolean?,
    fade_in: number?,
    priority: number?,
    occlusion: boolean?,
    -- behind a wall it is heard from the corner it comes around, when there is one; turns `occlusion` on
    bend: boolean?,
    doppler: boolean?,
    hrtf: boolean?,
    -- most of them at once (0 = any number); the oldest makes room, or with `steal = false` the new one is not played
    limit: number?,
    steal: boolean?,
    -- seconds before it can be played again
    cooldown: number?,
    -- what a player who cannot hear it reads (a text or the key of one), and who says it
    caption: string?,
    speaker: string?,
    -- spoken: played in the language of the game (see locale.asset), with the `.srt` or `.vtt` file next to it as subtitles
    voice: boolean?,
}
-- A material for single faces of a solid.
export type SolidPaint = {
    name: string?,
    color: ColorLike?,
    -- paths of pictures
    texture: string?, normal_map: string?,
    -- 0 to 1 (default 0 and 0.9)
    metallic: number?, roughness: number?,
    emissive: ColorLike?,
    -- what it is made of, for steps and hits (a name from surfaces.toml)
    surface: string?,
}
-- The `solid` component of an object: a form of flat faces that can be reshaped, joined and cut.
export type SolidSpec = {
    -- default: a cube of 1 m
    shape: SolidShape?,
    -- what it does to the solid it is a child of: nothing, become one body with it, cut a hole in it, or leave only what is
    -- inside of both (default "separate")
    mode: ("separate" | "join" | "cut" | "common")?,
    -- metres one repeat of a texture covers (default 1)
    tile: number?,
    -- degrees: faces that meet at a smaller angle are shaded as one round surface (default 0, every edge is sharp)
    smooth: number?,
    -- materials for single faces, see `shape:paint`; the other faces have the material of the object
    paints: { SolidPaint }?,
}
export type SolidHit = {
    -- in the world
    point: vector, normal: vector, distance: number,
    -- 0 = the material of the object, 1 = the first of `paints` and so on
    paint: number,
    -- the face of the solid's own shape; absent on a side that a cut or a joined solid made
    face: number?,
}
-- The `blocks` component of an object: a level of pieces that stand in the cells of a grid.
export type BlocksSpec = {
    -- the `.blocks` file with the pieces
    palette: string,
    -- size of a cell in metres (default: what the palette says, else 1)
    cell: vector?,
    -- default true
    shadows: boolean?,
    -- pieces farther than this are not drawn (default 1000)
    distance: number?,
    -- collision layer
    layer: string?,
}
-- A filled cell. `turn` is one of the 24 ways a piece can stand, 0 to 23.
export type BlockCell = { cell: vector, piece: string, turn: number }
export type BlockHit = {
    -- absent when the ray met the empty floor
    cell: vector?, piece: string?, turn: number?,
    -- the cell where a new piece goes: the neighbour on the side the ray came from
    place: vector,
    -- direction from `cell` to `place`
    face: vector,
    -- in the world
    point: vector, normal: vector, distance: number,
}
-- The `sound` component of an object. With the name of a sound from `sound.define` only `volume` and `pitch` count, on
-- top of what the named sound says.
export type SoundEmitterSpec = {
    sound: string?,
    -- starts with the scene (default true)
    autoplay: boolean?,
    -- default true
    looping: boolean?,
    volume: number?,
    pitch: number?,
    -- 0 = heard everywhere (default 20)
    range: number?,
    near: number?,
    falloff: SoundFalloff?,
    bus: string?,
    priority: number?,
    occlusion: boolean?,
    -- behind a wall it is heard from the corner it comes around, when there is one; turns `occlusion` on
    bend: boolean?,
    doppler: boolean?,
    hrtf: boolean?,
}
export type MusicSection = {
    name: string,
    -- recordings that play in step; they should be equally long
    layers: { [string]: string | { path: string, volume: number? } },
    -- beats per minute (default 120) and beats per bar (default 4)
    tempo: number?,
    beats: number?,
    -- length; without it the longest layer counts
    bars: number?,
    -- plays again when it ends (default true, false with `next`)
    looping: boolean?,
    -- the section that follows
    next: string?,
}
-- A box in world metres whose reverb reaches the listener inside it.
export type ReverbZoneOptions = {
    -- opposite corners of the box, any order
    min: vector,
    max: vector,
    -- hall (large, long tail), room (small), cave (long and bright) or outdoor (short and damped); default "room"
    preset: ("hall" | "room" | "cave" | "outdoor")?,
    -- walls of your own: seconds until a sound is gone, and how much of the highs they swallow, 0..1
    decay: number?,
    damping: number?,
    -- metres beyond the box over which it fades (default 3)
    fade: number?,
    -- share of the reverb inside the box, 0..1 (default 1)
    mix: number?,
}
export type MeshOptions = { tile: number?, cell: number? }
-- `inertial`: the body keeps its speed and flows into the new clip at once, instead of mixing both clips during the fade.
export type PlayOptions = { loop: boolean?, speed: number?, fade: number?, restart: boolean?, inertial: boolean? }
export type VideoOptions = {
    -- wrap to the first frame instead of ending (the soundtrack restarts too)
    looping: boolean?,
    -- soundtrack volume, 1 = original
    volume: number?,
    -- start playing immediately; the default shows the first frame and waits for `play`
    autoplay: boolean?,
}

-- ===================================================================== classes

declare extern type Color with
    r: number
    g: number
    b: number
    a: number
    function lerp(self, other: ColorLike, t: number): Color
    function with_alpha(self, a: number): Color
end

-- A turn in space without the limits of Euler angles. `a * b` turns by b first and then by a, `q * v` turns a vector.
declare extern type Quat with
    x: number
    y: number
    z: number
    w: number
    -- where -Z, X and Y point after the turn
    function forward(self): vector
    function right(self): vector
    function up(self): vector
    -- the same turn as Euler angles, like `object.rotation`
    function euler(self): vector
    function inverse(self): Quat
    -- the shortest way to another turn
    function slerp(self, to: Quat | vector, t: number): Quat
    -- the same way, but at most `radians` of it
    function towards(self, to: Quat | vector, radians: number): Quat
    -- how far apart the two are, in radians
    function angle_to(self, to: Quat | vector): number
    function axis_angle(self): (vector, number)
    function __mul(self, other: any): any
end

-- A number that depends on another one: damage on distance, speed on time. `curve(x)` is the same as `curve:at(x)`.
declare extern type Curve with
    -- the value there; before the first point and after the last one it keeps theirs
    function at(self, x: number): number
    -- { x, value } pairs in order
    points: { { number } }
    ease: "smooth" | "linear" | "step"
    -- x of the first and the last point
    first: number
    last: number
    function __call(self, x: number): number
end

-- Colors along a way from 0 to 1. `gradient(t)` is the same as `gradient:at(t)`.
declare extern type Gradient with
    function at(self, t: number): Color
    -- a strip of the colors, from left to right (default 256 x 1 pixels)
    function texture(self, width: number?, height: number?): Texture
    stops: { { any } }
    function __call(self, t: number): Color
end

-- Noise made by a rule, the same on every machine. `noise(x, y)` is the same as `noise:at(x, y)`.
declare extern type Noise with
    -- -1..1 at a place: two numbers, three numbers or a vector (which is three)
    function at(self, x: number | vector, y: number?, z: number?): number
    -- `width` x `height` values from (x, y) on, `step` metres apart (default 1), row by row; much faster than one by one
    function grid(self, x: number, y: number, width: number, height: number, step: number?): { number }
    -- a picture of it, gray or in the colors of a gradient; `seamless` makes the sides meet
    function texture(self, width: number, height: number?, opts: { gradient: (Gradient | { any })?, seamless: boolean?, step: number? }?): Texture
    function __call(self, x: number | vector, y: number?, z: number?): number
end

-- A table of results on this computer (`leaderboard.open`).
declare extern type Leaderboard with
    name: string
    -- adds a result; returns its place, or nil when it is below the last line kept. Of equal results the first one stands higher
    function submit(self, player: string, score: number, data: any?): number?
    -- the best lines (default 10)
    function top(self, count: number?): { Score }
    -- lines around a player (default 5); empty when the player is not there
    function around(self, player: string, count: number?): { Score }
    function place(self, player: string): number?
    function clear(self): ()
end

-- A table of results on a server (`leaderboard.online`). Every method returns a Loading: `:get()` gives the answer.
declare extern type OnlineLeaderboard with
    -- answers { place: number, score: number, best: boolean }: the player's place and best score, and whether it is this one
    function submit(self, player: string, score: number, data: any?): Loading
    -- both answer { Score }
    function top(self, count: number?): Loading
    function around(self, player: string, count: number?): Loading
end

-- A WebSocket from http.socket. What is sent before it is open waits.
declare extern type Socket with
    state: "connecting" | "open" | "closed"
    -- why it closed, when that was not on purpose
    error: string?
    -- a string goes out as text, a table as JSON, a buffer as bytes; false when the socket is closed
    function send(self, message: string | buffer | { [any]: any }): boolean
    -- the next message that came in, or nil; a text is a string, bytes are a buffer
    function receive(self): (string | buffer)?
    -- for message in socket:messages() do ... end: everything that came in since
    function messages(self): () -> (string | buffer)?
    function close(self): ()
end

-- What virtual geometry did in the last drawn frame (`graphics.virtual_stats`). The GPU counts arrive a few frames late.
export type VirtualStats = {
    -- meshes with clusters, copies the camera could see and the triangles they have in full detail
    meshes: number, objects: number, full_triangles: number,
    -- what the camera drew, and all shadow maps together
    clusters: number, triangles: number, shadow_clusters: number, shadow_triangles: number,
    -- pages of clusters: all, on the GPU, asked for lately, asked for and not there yet
    pages: number, resident_pages: number, wanted_pages: number, missing_pages: number,
    -- bytes the pages take, and `graphics.virtual_memory` in bytes
    memory: number, budget: number,
    -- the error in use: `graphics.virtual_error`, larger only when a frame would not fit the largest buffers
    pixel_error: number,
}

declare extern type Mesh with
    -- triangles in full detail; 0 after free()
    read triangles: number
    -- true when the mesh is drawn as virtual geometry. Set false to draw its coarse stand-in instead, true to go back
    virtual_geometry: boolean
    -- Cuts the mesh into clusters in the background, so that the GPU draws every part with the detail its size on the
    -- screen needs. For meshes with 1024 triangles and more; from then on every object with this mesh uses it.
    -- `fallback` = triangles of the coarse mesh kept for physics, blended materials and devices without support (32768)
    function virtualize(self, options: { fallback: number? }?): Loading
    -- drops the data of a mesh made with Mesh.custom; objects that still use it draw nothing
    function free(self): ()
end

-- A texture or model that is loading in the background (`Texture.load_async`, `Model.load_async`).
declare extern type Loading with
    -- true when `get()` returns the asset
    ready: boolean
    -- 0 when queued, 1 when ready
    progress: number
    failed: boolean
    cancelled: boolean
    -- why it failed (also "cancelled")
    error: string?
    path: string
    kind: "texture" | "model" | "virtual mesh" | "text" | "compute" | "https" | "storage" | "dialog"
    -- stops a job that has not finished; true when it was stopped
    function cancel(self): boolean
    -- the loaded Texture or Model; an error while it is loading or after it failed
    function get(self): any
end

declare extern type Texture with
    width: number
    height: number
    -- drops the pixels (a level is left); what still uses it is drawn without a texture, `Texture.load` reads the file again
    function free(self): ()
end

-- A `.spv` clip decoded at runtime with no system codec (`Video.load`). Its texture follows the playback position.
declare extern type Video with
    -- frame size in pixels
    width: number
    height: number
    -- frames per second
    fps: number
    -- length in seconds
    duration: number
    -- playback position in seconds; it follows the simulation clock
    time: number
    -- true while the clock is frozen
    paused: boolean
    -- true while the clock is advancing
    playing: boolean
    -- wrap at the end instead of ending
    looping: boolean
    -- true once a non-looping clip reached its end
    ended: boolean
    -- index of the frame the texture shows now
    frame: number
    -- the pixels of the current frame; a material with this texture moves as the clip plays
    texture: Texture
    function play(self): ()
    function pause(self): ()
    -- jump to `seconds` and show that exact frame; the soundtrack follows
    function seek(self, seconds: number): ()
    -- rewind to the first frame and pause
    function stop(self): ()
    function set_volume(self, volume: number): ()
    function set_looping(self, on: boolean): ()
    -- stops the soundtrack and drops the texture; true when this call removed the clip (false when it was already gone)
    function destroy(self): boolean
end

declare extern type Material with
    function tiling(self, x: number, y: number?): Material
    function with_color(self, color: ColorLike): Material
    function with_unlit(self, on: boolean?): Material
    function with_blend(self, mode: BlendMode): Material
    function with_double_sided(self, on: boolean?): Material
    function with_cast_shadow(self, on: boolean?): Material
    blend: BlendMode
    double_sided: boolean
    cast_shadow: boolean
    pbr: boolean
    metallic: number
    roughness: number
    emissive: Color
    normal_map: Texture?
    orm_map: Texture?
    emissive_map: Texture?
    alpha_cutoff: number
    clearcoat: number
    clearcoat_roughness: number
    sheen: number
    sheen_roughness: number
    sheen_color: Color?
    sheen_color_map: Texture?
    sheen_roughness_map: Texture?
    -- how much of the opaque scene behind the surface shows through, 0..1 (glass, water, ice)
    transmission: number
    -- index of refraction that bends the scene behind: 1.33 water, 1.5 glass, 2.4 diamond
    ior: number
    -- metres of the volume the refracted light crosses (Beer-Lambert tint over this distance)
    thickness: number
    -- color the volume keeps after 5 cm (the tint of `with_transmission`)
    transmission_tint: Color
    subsurface: number
    subsurface_color: Color
    subsurface_radius: number
    subsurface_thickness: number
    -- a flat mirror (see with_mirror)
    mirror: boolean
    -- thin film: amount 0..1, thickness in nanometres (0 to 2000), index of refraction
    iridescence: number
    iridescence_thickness: number
    iridescence_ior: number
    -- -1..1: highlights stretched along (or across) the brushing of metal or hair; `anisotropy_rotation` in radians
    anisotropy: number
    anisotropy_rotation: number
    -- grey image, white = high; `height_scale` is the depth in repeats of the texture (0 to 0.5)
    height_map: Texture?
    height_scale: number
    -- fine color and normal map repeated `detail_tiling` times, `detail_strength` 0..1
    detail_map: Texture?
    detail_normal_map: Texture?
    detail_tiling: number
    detail_strength: number
    render_layers: Layers
    -- shift of the texture in repeats (x and y)
    offset: vector
    billboard: "none" | "full" | "upright"
    -- pixels of a 1080 pixels high screen, 0 = no outline
    outline_width: number
    outline_color: Color
    outline_through: boolean
    -- how much the wind bends it: 0 = not at all, 1 = like grass (see graphics.wind)
    wind: number
    -- a flat surface that shows the scene exactly; graphics.mirrors says how many are drawn. A material without PBR
    -- becomes polished metal, one with it keeps its look (a wet floor, a parquet)
    function with_mirror(self): Material
    -- soap bubbles, petrol, beetles: the reflection changes color with the angle; thickness in nanometres (default 400)
    -- sets the colors, ior default 1.33; turns PBR on
    function with_iridescence(self, amount: number, thickness: number?, ior: number?): Material
    -- brushed metal, hair, satin: amount -1..1, rotation in radians; turns PBR on
    function with_anisotropy(self, amount: number, rotation: number?): Material
    -- relief without more triangles (parallax): a grey image, white = high, depth in repeats of the texture (default 0.05)
    function with_height_map(self, map: (Texture | string)?, depth: number?): Material
    -- fine color and relief for close-ups, repeated `tiling` times (default 8)
    function with_detail(self, color: (Texture | string)?, normal: (Texture | string)?, tiling: number?): Material
    -- which lights, cameras and decals the object belongs to
    function with_render_layers(self, layers: Layers): Material
    -- shifts the texture by parts of a repeat: scrolling water, conveyor belts
    function with_offset(self, x: number, y: number?): Material
    -- one frame of a sprite sheet of columns x rows, counted from 0 along the rows from the top left
    function with_frame(self, columns: number, rows: number, frame: number): Material
    -- turns the object to the camera: "full" (default) from every side, "upright" around the vertical axis only
    function with_billboard(self, mode: ("none" | "full" | "upright")?): Material
    -- a line around the object: width in pixels of a 1080 pixels high screen (default 3, at most 32); through = seen behind walls
    function with_outline(self, color: ColorLike, width: number?, through: boolean?): Material
    -- bends with `graphics.wind`: 0 stands still, 1 is a plant (needs a mesh with its foot at y = 0)
    function with_wind(self, amount: number): Material
    function with_metallic(self, metallic: number): Material
    function with_roughness(self, roughness: number): Material
    function with_emissive(self, color: ColorLike): Material
    function with_normal_map(self, texture: (Texture | string)?): Material
    function with_orm_map(self, texture: (Texture | string)?): Material
    function with_emissive_map(self, texture: (Texture | string)?): Material
    function with_alpha_cutoff(self, cutoff: number): Material
    -- clear lacquer over the surface (car paint, varnish): amount 0..1, roughness of the coat (default 0.05); turns PBR on
    function with_clearcoat(self, amount: number, roughness: number?): Material
    -- soft glow of fabric at grazing angles (velvet, cotton, felt), tinted by the color: amount 0..1, roughness (default 0.5); turns PBR on
    function with_sheen(self, amount: number, roughness: number?): Material
    -- independent fabric tint at full strength; roughness defaults to 0 as in glTF, turns PBR on
    function with_sheen_color(self, color: ColorLike, roughness: number?): Material
    -- optional sRGB tint and linear alpha roughness maps; nil clears a slot
    function with_sheen_maps(self, color: (Texture | string)?, roughness: (Texture | string)?): Material
    -- glass / water / ice: amount 0..1 of the opaque scene shows through, bent by ior (default 1.5, water 1.33), tinted by thickness metres of the volume; tint is the color kept after 5 cm. Draws transparent and PBR.
    function with_transmission(self, amount: number, ior: number?, thickness: number?, tint: ColorLike?): Material
    -- light that scatters inside skin, wax, marble or a back-lit leaf: amount 0..1, the color it glows with, and the mean free path in metres (default 0.1); turns PBR on
    function with_subsurface(self, amount: number, color: ColorLike, radius: number?): Material
    -- how much material the light crosses on its way out, in metres (default 0.05): a leaf is thin, a candle a few centimetres
    function with_subsurface_thickness(self, thickness: number): Material
    function with_shader(self, shader: Shader?): Material
    function with_data(self, a: number, b: number?, c: number?, d: number?): Material
end

declare extern type Model with
    nodes: { string }
    name: string
    animations: { string }
    size: vector
    function duration(self, clip: string): number
    function retarget(self, source: Model, clip: string, name: string, opts: { map: { [string]: string }?, scale: number? }?): ()
    -- transfer across bind frames and different proportions, optionally overriding source-to-target bone names
    function retarget_humanoid(self, source: Model, clip: string, name: string, map: { [string]: string }?): ()
    -- drops the model with its meshes and textures (a level is left); an error while objects of the scene use it
    function free(self): ()
end

declare extern type Shader with
    name: string
    kind: "surface" | "post" | "compute"
    params: { string }
    -- false = ignore the shader's `fn vertex` (engine vertex stage, plain depth: early depth testing stays on)
    vertex: boolean
    texture1: (Texture | string)?
    texture2: (Texture | string)?
    -- arrays of vec4<f32> in WGSL: a compute shader reads and writes all four, a surface or post shader reads the first two
    buffer1: GpuBuffer?
    buffer2: GpuBuffer?
    buffer3: GpuBuffer?
    buffer4: GpuBuffer?
    -- what a compute shader writes with textureStore(output, ...); made with Texture.compute
    output: Texture?
    -- `shader.<param>` reads / writes a field of `struct Params` in the WGSL code (any name).
    [string]: any
    function set(self, values: { [string]: any }): ()
    -- compute shaders: calls `compute` for x * y * z ids before the next picture, with the fields as they are now
    function run(self, x: number, y: number?, z: number?): ()
end

-- Numbers on the GPU, four in every element.
declare extern type GpuBuffer with
    -- elements; 0 once it is freed
    count: number
    -- a flat list of numbers (4 per element) or a buffer of f32, from element `first` on (counted from 1)
    function write(self, values: { number } | buffer, first: number?): ()
    -- asks for elements; they arrive some frames later
    function read(self, first: number?, count: number?): GpuRead
    function free(self): boolean
end

declare extern type GpuRead with
    ready: boolean
    -- f32 numbers, 16 bytes per element; nil until it is ready
    data: buffer?
end

declare extern type Font with
end

-- A fresh snapshot of a Tiled point or unrotated rectangle, not a Spark scene object.
export type TileObject = {
    -- Positive Tiled object ID, or nil if the source has none.
    id: number?,
    -- Full group/layer path.
    layer: string,
    name: string,
    -- Tiled class, falling back to the legacy type and then the empty string.
    type: string,
    shape: "point" | "rectangle",
    -- Point position or top-left corner in pixels, Y down. On an isometric map a rectangle is a diamond, and this is the
    -- corner of the box around it.
    x: number, y: number,
    -- Scaled full extents; both zero for a point.
    width: number, height: number,
    -- The four corners of a rectangle as x1, y1, x2, y2, ... for `draw.polygon`. Nil for a point.
    points: { number }?,
    -- Includes inherited visibility, opacity and tint alpha. Hidden objects are still queryable.
    visible: boolean,
    -- Custom JSON values by name. File paths and object IDs are data, not resolved references.
    properties: { [string]: any },
}

export type TileObjectOptions = {
    -- Map draw origin, after scaling. Default {0, 0}. A vector uses its x and y.
    origin: (vector | { number } | { x: number, y: number })?,
    -- Same positive scale as draw.tilemap. Default 1.
    scale: number?,
}

-- One-based column and row of a cell.
export type TileCell = { column: number, row: number }
-- A cell of `map:reachable` with what it costs to get there.
export type TileReach = { column: number, row: number, cost: number }

export type TileWalkOptions = {
    -- Layer whose tiles `blocked` and `cost` name. Default the first one.
    layer: string?,
    -- Tile IDs nobody can enter, besides the solid ones.
    blocked: { number }?,
    -- Solid cells stop the walk. Default true.
    solid: boolean?,
    -- Cost of a step onto a tile, by its ID. Default 1.
    cost: { [number]: number }?,
    -- Also step over the corners of squares and diamonds, for 1.41 of the cost, but not past the corner of a wall.
    diagonal: boolean?,
    -- Give up on paths that cost more.
    max_cost: number?,
    -- Give up after looking at so many cells. Default 200000.
    max_cells: number?,
}

declare extern type Tilemap with
    columns: number
    rows: number
    -- Size of the whole map in pixels.
    width: number
    height: number
    -- Size of the box around one cell.
    tile_width: number
    tile_height: number
    orientation: "orthogonal" | "isometric" | "staggered" | "hexagonal"
    -- Which way every second line is moved: "y" moves rows, "x" moves columns. Nil on square and isometric maps.
    stagger_axis: ("x" | "y")?
    -- Whether the odd or the even lines are moved, counted from 0 as Tiled does.
    stagger_index: ("odd" | "even")?
    -- Length of the straight side of a hexagon, 0 on other maps.
    side_length: number
    -- Tile layers only. Object layers have their own index and never change map:get's default layer.
    layers: { string }
    -- Full Tiled object-layer paths in source order. Empty on Tilemap.new.
    object_layers: { string }
    -- Points and axis-aligned rectangles in file order. Group and layer offsets are applied before scale and origin.
    function objects(self, layer: string, opts: TileObjectOptions?): { TileObject }
    -- Look up a unique name or numeric Tiled ID. Missing or unsupported objects return nil; ambiguous matches are errors.
    function object(self, layer: string, nameOrId: string | number, opts: TileObjectOptions?): TileObject?
    -- One-based column and row. A Tiled layer with spark.markers=true remains readable by name.
    function get(self, column: number, row: number, layer: string?): number
    function set(self, column: number, row: number, tile: number, layer: string?): ()
    -- The cell at a point of the map in pixels.
    function cell(self, x: number, y: number): (number, number)
    -- The middle of a cell, in map pixels or where `opts` place the map.
    function cell_center(self, column: number, row: number, opts: TileObjectOptions?): (number, number)
    -- The outline of a cell as x1, y1, x2, y2, ... clockwise, for `draw.polygon`.
    function cell_corners(self, column: number, row: number, opts: TileObjectOptions?): { number }
    -- Cells that share a side: 4, or 6 on a hexagonal map, clockwise from the top. `diagonal` adds the 4 at the corners.
    -- Cells outside a finite map are left out.
    function neighbors(self, column: number, row: number, opts: { diagonal: boolean? }?): { TileCell }
    -- Steps between two cells on an empty map.
    function distance(self, column: number, row: number, to_column: number, to_row: number, opts: { diagonal: boolean? }?): number
    -- The cells of a straight line, both ends included.
    function line(self, column: number, row: number, to_column: number, to_row: number): { TileCell }
    -- The cells within so many steps, the middle included. At most 500 steps.
    function range(self, column: number, row: number, steps: number, opts: { diagonal: boolean? }?): { TileCell }
    -- The cells of a layer with this tile, or with one of these tiles.
    function find(self, tile: number | { number }, layer: string?): { TileCell }
    -- The cheapest way around walls, both ends included, and its cost. Nil when there is none.
    function path(self, column: number, row: number, to_column: number, to_row: number, opts: TileWalkOptions?): ({ TileCell }?, number?)
    -- Where a unit can go for a cost, nearest first. The first cell is its own, with cost 0.
    function reachable(self, column: number, row: number, cost: number, opts: TileWalkOptions?): { TileReach }
    -- Shows `frames` one after another wherever `tile` is drawn. `seconds` is one time for all of them or a list. Nil frames
    -- stop it. Animations made in Tiled play without this.
    function animate(self, tile: number, frames: { number }?, seconds: (number | { number })?): ()
    function solid(self, column: number, row: number): boolean
    function set_solid(self, tile: number, on: boolean): ()
    -- Replace the object's static XY body with merged solid cells. Marker layers require an explicit layer. Returns the number of shapes.
    function collide2d(self, object: Object, opts: { scale: number?, layer: string?, collision_layer: string?, sensor: boolean?, friction: number? }?): number
    -- Update this cell and those around it. `variants[mask]` selects a tile; mask bits are N, E, S, W, NE, SE, SW, NW.
    -- North of an isometric or staggered cell is its upper right side. Hexagons have 6 bits, clockwise from the top.
    function autotile(self, column: number, row: number, connected: { number }, variants: { [number]: number }, layer: string?): number
    function move(self, x: number, y: number, w: number, h: number, dx: number, dy: number): (number, number, { left: boolean, right: boolean, up: boolean, down: boolean })
end

declare extern type Timer with
    active: boolean
    paused: boolean
    remaining: number
    function cancel(self): ()
    function pause(self): ()
    function resume(self): ()
end

declare extern type Task with
    status: "running" | "waiting" | "done" | "cancelled" | "failed"
    alive: boolean
    function cancel(self): ()
end

declare extern type Listener with
    active: boolean
    function off(self): ()
end

declare extern type Tween with
    active: boolean
    finished: boolean
    function cancel(self): ()
end

declare extern type Timeline with
    active: boolean
    finished: boolean
    paused: boolean
    time: number
    duration: number
    function pause(self): ()
    function resume(self): ()
    function cancel(self): boolean
end

export type TimelineCue = { at: number?, action: (() -> ())?, target: any?, to: { [string]: any }?, duration: number? }

-- A camera move, or a cut for zero duration. Choose either a rotation or a live point of interest.
export type CameraShot = {
    position: vector?,
    rotation: vector?,
    fov: number?,
    look_at: (vector | Object)?,
}

-- Create cues for timeline(). Times and optional playback lengths are in game seconds.
declare Cutscene: {
    camera: (at: number, shot: CameraShot, duration: number?) -> TimelineCue,
    -- Starts from the beginning and plays once by default. Supply a duration when looping.
    animation: (at: number, actor: Object, clip: string, opts: PlayOptions?, duration: number?) -> TimelineCue,
    -- A duration stops this particular sound, not its bus. Required when looping.
    audio: (at: number, path: string, opts: SoundOptions?, duration: number?) -> TimelineCue,
    event: (at: number, name: string, ...any) -> TimelineCue,
}

declare extern type Joint with
    alive: boolean
    function remove(self): boolean
    function set_motor(self, speed: number?, force: number?): ()
    -- Changes one axis of a joint with `type = "axes"`.
    function set_axis(self, axis: "x" | "y" | "z" | "rx" | "ry" | "rz", rule: JointAxis): ()
end

-- A chain of capsule bodies joined by ball joints, drawn as one smooth tube.
declare extern type Rope with
    -- Rest length in metres; write it to winch the rope in or let it out.
    length: number
    -- Force the chain transmitted in the last fixed step, in newtons.
    tension: number
    alive: boolean
    -- Severs the joint at `index` (0..=segments); everything past it falls. Default: the load joint.
    function cut(self, index: number?): ()
    -- Destroys the whole rope; false when the handle is already gone.
    function remove(self): boolean
end

-- A dynamic body per skin joint and a cone joint between each bone and its parent bone.
declare extern type Ragdoll with
    root: Object
    -- The bodies still simulated, in skin order; empty after recover() (the bones return to the animation).
    bodies: { Object }
    -- The joints still holding the bones; empty after recover().
    joints: { Joint }
    settled: boolean
    -- 0 = limp, 1 = full torque; drives bones toward the animation pose (stiffens a fall; it cannot stand the doll up).
    function drive(self, strength: number): ()
    -- Removes the bodies and blends to the pose over `seconds`; clips resume afterwards.
    function recover(self, seconds: number): ()
end

-- A stateful character controller on a kinematic capsule: gravity, steps, slopes, moving platforms, jump timing
-- (coyote time and buffering), air control and crouching.
declare extern type Character with
    object: Object
    -- Standing on something after the last move.
    grounded: boolean
    -- Normal of the ground (world up while airborne).
    ground_normal: vector
    -- World velocity in m/s.
    velocity: vector
    -- The kinematic or dynamic body the character stands on (moves and turns with it).
    on_platform: Object?
    crouching: boolean
    -- Capsule height currently used, in meters (the standing or crouching height).
    height: number
    -- How it moves now.
    moving: "walking" | "climbing" | "swimming"
    -- Share of the capsule under water, 0..1.
    in_water: number
    -- What it stands on, whatever its body type.
    ground: Object?
    -- What the ground is made of (see `physics.surface`).
    surface: string?
    -- The object it climbs.
    ladder: Object?
    -- Its up axis. Writing turns the character: set it to the opposite of the gravity to walk around a planet.
    up: vector
    -- Moves with `direction` (length 0..1, 1 = full speed) for `dt` seconds. Returns the actual world movement
    -- and whether the character is grounded afterwards. Call once per fixed_update with the fixed step.
    function move(self, direction: vector, dt: number): (vector, boolean)
    -- Remembers a jump for `jump_buffer` seconds; it fires on the next grounded (or coyote-time) move.
    function jump(self): ()
    -- Crouches (default) or stands up. Returns whether the state was reached: standing up is refused under a ceiling.
    function crouch(self, on: boolean?): boolean
    -- Replaces the velocity (a teleport, an external impulse); the terminal velocity still caps the fall.
    function set_velocity(self, v: vector): ()
    -- True once for every `length` metres walked on the ground: the moment to play a step.
    function footstep(self, length: number): boolean
    -- Falls through the `one_way` platform it stands on.
    function drop(self): ()
    -- Lets go of a ladder.
    function let_go(self): ()
end

declare extern type Joint2d with
    -- false as soon as either object is destroyed, without waiting for the next step
    alive: boolean
    function remove(self): boolean
    function set_motor(self, speed: number?, force: number?): ()
end

-- A water volume returned by `physics.water`. It pushes and drags dynamic bodies that overlap it and carries them with
-- its flow.
declare extern type Water with
    -- Height of the base surface in metres, without waves. Writing moves the water.
    level: number
    -- Velocity of the water itself in m/s; writing changes it for the next step.
    flow: vector
    -- False after `remove()` or a world reset.
    alive: boolean
    -- Changes how the surface is drawn; false or nil hides it. Write only.
    look: (boolean | WaterLook)?
    -- The camera is below the surface: a moment for a muffled sound or a breath meter. Read-only.
    camera_inside: boolean
    -- Top surface height at (x, z) with waves, at the current fixed step.
    function height(self, x: number, z: number): number
    -- Removes the volume. A later read or write through this handle is a stale-handle error.
    function remove(self): boolean
end

-- A sound from `sound.synth`. What is set changes while it plays, without a click.
declare extern type Synth with
    sound: Sound
    playing: boolean
    frequency: Pitch
    cutoff: number
    -- how much the second sine bends the first
    fm: number
    -- The key is let go: the sound ends within the release time of the patch.
    function release(self): ()
    function stop(self, fade: number?): ()
end
declare extern type Sound with
    playing: boolean
    -- Pause or resume this voice without touching the rest of its mixer bus.
    function pause(self, fade: number?): ()
    function resume(self, fade: number?): ()
    function stop(self, fade: number?): ()
    function set_volume(self, volume: number, fade: number?): ()
    function set_pitch(self, pitch: number, fade: number?): ()
    function set_pan(self, pan: number): ()
    -- Moves a 3D sound (one played with `at`); a 2D sound rejects this with an error.
    function set_position(self, at: vector | Object): ()
end

-- The reverb the listener gets inside a box (`sound.reverb_zone`). Its edge fades over 3 metres, so walking from
-- one zone into another crossfades their presets instead of switching.
declare extern type ReverbZone with
    -- share of the reverb inside the box, 0..1 (read/write)
    mix: number
    -- "hall" | "room" | "cave" | "outdoor" (read), nil for walls of your own
    preset: string?
    decay: number
    damping: number
    -- removes the zone; later reads on this handle are errors
    function remove(self): ()
end

-- Music from `sound.music`. `on("music_beat", fn(music, bar, beat))` hears every beat.
declare extern type Music with
    section: string
    -- both count from 1
    bar: number
    beat: number
    playing: boolean
    -- Goes to a section "now", on the next "beat", on the next "bar" (default) or at the "end" of this one. `stinger` is
    -- a sound that plays over the change. Asking again before it happens replaces the order.
    function go(self, section: string, opts: { at: ("now" | "beat" | "bar" | "end")?, fade: number?, stinger: string? }?): ()
    -- Volume of a layer, in this and every later section that has it.
    function layer(self, name: string, volume: number, fade: number?): ()
    function set_volume(self, volume: number, fade: number?): ()
    function pause(self, fade: number?): ()
    function resume(self, fade: number?): ()
    function stop(self, fade: number?): ()
end

-- The level of an object's `blocks` component (`obj:blocks()`). Cells are vectors of whole numbers.
declare extern type BlockLevel with
    palette: string
    cell: vector
    shadows: boolean
    distance: number
    -- Filled cells.
    read count: number
    -- Why pieces are missing; empty when all is well.
    read problems: { string }
    -- The piece in a cell and its turn, or nil.
    function get(self, cell: vector): (string?, number?)
    -- Puts a piece into a cell; nil empties it. Returns whether something changed.
    function set(self, cell: vector, piece: string?, turn: number?): boolean
    -- Fills the box between two cells, both included. Returns how many cells changed.
    function fill(self, from: vector, to: vector, piece: string?, turn: number?): number
    -- Many cells at once: all of them or, after an error, none. Without `piece` a cell is emptied.
    function set_many(self, cells: { { cell: vector, piece: string?, turn: number? } }): number
    -- Puts another piece wherever `old` stands; nil removes them.
    function replace(self, old: string, new: string?): number
    function clear(self): ()
    -- The filled cells, all of them or those of one piece or inside a box.
    function cells(self, opts: { piece: string?, min: vector?, max: vector? }?): { BlockCell }
    -- Lowest and highest filled cell; nil when there is none.
    function bounds(self): (vector?, vector?)
    -- The cell around a point of the world, and the middle of a cell in the world.
    function cell_at(self, point: vector): vector
    function position(self, cell: vector): vector
    -- The first piece a ray meets (default 1000 m). `floor` also accepts the plane below that layer of cells, for building on
    -- empty ground; `whole` takes a piece for the whole box of its cell.
    function raycast(self, origin: vector, dir: vector, max: number?, opts: { floor: number?, whole: boolean? }?): BlockHit?
    -- Names of the pieces in the palette.
    function pieces(self): { string }
    -- The cells as text, for saves and the network.
    function to_text(self): string
    function from_text(self, text: string): ()
end

-- A form of flat faces, made by `Solid`. It is a value to work on: an object shows what it was given last. Faces and points
-- are counted from 1, and a face keeps its number while others are added. A change that cannot be made is an error and
-- leaves the shape as it was. Angles are radians.
declare extern type SolidShape with
    -- How many faces there are.
    read faces: number
    read points: { vector }
    -- Whether there are no holes, so that it has an inside. Only such a shape joins and cuts well.
    read closed: boolean
    function normal(self, face: number): vector
    function center(self, face: number): vector
    -- Numbers of the points of a face, counter-clockwise from outside.
    function corners(self, face: number): { number }
    -- Faces that look in a direction, up to `angle` away from it (default 0.1).
    function facing(self, dir: vector, angle: number?): { number }
    -- The first face a ray meets from outside, and how far it is. In the space of the shape.
    function raycast(self, origin: vector, dir: vector): (number?, number?)
    function bounds(self): (vector?, vector?)
    -- Moves faces out (or in with a negative number); the faces next to them follow.
    function push(self, faces: number | { number }, distance: number): ()
    -- Pulls faces out with new sides around them.
    function extrude(self, faces: number | { number }, distance: number): ()
    -- Draws a smaller face inside of a face, with a frame around it.
    function inset(self, faces: number | { number }, amount: number): ()
    -- Splits the faces that a plane goes through, without changing the form.
    function split(self, point: vector, normal: vector): ()
    -- Cuts off what lies in front of a plane and closes the cut.
    function slice(self, point: vector, normal: vector): ()
    -- Leaves walls of this thickness with an empty room inside.
    function hollow(self, wall: number): ()
    function delete(self, faces: number | { number }): ()
    -- Closes holes with a face each and returns how many there were.
    function fill(self): number
    -- Turns the shape inside out.
    function flip(self): ()
    function move_point(self, point: number, by: vector): ()
    function transform(self, position: vector?, rotation: vector?, scale: (number | vector)?): ()
    -- Adds the faces of another shape. To really join two bodies use objects with `mode = "join"`.
    function append(self, other: SolidShape): ()
    -- Which material faces have: 0 = that of the object, 1 = the first of `paints` and so on.
    function paint(self, faces: number | { number }, paint: number): ()
    -- How the texture lies on faces: moved (metres), turned and scaled.
    function texture(self, faces: number | { number }, opts: { shift: (vector | { number })?, turn: number?, scale: (vector | { number })? }): ()
    function copy(self): SolidShape
    -- A mesh for anything that takes one, in one material.
    function mesh(self, tile: number?, smooth: number?): Mesh
    -- The shape as text, for saves and the network (see `Solid.from_text`).
    function to_text(self): string
end

-- The `solid` component of an object (`obj:solid()`).
declare extern type SolidPart with
    -- A copy. Assign it after a change, or use `edit`.
    shape: SolidShape
    mode: "separate" | "join" | "cut" | "common"
    tile: number
    smooth: number
    paints: { SolidPaint }
    -- Why joining or cutting failed; nil when all is well.
    read problem: string?
    -- Changes the shape: `s:edit(function(shape) shape:extrude(1, 2) end)`.
    function edit(self, change: (shape: SolidShape) -> ()): ()
    -- The first side a ray of the world meets, those made by cuts included (default 1000 m).
    function raycast(self, origin: vector, dir: vector, max: number?): SolidHit?
    -- Makes the solid and all that joins and cuts it one shape, and destroys those children.
    function bake(self): ()
end

-- The player of an object's `sound` component (`obj:sound()`).
declare extern type SoundEmitter with
    playing: boolean
    volume: number
    pitch: number
    -- What it plays now.
    voice: Sound?
    function play(self): ()
    function stop(self, fade: number?): ()
end

declare extern type Playlist with
    index: number
    playing: boolean
    paused: boolean
    function play(self): ()
    function stop(self, fade: number?): ()
    function pause(self, fade: number?): ()
    function resume(self, fade: number?): ()
    function next(self): ()
    function destroy(self, fade: number?): ()
end

declare extern type Bus with
    name: string
    volume: number
    paused: boolean
    -- Most sounds at once on this bus; nil = only `sound.max_voices` counts.
    max_voices: number?
    -- Goes down to `to` (0..1, default 0.35) while something can be heard on the other bus, in `attack` seconds (0.15); it
    -- comes back in `release` seconds (0.8), `hold` seconds after the last sound (0.3). `false` ends it.
    function duck(self, under: string | Bus, how: (false | { to: number?, attack: number?, hold: number?, release: number? })?): ()
    -- Frequencies are Hz, gains and compressor threshold are dB, attack/release are seconds.
    function effects(self, effects: { lowpass: (number | boolean)?, reverb: number?, room: number?, compressor_threshold: number?, compressor_ratio: number?, compressor_attack: number?, compressor_release: number?, compressor_makeup: number?, eq_low: number?, eq_mid: number?, eq_high: number?, eq_low_frequency: number?, eq_mid_frequency: number?, eq_high_frequency: number?, eq_mid_q: number?, delay_time: number?, delay_feedback: number?, delay_mix: number?, chorus_rate: number?, chorus_depth: number?, chorus_mix: number?, phaser_rate: number?, phaser_feedback: number?, phaser_mix: number?, distortion_drive: number?, distortion_mix: number?, pitch_shift: number?, limiter: (number | false)? }, fade: number?): ()
    function set_volume(self, volume: number, fade: number?): ()
    function pause(self, fade: number?): ()
    function resume(self, fade: number?): ()
    function stop(self, fade: number?): ()
end

declare extern type LightRef with
    -- @generated components begin
    -- Point, spot or rectangle (Luau: `light.type`, `"point"` / `"spot"` / `"rect"`).
    type: "point" | "spot" | "rect"
    -- Light color.
    color: Color
    -- Brightness multiplier (0 = off). Must be 0 or more.
    -- At least 0.
    intensity: number
    -- Distance in meters where the light has faded out completely. Must be 0.01 m or more.
    -- At least 0.01 m.
    range: number
    -- Casts shadows (see `RenderSettings::light_shadows`).
    shadows: boolean
    -- Render layers the light works on, one bit each: it lights, and takes shadows from, only objects that share a
    -- layer with it (`Material::layers`).
    layers: number
    -- Picture the light is multiplied by, like a slide in a projector: stretched over the cone of a spot light, wrapped
    -- around a point light (longitude / latitude), shown on the face of a rectangle light.
    cookie: Texture?
    -- Measured distribution of a real lamp, loaded from an `.ies` file: how bright the light is in each direction.
    profile: Texture?
    -- The light of this lamp on what stands still comes from `graphics.lightmap`, shadows included: many such lamps
    -- cost little. Things that move are still lit live.
    baked: boolean
    -- Full cone angle of a spot light in degrees, 1 to 179 (new spot lights: 45).
    -- Used by "spot".
    -- Reads `nil` on a point light.
    angle: number?
    -- 0..1 = blurry edge.
    -- Range 0 to 1.
    -- Used by "spot".
    -- Reads `nil` on a point light.
    softness: number?
    -- Side along the object's X in meters.
    -- Range 0.01 to 1000 m.
    -- Used by "rect".
    -- Reads `nil` on a point light.
    width: number?
    -- Side along the object's Y in meters.
    -- Range 0.01 to 1000 m.
    -- Used by "rect".
    -- Reads `nil` on a point light.
    height: number?
    -- @generated components end
end

-- A state that others name as their `parent` is a group: it plays nothing itself, `start` is the state it begins in, and
-- with `remember` it goes on in the state it was left in.
export type AnimStates = { [string]: string | {
    clip: string?, blend: any?, blend2d: any?, speed: number?, loop: boolean?,
    parent: string?, start: string?, remember: boolean?,
} }
export type AnimTransition = { from: string?, to: string, when: (string | { string })?, after: number?, fade: number?, inertial: boolean? }
export type AnimSpec = { initial: string, states: AnimStates, transitions: { AnimTransition }?, triggers: { string }? }
-- Bones that swing after the body: hair, tails, coats, straps. `bone` is the first one; all bones below it swing too.
export type SpringBonesSpec = {
    bone: string,
    -- Swings per second back to the animation (0 to 15).
    stiffness: number?,
    -- 0 = a swing never dies out, 1 = it does not swing over.
    damping: number?,
    -- World-space pull (m/s2).
    gravity: vector?,
    -- Thickness of the bones for `balls` (m).
    radius: number?,
    -- Balls on bones that the chain does not enter.
    balls: { { bone: string, offset: vector?, radius: number? } }?,
    -- Share of the swing that is applied, 0 to 1.
    weight: number?,
}
-- A bone that follows another bone of the model or, when the model has no bone of that name, an object of the scene.
export type BoneConstraintSpec = {
    bone: string,
    source: string,
    -- Default "copy". "aim" turns `axis` of the bone to the source by at most `limit` radians; "twist" takes only the turn
    -- around `axis`.
    rule: ("copy" | "copy_position" | "copy_rotation" | "copy_scale" | { type: "aim", axis: vector?, limit: number? } | { type: "twist", axis: vector? })?,
    -- 0 to 1.
    weight: number?,
    -- Keeps the distance and the turn of the rest pose.
    keep_offset: boolean?,
}
-- One track of a sequence. `target` is the name of an object; without it the track moves the owner.
export type SequenceTrackSpec = {
    target: string?,
    muted: boolean?,
    kind:
        { type: "property", property: string, keys: { { time: number, value: { number }, ease: ("smooth" | "linear" | "hold" | "in" | "out" | "in_out")? } } }
        | { type: "clips", cues: { { time: number, clip: string, fade: number?, speed: number?, looping: boolean? } } }
        | { type: "sounds", cues: { { time: number, path: string, volume: number?, range: number? } } }
        | { type: "events", cues: { { time: number, name: string, text: string? } } }
        | { type: "cameras", cues: { { time: number, camera: string?, blend: number? } } },
}
export type SequenceSpec = {
    -- Seconds; absent = up to the last key.
    duration: number?,
    autoplay: boolean?,
    looping: boolean?,
    speed: number?,
    tracks: { SequenceTrackSpec }?,
}
export type FootChain = { upper: string, lower: string, tip: string }
-- Automatic foot placement: rays from each animated foot find the ground; feet are planted on it (foot_height above),
-- tilted to its slope, and the pelvis lowers so the far leg reaches. A foot with no ground within max_step stays as animated.
export type FootIkSpec = {
    left: FootChain?,
    right: FootChain?,
    -- bone lowered by the larger foot drop (usually the hips)
    pelvis: string?,
    -- meters a foot may be moved up or down to reach the ground (default 0.5)
    max_step: number?,
    -- meters from the ground to the tip bone (default 0.08)
    foot_height: number?,
    -- 0..1 share of the planted pose (default 1)
    weight: number?,
    -- collision layer(s) that count as ground (default all)
    layers: (string | { string })?,
}
export type BodyIkTarget = { bone: string, target: vector | Object, weight: number? }
export type FullBodyIkSpec = {
    root: string, targets: { BodyIkTarget }, max_shift: number?, limit: number?, iterations: number?,
}
export type MotionMatchingSpec = {
    -- clips the pose database is built from (animation names)
    clips: { string },
    -- bones whose places and speeds are compared (model node names, e.g. the feet and the hips)
    features: { string },
    -- seconds ahead where the future path is compared (ascending, e.g. { 0.33, 0.66, 1 })
    trajectory: { number },
    -- bone whose movement is the path (default: "root", then "hips", then the first bone a clip moves)
    root: string?,
    -- seconds between database poses (default 1/30)
    sample: number?,
    -- seconds between searches (default 0.1)
    search: number?,
    -- seconds to blend to a matched pose (default 0.15)
    blend: number?,
}
export type IkSpec = {
    target: (vector | Object)?, weight: number?,
    upper: string?, lower: string?, tip: string?, pole: (vector | Object)?,
    bone: string?, axis: vector?, limit: number?,
    -- the first bone of a chain of any length that ends at `tip` (up to 128 bones)
    root: string?,
    -- lays the chain `root`..`tip` along this curve in place of `target`; the curve is read at the call
    spline: Spline?,
    -- metres from the start of the spline to the first bone (default 0)
    offset: number?,
    -- radians the chain turns about the spline from its first bone to its last (default 0)
    twist: number?,
}
export type ParticleSpec = {
    -- Particles per second.
    -- Default 20.
    rate: number?,
    -- Seconds a particle lives: one number or `{ min, max }`.
    -- Default 1.
    life: (number | { number })?,
    -- Speed along `direction` (m/s): one number or `{ min, max }`.
    -- Unit: m/s. Default 1.
    speed: (number | { number })?,
    -- Object space.
    -- Default vec3(0, 1, 0).
    direction: vector?,
    -- Half angle of the cone around `direction` (pi = everywhere): degrees in a scene file, radians here.
    -- Default 0.4.
    spread: number?,
    -- Emit shape: a radius (sphere) or a box size, as a vector.
    -- Default a point.
    shape: (number | vector)?,
    -- Added to the velocity every second (m/s2).
    -- Default vec3(0, 0, 0).
    gravity: vector?,
    -- Share of the velocity lost per second.
    -- Default 0.
    drag: number?,
    -- Size at birth and at death (m): one number or `{ birth, death }` (they need not be sorted).
    -- Default 0.2.
    size: (number | { number })?,
    -- Color at birth and at death, `{ from, to }`: exactly two colors (a scene file writes `{ start = ..., end = ... }`); one
    -- color fades to transparent.
    -- Default white, fading to transparent.
    color: any?,
    -- Angular speed in radians per second. A pair gives a random range.
    -- Default 0.
    spin: (number | { number })?,
    -- Blending with the background.
    -- Default "alpha".
    blend: ("alpha" | "additive")?,
    -- Texture or image path; a scene file saves the project path.
    -- No texture = a generated soft round sprite.
    -- Default none.
    texture: (Texture | string)?,
    -- Columns and rows of the texture, `{ columns, rows }` (1 to 64; a scene file writes `{ columns = ..., rows = ... }`):
    -- the cells play over the life of a particle.
    -- Default { 1, 1 }.
    grid: { number }?,
    -- Particles move with the object.
    -- Default false.
    ["local"]: boolean?,
    -- Most particles alive (clamped at 20000).
    -- Default 1000.
    max: number?,
    -- Seconds the emitter works; absent = until stopped.
    -- Default until stopped.
    duration: number?,
    -- Seed of the random numbers: the same seed makes the same particles every run.
    -- Default 0.
    seed: number?,
    -- Multiplies `size` over the life: `{ { 0, 0.2 }, { 0.3, 1 }, { 1, 0 } }` = share of the life, factor.
    -- Default nothing changes.
    size_curve: { { number } }?,
    -- Colors over the life, instead of `color`: a list of colors spread evenly, or of `{ at = 0..1, color = ... }`.
    -- Default none.
    colors: { any }?,
    -- What a particle looks like. "ribbon" draws one band through all of them; a mesh is a model path, "box", "sphere"
    -- or "shard".
    -- Default "sprite".
    style: ("sprite" | "flat" | "ribbon" | { type: "streak", length: number? } | { type: "mesh", model: string })?,
    -- Lamps and the sun light the particles.
    -- Default false.
    lit: boolean?,
    -- Forces in the space the particles move in. `radius` 0 = everywhere; "field" is an `.fga` vector field.
    -- Default none.
    forces: { ParticleForce }?,
    -- Particles hit the bodies of the world; `true` = the usual collision.
    -- Default false.
    collide: (boolean | { bounce: number?, friction: number?, radius: number?, wear: number? })?,
    -- Child objects with emitters that these particles feed; "alive" makes `count` a second for each particle.
    -- Default none.
    children: { { emitter: string, on: ("birth" | "death" | "hit" | "alive")?, count: number?, inherit: number? } }?,
    -- Lamps a few of the particles carry.
    -- Default none.
    light: { intensity: number?, range: number?, count: number? }?,
}
export type ParticleForce =
    { type: "pull", at: vector?, strength: number?, radius: number? }
    | { type: "vortex", at: vector?, axis: vector?, strength: number?, inward: number?, radius: number? }
    | { type: "turbulence", strength: number?, size: number?, speed: number? }
    | { type: "wind", strength: number? }
    | { type: "field", file: string, size: vector?, strength: number? }
declare extern type Particles with
    -- Paused or running; the saved emitter starts running.
    emitting: boolean
    -- Writes the `particles.rate` field of the component, so the scene keeps the new rate.
    rate: number
    -- Particles alive right now, including the ones fading after their owner was destroyed.
    count: number
    -- Requires a live emitter. Bursts and writes to emitting or rate fail after its owner is gone.
    function burst(self, count: number): ()
    -- True when persistent simulation was requested. Does not require a GPU in a headless game.
    compute: boolean
    -- Switch modes on the next particle update. Preserves live particles, pending bursts and the random stream.
    function set_compute(self, enabled: boolean): ()
    -- Emits once. True selects a vertex-simulated burst; false keeps the current mode or means no births.
    function burst_gpu(self, count: number): boolean
    -- Removes the component (and its particles); false when the object has none.
    function remove(self): boolean
end

-- The player of an object's `sequence` component (`obj:sequence()`).
declare extern type SequencePlayer with
    playing: boolean
    -- Seconds from the start; `seek` moves it.
    time: number
    duration: number
    speed: number
    looping: boolean
    -- From the start, or on from where it was paused.
    function play(self): ()
    function pause(self): ()
    -- Back to the start; what the tracks moved stays where it is.
    function stop(self): ()
    function seek(self, time: number): ()
end

-- A 2D emitter in canvas coordinates: virtual pixels, Y down. Distances are pixels, times seconds. `particles2d.emit`
-- makes one; it is simulated every frame and drawn after `render()`.
declare particles2d: {
    -- x, y = position. `direction` is an angle in radians (0 = right, pi/2 = down) or a vector; particles are born
    -- in a cone of half-angle `spread` around it and within `radius` pixels. `color` is `{ from, to }` (two colors).
    -- `layer` defaults to "scene" when that layer already has vertices, else "ui". At most 4000 particles, or a million
    -- with `gpu = true`, where the graphics card moves them; `texture`, `blend`, `angle` and `spin` work only there.
    emit: (spec: {
        x: number?, y: number?, rate: number?, life: (number | { number })?, speed: (number | { number })?,
        direction: (number | vector)?, spread: number?, radius: number?, gravity: (number | vector)?, drag: number?,
        size: (number | { number })?, color: any?, max: number?, duration: number?, seed: number?,
        layer: ("ui" | "scene")?, gpu: boolean?, texture: (string | Texture)?, blend: ("alpha" | "additive")?,
        angle: (number | { number })?, spin: (number | { number })?,
    }) -> Emitter2d,
    -- Removes every emitter.
    clear: () -> (),
}

-- A running 2D emitter.
declare extern type Emitter2d with
    -- Particles alive right now.
    count: number
    -- Paused or running; `false` lets the live particles finish.
    emitting: boolean
    -- Emitter position in canvas coordinates.
    x: number
    y: number
    -- Particles per second.
    rate: number
    function burst(self, count: number): ()
    -- Stops making new particles; the live ones finish, then the emitter is removed.
    function stop(self): ()
    -- Removes the emitter and its particles now; false when it is already gone.
    function remove(self): boolean
end

-- A 2D skeleton loaded from JSON: bones (name, parent?, x, y, rotation, length) and animations
-- (duration, looped?, tracks = { { bone, keys = { { time, x?, y?, rotation? } } } }). Parents must come first.
declare Skeleton2d: {
    load: (path: string) -> Skeleton2d,
}
declare extern type Skeleton2d with
    function tostring(self): string
end

declare extern type Object with
    id: number
    -- shortcuts for position.x / .y / .z
    x: number
    y: number
    z: number
    -- The same turn as a Quat, without the jumps of Euler angles; Euler angles are taken too.
    quat: Quat
    material: Material?
    -- The current parent, or nil for a root. Not a liveness test: use `exists()`.
    parent: Object?
    light: LightRef?
    -- text of a label made by `label(...)`; nil for other objects
    text: string?
    -- changes how a label looks: any key of LabelOptions, and `text`
    function set_label(self, opts: { [string]: any }): ()
    -- path of the attached object script (nil = none); assigning a path attaches it, nil detaches it
    script: string?
    -- labels for finding objects (see `find_all_tagged`): reading returns a new list, assigning replaces the tags (nil = none)
    tags: { string }
    -- physics (see "Physics"): `nil` / false removes the body; the scalars (mass, velocity, ...) are generated below
    body: BodyType?

    -- fields generated from the component registry (transform, material, mesh, body)

    -- @generated components begin
    -- Name shown in the hierarchy and used by `find(name)`.
    name: string
    -- Drawn (children inherit it being off).
    -- Default true.
    visible: boolean
    -- Position in meters.
    -- Unit: m. Default vec3(0, 0, 0).
    position: vector
    -- Rotation as Euler angles in radians: (pitch, yaw, roll) = rotation around X, Y, Z, applied Y, then X, then Z. Relative to the parent.
    rotation: vector
    -- Scale per axis (1 = original size).
    -- Default vec3(1, 1, 1).
    scale: vector
    -- The mesh drawn (a runtime handle).
    -- Default "runtime:mesh/0".
    mesh: Mesh?
    -- Level of detail: from each distance on the renderer draws that mesh instead of `mesh`.
    lod: { LodLevel }
    -- Base color (multiplied with the texture).
    -- Default rgba(1, 1, 1, 1).
    color: Color
    -- Custom surface shader (`nil` = the engine default).
    shader: Shader?
    -- Up to four numbers for custom shaders (`object.data` in WGSL). Read the values as `x`, `y`, `z`, `w`, not array indices.
    -- Returns a copy with four named fields, initially all zero.
    data: { x: number, y: number, z: number, w: number }
    -- Blending with the background (see `BlendMode`).
    -- Default "auto".
    blend: BlendMode
    -- Draw back faces too (leaves, flags, planes seen from below).
    -- Default false.
    double_sided: boolean
    -- Casts a shadow from the sun (`RenderSettings::shadows`).
    -- Default true.
    cast_shadow: boolean
    -- Physically based shading. An explicit `pbr` in a spawn table takes priority over `metallic` and `roughness`.
    -- Default false.
    pbr: boolean
    -- 0 = dielectric (plastic, wood, stone), 1 = metal. Assigning this field clamps it to 0..1 and enables PBR.
    -- Range 0 to 1. Default 0.
    metallic: number
    -- 0 = mirror-smooth, 1 = fully rough. Assigning this field clamps it to 0..1 and enables PBR.
    -- Range 0 to 1. Default 0.5.
    roughness: number
    -- Light the surface emits by itself, added after lighting (black = none). Works in every mode.
    -- Default rgba(0, 0, 0, 1).
    emissive: Color
    -- Tangent-space normal map (OpenGL convention: green points along +V). Works with and without `pbr`.
    normal_map: Texture?
    -- Packed surface data (used when `pbr` is on): R = ambient occlusion, G = roughness, B = metallic; each is
    -- multiplied with `roughness` / `metallic`. Like the normal map it holds data, not colors.
    orm_map: Texture?
    -- Where the surface emits light: multiplied with `emissive` (so set `emissive` too, usually white). Colors.
    emissive_map: Texture?
    -- Opaque surfaces: pixels with less alpha are cut out (leaves, fences). Blended surfaces ignore it.
    -- Range 0 to 1. Default 0.3.
    alpha_cutoff: number
    -- Render layers the object is on, one bit each (`MAX_RENDER_LAYERS` of them): a camera draws, a light lights and a
    -- decal marks only objects that share a layer with it.
    -- Default 1048575.
    render_layers: number
    -- A flat surface that shows the scene exactly: a mirror, a polished floor, still water. The scene is drawn once more
    -- for it (see `RenderSettings::mirrors`). Only on flat meshes with a low roughness, when `pbr` is on.
    -- Default false.
    mirror: boolean
    -- A thin film over the surface whose reflection changes color with the angle: soap bubbles, petrol on water, beetles,
    -- tempered steel. 0 = none, 1 = full. Used when `pbr` is on.
    -- Range 0 to 1. Default 0.
    iridescence: number
    -- Thickness of that film in nanometres. It sets the colors: 100 to 300 pale gold and blue, 300 to 600 vivid, above
    -- 1000 pink and green bands.
    -- Range 0 to 2000. Default 400.
    iridescence_thickness: number
    -- Index of refraction of that film (1.33 = water and soap, 1.5 = oil and lacquer).
    -- Range 1 to 3. Default 1.33.
    iridescence_ior: number
    -- Stretches highlights along one direction of the surface: brushed metal, hair, a vinyl record. -1..1, 0 = round
    -- highlights; positive stretches them along the texture's U, negative along V. Used when `pbr` is on.
    -- Range -1 to 1. Default 0.
    anisotropy: number
    -- Turns the stretch direction counter-clockwise from the texture's U, radians.
    anisotropy_rotation: number
    -- Relief of the surface (R, 1 = on the surface, 0 = deepest): bricks and cobbles that hide each other when seen from
    -- the side, without more triangles. Its depth is `Self::height_scale`.
    height_map: Texture?
    -- Depth of the height map as a share of one texture repeat (0.05 = a 5 cm deep joint on a 1 m tile).
    -- Range 0 to 0.5. Default 0.05.
    height_scale: number
    -- Fine color repeated `Self::detail_tiling` times over the surface, for what the base texture is too coarse to
    -- show up close. Middle gray changes nothing, darker darkens, brighter brightens.
    detail_map: Texture?
    -- Fine relief (a tangent-space normal map) at the same scale, added to the normal map.
    detail_normal_map: Texture?
    -- Repeats of the detail maps over one repeat of the base texture.
    -- Range 0.01 to 1000. Default 8.
    detail_tiling: number
    -- Strength of both detail maps, 0..1.
    -- Range 0 to 1. Default 1.
    detail_strength: number
    -- Shifts the texture, in repeats: scrolling water, a frame of a sprite sheet. Only the part after the point counts.
    -- Default vec3(0, 0, 0).
    offset: vector
    -- The object turns to the camera by itself.
    -- Default "none".
    billboard: "none" | "full" | "upright"
    -- Width of the line around the object, in pixels of a 1080 pixels high screen (0 = no outline).
    -- Range 0 to 32. Default 0.
    outline_width: number
    -- Color of the outline.
    -- Default rgba(1, 0.8, 0.2, 1).
    outline_color: Color
    -- The outline shows through whatever stands in front of the object.
    -- Default false.
    outline_through: boolean
    -- How much the wind of the scene bends the object: 0 = not at all, 1 = like grass. It bends more towards the top.
    -- Range 0 to 4. Default 0.
    wind: number
    -- Explicit mass in kg. Assigning `nil` lets the physics engine compute it from the volume (density 1).
    -- Greater than 0.
    -- Reads `nil` without a 3D body or when mass is automatic.
    mass: number?
    -- Collision layer: any name (`"player"`, `"debris"`), empty = `"default"`. Layers collide unless
    -- `Physics::set_layers_collide` says otherwise; queries can look at some layers only. At most 32 names.
    -- Reads `nil` without a 3D body.
    layer: string?
    -- Sensors detect overlaps (collision events) but don't push anything.
    -- Default false.
    sensor: boolean
    -- Multiplier of the world gravity for this body (0 = floats, negative = rises).
    -- Default 1.
    -- Reads `nil` without a 3D body.
    gravity_scale: number?
    -- Extra solver passes for this body and everything it touches, on top of the engine's own: a crane's hook or the
    -- bottom of a tall stack stays firm without making the whole world more expensive.
    -- Range 0 to 64. Default 0.
    solver_iterations: number
    -- What it is made of: a name from `surfaces.toml`. Its friction, bounce and density replace the ones here.
    surface: string
    -- Speed of the surface, in the space of the object: a conveyor belt or an escalator. The body itself stays.
    -- Unit: m/s. Default vec3(0, 0, 0).
    conveyor: vector
    -- Things pass through from below and land on top (along the object's up).
    -- Default false.
    one_way: boolean
    -- Characters climb it: a ladder, a net, ivy. It may be a sensor.
    -- Default false.
    climbable: boolean
    -- World-space velocity (m/s). Written back by the simulation; set it to change it.
    -- Unit: m/s. Default vec3(0, 0, 0).
    velocity: vector
    -- World-space angular velocity (rad/s).
    -- Unit: rad/s. Default vec3(0, 0, 0).
    angular_velocity: vector
    -- Share of the collider below a water surface (0 = dry, 1 = fully under). Written by the simulation.
    -- Range 0 to 1. Default 0.
    in_water: number
    -- @generated components end

    function rotate_x(self, angle: number): ()
    function rotate_y(self, angle: number): ()
    function rotate_z(self, angle: number): ()
    function translate(self, delta: vector): ()
    function look_at(self, target: vector | Object): ()
    function place_on(self, other: Object): ()
    function set_parent(self, parent: Object?): ()
    function children(self): { Object }
    function world_position(self): vector
    function forward(self): vector
    function right(self): vector
    function up(self): vector
    function bounds(self): (vector?, vector?)
    function size(self): vector
    function distance_to(self, other: Object | vector): number
    function exists(self): boolean
    function has_tag(self, tag: string): boolean
    -- Adds a tag (nothing happens when it is already there). Tags are non-empty strings of at most 64 bytes.
    function add_tag(self, tag: string): ()
    -- Returns whether the object had the tag.
    function remove_tag(self, tag: string): boolean
    function destroy(self): ()
    function find(self, name: string): Object?
    function paint(self, material: Material | ColorLike): ()

    -- object scripts (see "Object scripts"): `props` override the defaults the script declares
    function attach_script(self, path: string, props: { [string]: any }?): ()
    function detach_script(self): ()

    -- events and timers owned by the object
    function on(self, name: string, fn: (...any) -> ...any, opts: ListenerOptions?): Listener
    function once(self, name: string, fn: (...any) -> ...any, opts: ListenerOptions?): Listener
    function emit(self, name: string, ...: any): boolean
    function emit_later(self, name: string, ...: any): ()
    function after(self, seconds: number, fn: () -> ()): Timer
    function every(self, seconds: number, fn: (n: number) -> (), times: number?): Timer

    -- animation (glTF models)
    function play(self, clip: string, opts: PlayOptions?): ()
    function play_layer(self, name: string, clip: string, opts: { speed: number?, loop: boolean?, weight: number?, additive: boolean?, mask: { string }?, fade: number?, order: number? }?): ()
    -- fade = seconds to fade out before the layer is removed (default 0, at once)
    function stop_layer(self, name: string, fade: number?): boolean
    -- moves a playing layer's weight (0..1) over `fade` seconds; false when the object has no such layer
    function set_layer_weight(self, name: string, weight: number, fade: number?): boolean
    function morph_weights(self, node: string, weights: { number }?): { number }
    -- The mouth follows a sound, the voice of a player (0 = one's own with `voice.echo`) or the microphone ("mic"); nil
    -- closes it. An error when the model has neither morph targets with known names nor a `jaw`.
    function lips(self, speech: (Sound | number | "mic")?, opts: LipsOptions?): ()
    -- How much of each shape the mouth has now, 0..1; nil when it does not speak.
    function mouth(self): { aa: number, ee: number, ih: number, oh: number, ou: number, ss: number }?
    function stop(self, fade: number?): ()
    function is_playing(self, clip: string?): boolean
    function animation(self): string?
    function animation_time(self): number
    function set_animation_speed(self, speed: number): ()
    -- With a spec: gives the object an emitter, or replaces the one it has; the emitter is a component, so it is
    -- saved with the scene and `particles.rate` and the other paths edit it. Without a spec: the emitter the object
    -- already has, including a saved one (an error when it has none).
    function particles(self, spec: ParticleSpec?): Particles
    -- With a spec: gives the object a trail, or replaces the one it has; the trail is a component and its look is
    -- saved with the scene. Without a spec: the trail the object already has (an error when it has none).
    function trail(self, spec: TrailSpec?): Trail
    -- World-space bones of the attached 2D skeleton, by bone name (`{}` when none is attached).
    bones: { [string]: { x: number, y: number, rotation: number, length: number, tip_x: number, tip_y: number } }
    -- Attaches a 2D skeleton (Skeleton2d.load) to this object; it follows the object's x, y and Z rotation.
    function attach_skeleton2d(self, skeleton: Skeleton2d): ()
    -- Plays an animation by name from the start; nil returns to the rest pose.
    function play_skeleton2d(self, name: string?): ()
    -- Stops the animation and holds the rest pose; the skeleton stays attached.
    function stop_skeleton2d(self): ()
    -- Removes the skeleton from the object; true when it had one.
    function detach_skeleton2d(self): boolean
    -- One bone by name (same fields as `obj.bones[name]`), or nil.
    function bone(self, name: string): { x: number, y: number, rotation: number, length: number, tip_x: number, tip_y: number }?
    function animate(self, spec: AnimSpec): ()
    function set_param(self, name: string, value: number | boolean): ()
    function trigger(self, name: string): ()
    -- The innermost state that plays.
    function animation_state(self): string?
    -- True for the state that plays and for every group it is in.
    function in_animation_state(self, name: string): boolean
    -- Bones that swing after the body; replaces the list, nil removes it.
    function spring_bones(self, list: { SpringBonesSpec }?): ()
    -- Bones that follow other bones or objects, solved in the order of the list; nil removes them.
    function constrain_bones(self, list: { BoneConstraintSpec }?): ()
    -- With a spec: gives the object a sequence, or replaces it; it is a component, so the scene keeps it. Without one: the
    -- player of the sequence it has (an error when it has none). `obj:on("sequence_finished", fn)` tells when it ends.
    function sequence(self, spec: SequenceSpec?): SequencePlayer
    -- With a path, the name of a sound or a table: gives the object a sound, or replaces it. Without: the one it has.
    function sound(self, spec: (string | SoundEmitterSpec)?): SoundEmitter
    -- With the path of a palette or a table: gives the object a level of pieces, or replaces it. Without: the one it has.
    function blocks(self, spec: (string | BlocksSpec)?): BlockLevel
    -- With a shape or a table: makes the object a solid, or replaces it. Without: the one it has.
    function solid(self, spec: (SolidShape | SolidSpec)?): SolidPart
    function root_motion(self, node: string?, apply: boolean?): ()
    function root_motion_delta(self): vector
    -- guide horizontal root motion to a world-space target over a positive duration; nil cancels
    function motion_warp(self, target: vector?, seconds: number?): ()
    function ik(self, name: string, spec: IkSpec?): ()
    -- solve several world-space goals on one skeleton after limb IK; nil releases them
    function full_body_ik(self, spec: FullBodyIkSpec?): ()
    -- plants the feet on uneven ground every frame after the clips; nil removes it
    function foot_ik(self, spec: FootIkSpec?): ()
    -- builds a motion matching database from clips (nil stops matching); obj:motion_target steers it every frame
    function motion_matching(self, spec: MotionMatchingSpec?): ()
    -- desired world-space velocity (m/s) and the direction to face at the end of the trajectory (nil keeps it)
    function motion_target(self, velocity: vector, facing: vector?): ()
    function animations(self): { string }
    -- Events are delivered to obj:on("animation_event", fn) after animation advances, as
    -- fn(name: string, clip: string, time: number, payload: { [string]: number | string | boolean | vector }).
    -- A marker may carry values in its payload: the listener gets them by name, and an empty table when the
    -- marker carries none.
    function animation_events(self, clip: string, markers: { { time: number, name: string, payload: ({ [string]: number | string | boolean | vector })? } }): ()

    -- physics
    -- Omit the spec or pass `true` for a dynamic body. To remove a body, call `remove_body()`.
    function add_body(self, spec: (BodyType | true | BodySpec)?): ()
    function remove_body(self): ()
    function impulse(self, v: vector): ()
    function force(self, v: vector): ()
    function torque(self, v: vector): ()
    -- Distances are world units, slopes are radians; step_height = 0 or snap = 0 disables that behavior.
    function move(self, delta: vector, opts: { up: vector?, step_height: number?, step_width: number?, snap: number?, max_slope: number?, slide_slope: number?, include_dynamic: boolean?, slide: boolean? }?): (vector, boolean)

    -- Pre-fractures the object from its current local bounds; the chunks are a deterministic Voronoi split.
    function destructible(self, spec: DestructibleSpec?): ()
    -- Breaks the object when `force` is above its strength and returns whether it broke now. `point` is the world-space
    -- hit point (default: the object's position), or pass the force alone as `obj:shatter(force)`. Delivered to
    -- `obj:on("broken", fn)` as a table `{ point = vector, force = number }`.
    function shatter(self, point: (vector | Object | number)?, force: number?): boolean

    -- Reads the XY body type or nil. Assign a spec to replace it, false/nil to remove it.
    body2d: (BodyType | boolean | Body2dSpec)?
    -- World XY velocity; only dynamic bodies accept writes.
    velocity2d: vector?
    angular_velocity2d: number?
    function add_body2d(self, spec: (BodyType | true | Body2dSpec)?): ()
    function remove_body2d(self): ()
    function impulse2d(self, v: vector): ()
    function force2d(self, v: vector): ()
    -- Angular impulse about Z.
    function torque2d(self, impulse: number): ()
    -- Moves a solid kinematic XY body and returns the actual world delta and grounded state. Call in fixed_update.
    function move2d(self, delta: vector, opts: { up: vector?, step_height: number?, step_width: number?, snap: number?, max_slope: number?, slide_slope: number?, include_dynamic: boolean?, slide: boolean? }?): (vector, boolean)
end

declare extern type Camera with
    -- part of the screen the main camera draws to, `{ x, y, width, height }` as shares of it; nil = all of it (split screen)
    rect: { number }?
    -- render layers this camera shows: numbers 1 to 32, "all" or "none"
    layers: Layers
    position: vector
    x: number
    y: number
    z: number
    rotation: vector
    -- The same turn as a Quat, without the jumps of Euler angles; Euler angles are taken too.
    quat: Quat
    fov: number
    near: number
    far: number
    ortho: number?
    function look_at(self, target: vector | Object): ()
    function world_to_screen(self, pos: vector | Object): (number?, number?, number?)
    function screen_to_ray(self, x: number?, y: number?): (vector, vector)
    function translate(self, delta: vector): ()
    function forward(self): vector
    function right(self): vector
    function up(self): vector
    -- Makes a camera rig the one that drives the camera and returns its handle. A new call replaces the old rig.
    rig: (opts: CameraRigSpec) -> CameraRig
end

-- Options of `camera.rig` and `rig:set`. Omitted keys keep the current value (and the defaults below on a new rig).
export type CameraRigSpec = {
    -- "follow" (default) keeps the camera at target + offset; "orbit" circles the target.
    mode: ("follow" | "orbit")?,
    -- Object to follow. Required on the first call; `rig:set` keeps it when omitted.
    target: Object?,
    -- Follow: world offset from the target. Default vec3(0, 0, 0).
    offset: vector?,
    -- Follow: position smoothing time constant in seconds; 0 = instant. Default 0.15.
    damping: number?,
    -- Follow: smoothing of the look point in seconds; 0 = instant. Default 0.
    look_damping: number?,
    -- Follow: how many seconds of the target's velocity the look point leads by. Default 0.
    look_ahead: number?,
    -- Orbit: distance from the target in metres. Default 6.
    distance: number?,
    -- Orbit: horizontal angle in degrees; 0 = behind the target on +Z. Default 0.
    yaw: number?,
    -- Orbit: pitch above the target in degrees. Default 20.
    pitch: number?,
    -- Orbit: lowest pitch in degrees. Default -85.
    min_pitch: number?,
    -- Orbit: highest pitch in degrees. Default 85.
    max_pitch: number?,
    -- Orbit: closest distance in metres. Default 0.5.
    min_distance: number?,
    -- Orbit: farthest distance in metres. Default 100.
    max_distance: number?,
    -- Pull the camera toward the target when geometry sits between them. Default false.
    collision: boolean?,
    -- Space kept from that geometry in metres. Default 0.2.
    collision_radius: number?,
    -- Blend from the camera that was showing over this many seconds (smoothstep). Default 0 = instant.
    transition: number?,
    -- Shake at full trauma: offset in metres (default 0.12) and rotation in degrees (default 2).
    shake_amplitude: number?,
    shake_rotation: number?,
    -- Trauma lost per second (default 1.5) and noise samples per second (default 10).
    shake_decay: number?,
    shake_frequency: number?,
    -- Noise seed: the same seed and inputs shake identically. Default 0.
    seed: number?,
}

-- A camera rig returned by `camera.rig`. It updates once per frame after `late_update`, then writes the scene camera.
declare extern type CameraRig with
    -- Changes the rig; the same keys as CameraRigSpec (`mode` and `target` optional). Unknown keys are errors.
    function set(self, opts: CameraRigSpec): ()
    -- Adds 0..1 trauma: the rig shakes deterministically and the trauma decays every frame.
    function shake(self, trauma: number): ()
    -- Stops the rig; the camera stays where it is and this handle becomes stale.
    function stop(self): ()
end

-- One wheel of a raycast car: where it is mounted, how it is sprung and what it does.
export type WheelSpec = {
    -- Mount point in the body's local space in metres. Required.
    position: vector,
    -- Wheel radius in metres. Default 0.35.
    radius: number?,
    -- Suspension length at rest in metres. Default 0.3.
    suspension_rest: number?,
    -- Spring stiffness in N/m. Default 25000.
    stiffness: number?,
    -- Damper strength in N*s/m. Default 3000.
    damping: number?,
    -- This wheel turns with `steer`. Default false.
    steer: boolean?,
    -- This wheel gets engine force from `throttle`. Default false.
    drive: boolean?,
    -- This wheel brakes with `brake` (and with `handbrake`). Default false.
    brake: boolean?,
}

-- What one wheel found in the last fixed step (read through `Vehicle.wheels`).
export type WheelState = {
    -- The suspension ray hit something.
    contact: boolean,
    -- Compression 0..1 (0 = fully extended, 1 = bottomed out).
    compression: number,
    -- World-space contact point in metres (the mount point while airborne).
    position: vector,
    -- Visual spin angle in radians, accumulated from the wheel's angular velocity.
    spin: number,
    -- Longitudinal slip ratio: positive spins, negative locks under braking. Read-only.
    slip_ratio: number,
    -- Slip angle in radians: the angle between the wheel's heading and its velocity. Read-only.
    slip_angle: number,
}

-- One engine torque curve point: torque in N*m at an engine speed.
export type TorquePointSpec = {
    -- Engine speed in rpm. Default 1000.
    rpm: number?,
    -- Crank torque at that speed in N*m. Default 220.
    torque: number?,
}

-- A simplified Pacejka tyre for one axle. Peak grip is `d` times the wheel load; the shape is `b`, `c`, `e`.
export type TireSpec = {
    -- Lateral stiffness: how fast side force builds with slip angle. Default 10.
    b: number?,
    -- Shape factor: the force peaks near 15 degrees and keeps most grip past it. Default 1.3.
    c: number?,
    -- Peak friction coefficient (times the load gives peak force). Lower on the rear drifts. Default 1.
    d: number?,
    -- Curvature: 1 keeps the curve flat past the peak, lower falls off faster. Default 0.97.
    e: number?,
    -- Longitudinal stiffness: how fast drive/brake force builds with slip ratio. Default 12.
    longitudinal_b: number?,
    -- Peak grip lost per unit of load above the wheel's nominal load. Default 0.12.
    load_sensitivity: number?,
}

-- Engine, gearbox, differential, tyres and aero. A vehicle without this table keeps the simple force model.
export type DrivetrainSpec = {
    -- Engine torque curve, sorted by rpm. Default: 220 N*m at 1000 rpm up to 220 at 7000 rpm.
    torque: { TorquePointSpec }?,
    -- Idle engine speed in rpm. Default 850.
    idle_rpm: number?,
    -- The rev limiter cuts fuel above this engine speed in rpm. Default 7000.
    redline_rpm: number?,
    -- Forward gear ratios, first (shortest) first. Default { 3.8, 2.4, 1.7, 1.3, 1.05, 0.85 }.
    gears: { number }?,
    -- Reverse gear ratio. Default 3.5.
    reverse: number?,
    -- Final-drive ratio between the gearbox and the wheels. Default 3.4.
    final_drive: number?,
    -- An automatic upshifts above this engine speed. Default 6200.
    up_rpm: number?,
    -- An automatic downshifts below this engine speed. Default 2400.
    down_rpm: number?,
    -- `Vehicle:shift` is the only way to change gear. Default false (automatic).
    manual: boolean?,
    -- How much engine torque reaches the gearbox, 0..1. Default 1.
    clutch: number?,
    -- `"open"` splits axle torque equally; `"limited_slip"` sends more to the slower wheel. Default "open".
    differential: ("open" | "limited_slip")?,
    -- Share of the axle torque a limited slip may move to the slower wheel, 0..0.5. Default 0.4.
    limited_slip_bias: number?,
    -- Wheel moment of inertia in kg*m^2: a heavier wheel spins up and locks slower. Default 2.5.
    wheel_inertia: number?,
    -- Tyre of the front axle. Omitted keys keep the default tyre.
    front_tire: TireSpec?,
    -- Tyre of the rear axle: a low `d` here makes the car drift. Omitted keys keep the default tyre.
    rear_tire: TireSpec?,
    -- Anti-roll bar stiffness of the front axle in N per unit compression difference. Default 0.
    anti_roll_front: number?,
    -- Anti-roll bar stiffness of the rear axle in N per unit compression difference. Default 0.
    anti_roll_rear: number?,
    -- Downforce in N per (m/s)^2 of forward speed, applied down the body's -Y. Default 0.
    downforce: number?,
    -- ABS keeps a braking wheel at its peak-grip slip instead of locking. Default false.
    abs: boolean?,
    -- Traction control cuts engine torque when a driven wheel spins. Default false.
    traction_control: boolean?,
}

-- Tracks: the wheels of a side run together and the difference between the sides steers.
export type TracksSpec = {
    -- Speed of the tracks at full throttle in m/s. Default 14.
    speed: number?,
    -- Turn of the hull at full steer in rad/s. Default 1.
    turn: number?,
}

-- Keeps a two-wheeler upright and leans it into turns. A machine without wheels is held level and tilts with `pitch` and
-- `roll`.
export type BalanceSpec = {
    -- Largest lean in radians; the steering narrows with speed so that a turn never needs more. Default 0.8.
    max_lean: number?,
    -- How hard the rider rights the machine, rad/s^2 per radian. Default 80.
    strength: number?,
    -- How quickly swaying stops, 1/s. Default 16.
    damping: number?,
}

-- The input that turns a wing or runs a thruster: `pitch`, `roll` or `steer` ("yaw"). "none": `throttle` for a thruster.
export type VehicleControl = "none" | "pitch" | "roll" | "yaw"

-- A propeller, a screw, a rotor or a jet.
export type ThrusterSpec = {
    -- Where it pushes, in the body's local space. Default the origin.
    position: vector?,
    -- Which way it pushes the body, in local space. Default vec3(0, 0, -1).
    direction: vector?,
    -- Force at full input in N. Default 5000.
    force: number?,
    -- Speed at which it stops pushing in m/s; 0 = it always pushes with full force. Default 0.
    top_speed: number?,
    -- "water" works only below the surface of a water volume, "air" only outside. Default "any".
    medium: ("any" | "water" | "air")?,
    -- What runs it. A thruster for turning pushes the way that turns the body as asked. Default "none": `throttle`.
    control: VehicleControl?,
    -- How far it swings with `steer`, `pitch` and `roll` in radians: an outboard motor, a rotor. Default 0.
    swing: number?,
}

-- A wing, a tail fin, a keel or a rudder, in air or in water.
export type WingSpec = {
    -- Where the lift acts, in the body's local space. Default the origin.
    position: vector?,
    -- The side it lifts to: vec3(0, 1, 0) for a wing, vec3(1, 0, 0) for a fin or a keel. Default vec3(0, 1, 0).
    up: vector?,
    -- Square metres. Default 1.
    area: number?,
    -- Span over depth: a glider has 20, a keel 1. Default 6.
    aspect: number?,
    -- Angle to the flow at which it stalls, in radians. Default 0.28.
    stall: number?,
    -- Angle it is built in with, in radians. Default 0.
    angle: number?,
    -- The input that turns it. Default "none".
    control: VehicleControl?,
    -- How far the input turns it, in radians. Default 0.25.
    swing: number?,
}

-- Options of `vehicle.attach`. Omitted keys use the defaults below.
export type VehicleSpec = {
    -- The wheels; each needs a `position`. Their order is the order of `Vehicle.wheels`. May be left out when there are
    -- thrusters or wings.
    wheels: { WheelSpec }?,
    -- Engine force in N, split between the drive wheels. Default 8000.
    engine_force: number?,
    -- Brake force in N, split between the braked wheels. Default 12000.
    brake_force: number?,
    -- Largest steering angle in radians. Default 0.5236 (30 degrees).
    max_steer: number?,
    -- Lateral grip coefficient: the sideways force never exceeds grip * load. Default 1.
    grip: number?,
    -- Engine, gearbox, differential, tyres and aero. No table = the simple force model.
    drivetrain: DrivetrainSpec?,
    -- Tracks in place of steered wheels (`true` = the usual settings); the drivetrain is not used.
    tracks: (TracksSpec | boolean)?,
    -- Holds a motorcycle up, or a machine without wheels level (`true` = the usual settings).
    balance: (BalanceSpec | boolean)?,
    thrusters: { ThrusterSpec }?,
    wings: { WingSpec }?,
}

-- A vehicle returned by `vehicle.attach` or `vehicle.of`. Set the input fields; the physics step applies the forces and
-- fills the read-only state. Inputs are clamped on write; `detach` makes this handle raise a stale-handle error.
declare extern type Vehicle with
    -- -1 reverse .. 1 forward; clamped on write.
    throttle: number
    -- -1 left .. 1 right; clamped on write.
    steer: number
    -- -1 nose down .. 1 nose up, for wings and thrusters; clamped on write.
    pitch: number
    -- -1 left .. 1 right, for wings and thrusters; clamped on write.
    roll: number
    -- 0 no brake .. 1 full brake; clamped on write.
    brake: number
    -- Full brake on every wheel; throttle is ignored while true.
    handbrake: boolean
    -- Forward speed in m/s from the simulated body (negative when reversing). Read-only.
    speed: number
    -- Engine speed of the last step in rpm (0 without a drivetrain). Read-only.
    rpm: number
    -- A wing meets the flow too steeply to carry. Read-only.
    stalled: boolean
    -- Engaged gear: -1 reverse, 0 neutral, 1.. forward (0 without a drivetrain). Read-only.
    gear: number
    -- Per-wheel state of the last fixed step, in attach order. Read-only.
    wheels: { WheelState }
    -- Engages gear n and switches the gearbox to manual; out of range clamps to the gearbox.
    function shift(self, gear: number): ()
    -- Removes the vehicle from its object; a later read or write through this handle is a stale-handle error.
    function detach(self): ()
end

-- Options of `cloth.attach`. Omitted keys use the defaults below.
export type ClothSpec = {
    -- Width in metres. Default 2.
    width: number?,
    -- Height in metres. Default 1.2.
    height: number?,
    -- Particles across the width, 2..128. Default 20.
    columns: number?,
    -- Particles down the height, 2..128. Default 12.
    rows: number?,
    -- Pins: "top" pins the top row, "left" the left column, or a list of { col, row }. Default none.
    pin: (string | { { col: number, row: number } })?,
    -- Constraint stiffness, 0..1. Default 0.9.
    stiffness: number?,
    -- Share of the velocity lost per fixed step, 0..1. Default 0.02.
    damping: number?,
    -- World-space wind velocity in m/s. Default vec3(0, 0, 0).
    wind: vector?,
    -- Strength of the deterministic gusts added to the wind, 0 or more. Default 0.
    gust: number?,
    -- Multiplier of scene gravity. Default 1.
    gravity_scale: number?,
    -- Spheres the cloth is pushed out of: objects (radius from their mesh bounds) or { center, radius }.
    colliders: { (Object | { center: vector, radius: number }) }?,
}

-- Points of a soft body that are held in place from the start: those within `radius` of `point`, in the object's space.
export type SoftPin = { point: vector, radius: number? }

-- Options of `soft.attach`.
export type SoftSpec = {
    -- "solid": full of the same stuff (jelly, rubber, clay); the mesh has to be closed. "shell": a skin with air in it (a
    -- balloon, a ball); at most 8000 triangles.
    -- Default "solid".
    kind: ("solid" | "shell")?,
    -- Cells along the longest side, 1..32: how fine it bends. Longer edges of the mesh are split. The cost of a solid
    -- grows with the cube of it.
    -- Default 5.
    detail: number?,
    -- Kilograms. Default 10.
    mass: number?,
    -- How quickly it springs back, in Hz: 2 is a jelly, 8 rubber foam, 30 a tyre.
    -- Default 8.
    stiffness: number?,
    -- 0 wobbles on, 1 comes back once.
    -- Default 0.3.
    damping: number?,
    -- Air in a shell: 1 is as much as it was made with, 0 an empty bag, 1.5 a balloon about to burst.
    -- Default 1.
    pressure: number?,
    -- Stretch beyond which it stays bent, as a share of the length: 0.05 is clay.
    -- Default 0 (always comes back).
    plastic: number?,
    -- Default 0.6.
    friction: number?,
    -- 0..1, default 0.
    bounciness: number?,
    -- Default 1.
    gravity_scale: number?,
    -- Share of the speed that the air takes per second. Default 0.
    drag: number?,
    -- Whether its folds stop at one another. Costs more.
    -- Default false.
    self_collide: boolean?,
    -- Collision layer.
    layer: string?,
    -- Held by the nearest object above it that has a body, or by the world.
    pins: { SoftPin }?,
}

-- Handle of a soft body. What it does reaches the body at the next fixed step.
declare extern type SoftBody with
    stiffness: number
    damping: number
    pressure: number
    plastic: number
    friction: number
    bounciness: number
    -- Mean velocity of its points.
    velocity: vector
    -- Its volume next to the one it was made with: 0.7 = squeezed by a third. 1 for an open mesh.
    read volume: number
    -- Whether it lies still.
    read resting: boolean
    -- An impulse in N·s on the points within `radius` (default 0.25) of a point of the world; without a point on all of it.
    function push(self, impulse: vector, point: vector?, radius: number?): ()
    -- Holds the points within `radius` (default 0.25) of a point of the world, at `to` or where they are. A dynamic body is
    -- pulled by what hangs on it. The nearest point is held in any case.
    function pin(self, point: vector, radius: number?, to: Object?): ()
    -- Lets go of everything that is held.
    function unpin(self): ()
    -- Back to the shape it was made with, where the object is.
    function reset(self): ()
    -- Makes the object rigid again, with its own mesh and no body.
    function detach(self): ()
end

-- What `hair.grow`, `hair.fur` and `hair.strands` take, and the keys of a `[node.hair]` table. Unknown keys are errors.
export type HairSpec = {
    -- Strands drawn near the camera. With curves from a file, 0 draws exactly those.
    -- Default 20000; 60000 for fur.
    count: number?,
    -- Strands per square metre of the mesh; 0 uses `count`.
    -- Default 0.
    density: number?,
    -- Strands that are simulated; the others follow them. 0 is fur: short hairs that only bend.
    -- Default 160; 0 for fur.
    guides: number?,
    -- Straight pieces a strand is made of.
    -- Default 16; 4 for fur.
    segments: number?,
    -- Length of the longest strands.
    -- Default 0.3; 0.03 for fur.
    length: number?,
    -- How much shorter some strands are: 0 all equal, 1 down to nothing.
    -- Default 0.25; 0.4 for fur.
    length_variation: number?,
    -- The way the strands are combed, in the space of the object.
    -- Default vec3(0, -1, 0).
    direction: vector?,
    -- How far they lie along that way: 0 stands straight up, 1 lies flat on the skin.
    -- Default 0; 0.5 for fur.
    lay: number?,
    -- Radius of the curls; 0 is straight hair.
    -- Default 0.
    curl: number?,
    -- Turns of a curl along the whole strand.
    -- Default 4.
    curl_turns: number?,
    -- How much strands gather into locks towards their tips.
    -- Default 0.3; 0.35 for fur.
    clump: number?,
    -- How unruly every strand is.
    -- Default 0.15; 0.3 for fur.
    noise: number?,
    -- Another number, another arrangement.
    -- Default 1.
    seed: number?,
    -- Model whose lines are the strands (`hair.glb`, `hair.blend`); empty grows them by the settings above.
    curves: string?,
    -- Picture over the mesh that says where hair grows: white is everywhere, black is nowhere.
    density_map: string?,
    -- Picture that scales the length: white is the full one.
    length_map: string?,
    -- Picture of the way the strands are combed: red and green along U and V, grey is no way at all.
    direction_map: string?,
    -- Picture that colors the strands from the skin below them.
    color_map: string?,
    -- Width of a strand at its root.
    -- Default 0.0004; 0.0008 for fur.
    width: number?,
    -- Width of the tip as a share of it.
    -- Default 0.25; 0.1 for fur.
    tip_width: number?,
    -- Color at the root.
    -- Default Color.rgb(0.18, 0.11, 0.07).
    color: ColorLike?,
    -- Color at the tip.
    -- Default Color.rgb(0.36, 0.23, 0.14).
    tip_color: ColorLike?,
    -- How much the strands differ in brightness.
    -- Default 0.2.
    color_variation: number?,
    -- Strength of the white highlight.
    -- Default 1.
    specular: number?,
    -- How wide the highlights are: 0.1 is wet, 0.6 is dull.
    -- Default 0.3; 0.45 for fur.
    roughness: number?,
    -- How far the highlights move along the strand, in degrees.
    -- Default -3.
    shift: number?,
    -- Light that goes through the strands and around in them.
    -- Default 1.
    scatter: number?,
    -- Color of that light.
    -- Default "white".
    scatter_color: ColorLike?,
    -- How dark the hair gets inside from its own shadow.
    -- Default 1.
    self_shadow: number?,
    -- Throws a shadow on everything else.
    -- Default true.
    cast_shadow: boolean?,
    -- How well a strand keeps its form: 0 is wet silk, 1 is wire.
    -- Default 0.25; 0.6 for fur.
    stiffness: number?,
    -- Share of the speed lost in a second.
    -- Default 0.9.
    damping: number?,
    -- Weight of the strands; 0 floats.
    -- Default 1.
    gravity_scale: number?,
    -- How much of the wind of the scene they feel.
    -- Default 1.
    wind: number?,
    -- Keep the strands out of the body they grow on.
    -- Default true.
    collide: boolean?,
    -- Distance they keep from it.
    -- Default 0.004.
    thickness: number?,
    -- Distance from the camera where the strands start to get fewer and wider.
    -- Default 4.
    lod_distance: number?,
    -- Distance where they are gone.
    -- Default 60.
    distance: number?,
    -- What the strands keep out of besides their own body: objects (their radius comes from their mesh) or
    -- `{ center = vector, radius = number }`. Only for scripts; a scene does not keep it.
    colliders: { Object | { center: vector, radius: number } }?,
}

-- Hair of an object, returned by the `hair` table. Every key of `HairSpec` but `colliders` can be read and written: the look
-- and the way it moves change at once, the ones that shape the strands grow them anew.
declare extern type Hair with
    count: number
    density: number
    guides: number
    segments: number
    length: number
    length_variation: number
    direction: vector
    lay: number
    curl: number
    curl_turns: number
    clump: number
    noise: number
    seed: number
    curves: string
    density_map: string
    length_map: string
    direction_map: string
    color_map: string
    width: number
    tip_width: number
    color: Color
    tip_color: Color
    color_variation: number
    specular: number
    roughness: number
    shift: number
    scatter: number
    scatter_color: Color
    self_shadow: number
    cast_shadow: boolean
    stiffness: number
    damping: number
    gravity_scale: number
    wind: number
    collide: boolean
    thickness: number
    lod_distance: number
    distance: number
    -- Strands there are now. 0 before the first frame.
    read strands: number
    -- Points of the simulated strands in the world, strand after strand, each from root to tip. A copy; empty for fur.
    read points: { vector }
    -- Replaces the `colliders`.
    function collide_with(self, colliders: { Object | { center: vector, radius: number } }): ()
    -- Puts the strands back into the form they were grown in.
    function reset(self): ()
    -- Takes the hair off. False if there was none any more.
    function remove(self): boolean
end

-- A cloth returned by `cloth.attach`. `wind` and `gust` are writable; the particles and the grid belong to the solver.
declare extern type Cloth with
    -- World-space wind in m/s; NaN and infinity are errors.
    wind: vector
    -- Strength of the deterministic gusts added to `wind`; clamped to 0 or more.
    gust: number
    -- World-space particle positions, row-major. Read-only.
    particles: { vector }
    -- Pins or unpins one grid particle; false when (col, row) is outside the grid.
    function pin(self, col: number, row: number, on: boolean?): boolean
    -- Bind a grid particle to a bone or object, with an optional target-local offset. False outside the grid.
    function pin_to(self, col: number, row: number, target: Object, offset: vector?): boolean
    -- Puts the cloth back at its rest pose in the object's current space.
    function reset(self): ()
    -- Removes the cloth; the mesh keeps its last pose. Saved mesh handles stay valid, but this cloth handle goes stale.
    function detach(self): ()
end

-- Options of `cloth.wear`.
export type GarmentOptions = {
    -- Metres a completely loose point may leave its animated place by. Default 0.4.
    loose: number?,
    -- How loose each point is, 0..1. `place` is in the box of the part, 0..1 on each axis, y = 1 at the top.
    -- Default: the red of painted vertex colours, else 0 at the top of the part to 1 at its lowest edge.
    mask: ((place: vector, color: Color) -> number)?,
    -- Metres a point may go against its normal, into the body. Default: as far as `loose`.
    inward: number?,
    -- 0 = silk, 1 = leather. Default 0.3.
    stiffness: number?,
    -- Share of the speed lost per second, 0..1. Default 0.6.
    damping: number?,
    -- World-space wind velocity in m/s. Default none.
    wind: vector?,
    -- Strength of the gusts added to the wind. Default 0.
    gust: number?,
    -- Multiplier of scene gravity. Default 1.
    gravity_scale: number?,
    -- How much of the character's own movement the cloth feels, 0..1. Default 1.
    inertia: number?,
    -- Metres kept from the body. Default 0.01.
    thickness: number?,
    -- How much the body holds cloth that slides on it, 0..1. Default 0.3.
    friction: number?,
    -- Fit capsules to the bones and keep out of them. Default true.
    body: boolean?,
    -- More spheres to keep out of: objects (radius from their mesh bounds) or { center, radius }.
    colliders: { (Object | { center: vector, radius: number }) }?,
    -- Metres from the camera beyond which the part only follows the skeleton. Default 40.
    distance: number?,
}

-- Clothes on a character, from `cloth.wear`.
declare extern type Garment with
    wind: vector
    gust: number
    loose: number
    stiffness: number
    damping: number
    inertia: number
    gravity_scale: number
    distance: number
    -- False while it is hidden or far from the camera. Read-only.
    awake: boolean
    -- World positions of its points, a copy. Read-only.
    points: { vector }
    -- Back to the animated pose.
    function reset(self): ()
    -- The part follows the skeleton alone again. False when it was off already.
    function take_off(self): boolean
end

-- One material layer of a terrain.
export type TerrainLayer = {
    -- Base colour texture: a Texture or an image path. Required.
    texture: Texture | string,
    -- Tangent-space normal map (OpenGL convention): a Texture or an image path. Default none.
    normal_map: (Texture | string)?,
    -- Metres covered by one texture repeat; must be positive. Default 8.
    tiling: number?,
    -- What it is made of: a name from `surfaces.toml`. Hits and steps tell it.
    surface: string?,
}

-- A height source for `terrain.create`: a function (x, z) -> metres, a greyscale image (8 or 16 bit PNG) or raw `.r16` path, or nil for flat.
export type TerrainHeight = ((x: number, z: number) -> number) | string

-- Rolling land for `terrain.create`. The same numbers always give the same land.
export type TerrainHills = {
    -- Highest point in metres. Default 40.
    height: number?,
    -- Width of the largest hills in metres. Default 300.
    scale: number?,
    -- Layers of ever smaller detail, 1..12. Default 7.
    octaves: number?,
    -- Strength of each layer relative to the one before. Default 0.5.
    gain: number?,
    -- 0 = round hills, 1 = sharp ridges. Default 0.
    ridges: number?,
    -- Bends the shapes, 0..1. Default 0.3.
    warp: number?,
    -- Above 1 flattens the valleys. Default 1.5.
    power: number?,
    -- Default 1.
    seed: number?,
}

-- Options of `terrain.create`. Omitted keys use the defaults below.
export type TerrainSpec = {
    -- Full size in metres (x, z); the grid is centred on the origin. Default vec3(128, 0, 128).
    size: vector?,
    -- Height samples per side, 2..8193. Above 513 the terrain is drawn from a tree of pieces and stays cheap at any size.
    -- Default: the size of the height image, else 129.
    resolution: number?,
    -- Height source: a function (x, z) -> metres, a greyscale image path (red channel: 0 = 0 m, 255 = max_height), or nil for a flat grid. Default nil.
    height: TerrainHeight?,
    -- Hills made of noise instead of `height`.
    hills: TerrainHills?,
    -- Heights are clamped to -max_height..max_height; the slope and height layer rules use it too. Default 50.
    max_height: number?,
    -- 1..4 material layers; layer 1 is the base. Required.
    layers: { TerrainLayer },
    -- Optional RGBA splat (image path or Texture): R, G, B and A weight layers 1..4. Without it slope and height rules pick the layers.
    splat: (Texture | string)?,
}

-- A terrain returned by `terrain.create`. Positions are world XZ metres.
declare extern type Terrain with
    -- Full size in metres (x, 0, z). Read-only.
    size: vector
    -- Height samples per side. Read-only.
    resolution: number
    -- Heights are clamped to -max_height..max_height. Read-only.
    max_height: number
    -- Height in metres at a world XZ point; outside the terrain the nearest edge sample is used.
    function height(self, x: number, z: number): number
    -- Smooth surface normal at a world XZ point.
    function normal(self, x: number, z: number): vector
    -- Raises the surface by `delta` metres inside `radius` (smooth falloff) and rebuilds the touched chunks and the collider.
    function set_height(self, x: number, z: number, radius: number, delta: number): ()
    -- Evens out bumps inside `radius`; strength 0..1 per call (default 0.5).
    function smooth(self, x: number, z: number, radius: number, strength: number?): ()
    -- Pulls the ground to one height: a place for a house or a road. Strength 0..1 (default 1).
    function flatten(self, x: number, z: number, radius: number, height: number, strength: number?): ()
    -- Paints layer 1..4 over the others, softly towards the edge; strength 0..1 per call (default 1).
    function paint(self, x: number, z: number, radius: number, layer: number, strength: number?): ()
    -- Share of every layer at a point, in the order of `layers`; the shares add up to 1.
    function layers_at(self, x: number, z: number): { number }
end

-- ===================================================================== instances and foliage

export type PlantKind = "grass" | "flowers" | "bush" | "tree" | "pine"
export type PlantOptions = {
    -- Height in metres; default depends on the plant.
    height: number?,
    -- Another number, another plant.
    seed: number?,
    -- 1 = all triangles, 0 = the coarsest shape. Default 1.
    detail: number?,
    color: ColorLike?,
    -- Trunk of trees, blossoms of flowers.
    accent: ColorLike?,
}

-- One copy for `instances:add`.
export type InstanceItem = {
    position: vector,
    -- Euler angles, or a turn around the vertical axis.
    rotation: (number | vector)?,
    scale: number?,
    -- Multiplies the color of the material.
    color: ColorLike?,
}
export type InstanceOptions = {
    -- For a Mesh pattern.
    material: (Material | Texture | ColorLike)?,
    -- Metres at which the last copies vanish. Default 600.
    distance: number?,
    -- Copies thin out from this share of the distance on, 0..1 (1 = never).
    thin_from: number?,
    -- Metres up to which copies cast shadows.
    shadow_distance: number?,
    -- Size of the squares the copies are kept and culled in, in metres.
    cell: number?,
    -- Bodies run into the copies: true takes the size of the mesh or trunk.
    solid: (boolean | { radius: number, height: number })?,
    -- Far copies become pictures of the object: true, or the number of views (1..32).
    impostor: (boolean | number)?,
    -- The next five are for the built-in plants only.
    height: number?,
    seed: number?,
    color: ColorLike?,
    accent: ColorLike?,
    -- How far the plant bends in `graphics.wind`, 0..4.
    wind: number?,
}
export type FoliageRule = {
    -- The ground. Without it the plants stand on the plane y = 0.
    terrain: Terrain?,
    -- Plants per square metre, 0..400. Default 1.
    density: number?,
    seed: number?,
    -- Smallest and largest scale. Default { 0.8, 1.2 }.
    size: (number | { number })?,
    -- Steepest ground in degrees, or { from, to }. Default 45.
    slope: (number | { number })?,
    -- Lowest and highest ground in metres.
    altitude: { number }?,
    -- Terrain layers they grow on, 1..4. Default all.
    layers: (number | { number })?,
    -- Leans them with the ground: 0 upright, 1 along its normal. Default 0.
    align: number?,
    -- Metres every plant is lowered into the ground.
    sink: number?,
    -- Colors are picked between two.
    tint: (ColorLike | { ColorLike })?,
    -- Groups of this size with bare ground between them; strength 0..1.
    patches: { size: number?, strength: number? }?,
    -- Only inside this rectangle of the ground: { x, z, width, depth }.
    area: { number }?,
    -- Picture over the terrain: white grows everywhere, black nowhere.
    mask: (Texture | string)?,
}
export type FoliageOptions = InstanceOptions & FoliageRule

-- Many copies of one object in a few draw calls. They are not objects: no scripts, no names, no single handles.
declare extern type Instances with
    -- Copies that exist now. Read-only.
    count: number
    -- The object that carries the set: move, hide or parent it. Read-only.
    object: Object
    distance: number
    -- Adds one copy at a point, or a list of points and items.
    function add(self, at: vector | { vector | InstanceItem }, opts: { rotation: (number | vector)?, scale: number?, color: ColorLike? }?): ()
    -- Takes the copies around a point away and returns their number. In foliage nothing grows there again.
    function remove(self, at: vector, radius: number): number
    -- The copies around a point, nearest first.
    function near(self, at: vector, radius: number): { { position: vector, rotation: vector, scale: number, color: Color } }
    function clear(self): ()
    -- Gives foliage new rules; it changes around the camera cell by cell.
    function regrow(self, rule: FoliageRule): ()
    function destroy(self): ()
end

-- ===================================================================== trails

-- How a ribbon faces the camera.
export type TrailAlign = "view" | "up"

-- How the spans of a spline are interpolated. Both kinds pass through every point.
export type SplineKind = "catmull" | "bezier"

-- Options of `obj:trail(spec)`, `trail.attach` and `[node.trail]`. Omitted keys use the defaults below.
export type TrailSpec = {
    -- Seconds a sample stays in the ribbon. Greater than 0.
    -- Default 0.5.
    length_seconds: number?,
    -- Width at the head, in metres.
    -- At least 0. Default 0.2.
    width: number?,
    -- Width at the tail, in metres (0 = a point).
    -- At least 0. Default 0.
    width_end: number?,
    -- Color at the head.
    -- Default white.
    color: any?,
    -- Color at the tail: usually the same color with alpha 0.
    -- Default transparent white.
    color_end: any?,
    -- Texture (U across the ribbon, V along it) or an image path; no texture = plain white.
    -- Default none.
    texture: (Texture | string)?,
    -- Smallest world distance between two samples, in metres. Larger values use fewer points.
    -- At least 0. Default 0.05.
    min_distance: number?,
    -- "view" turns the ribbon towards the camera; "up" lays it flat on the ground (skid marks, footprints).
    -- Default "view".
    align: TrailAlign?,
}

-- A trail returned by `obj:trail` or `trail.attach`. Its samples are runtime state; the fields edit the component.
declare extern type Trail with
    -- Samples are taken while on; off keeps the remaining ribbon fading out.
    emitting: boolean
    -- Samples in the ribbon right now. Read-only.
    count: number
    -- Seconds a sample stays in the ribbon. Greater than 0.
    length_seconds: number
    -- Width at the head and at the tail, in metres.
    width: number
    width_end: number
    -- Smallest world distance between two samples, in metres.
    min_distance: number
    -- Color at the head and at the tail.
    color: Color
    color_end: Color
    -- Texture, or nil for plain white.
    texture: Texture?
    -- "view" or "up"; assigning another string is an error.
    align: TrailAlign
    -- Removes the trail from its object; false when it was already gone.
    function remove(self): boolean
end

-- Options of `line.create`. Omitted keys use the defaults below.
export type LineSpec = {
    -- Width of the ribbon, in metres.
    -- At least 0. Default 0.1.
    width: number?,
    -- Color of the ribbon.
    -- Default white.
    color: any?,
    -- Joins the last point back to the first (needs three or more points).
    -- Default false.
    loop: boolean?,
    -- Texture (U across the ribbon, V along it) or an image path; no texture = plain white.
    -- Default none.
    texture: (Texture | string)?,
    -- The ribbon faces the camera; false lays it flat on the ground.
    -- Default true.
    camera_facing: boolean?,
}

-- A standalone polyline returned by `line.create`. The engine rebuilds it when a field changes.
declare extern type Line with
    -- Points of the polyline, in world space.
    points: { vector }
    -- Width, color, texture and the closed / camera-facing flags.
    width: number
    color: Color
    texture: Texture?
    loop: boolean
    camera_facing: boolean
    -- Replaces every point; it needs at least 2 and at most 1024 points.
    function set_points(self, points: { vector }): ()
    -- Removes the line; false when it was already gone. A later read or write through this handle is a stale-handle
    -- error.
    function remove(self): boolean
end

-- A smooth curve through `points`. The handle owns its copy, so editing it never changes a running path follower.
declare extern type Spline with
    -- Points the curve passes through.
    points: { vector }
    -- Joins the last point back to the first.
    closed: boolean
    -- "catmull" or "bezier"; both pass through every point.
    kind: SplineKind
    -- The point at normalized parameter `t` (0..1; a closed curve wraps).
    function point(self, t: number): vector
    -- The (unnormalized) direction of the curve at `t`.
    function tangent(self, t: number): vector
    -- Total arc length, in metres.
    function length(self): number
    -- The point `distance` metres along the curve; a closed curve wraps and an open one clamps to its ends.
    function at_distance(self, distance: number): vector
    -- The closest point on the curve: `{ t, point, distance }`, where `t` is the normalized curve parameter.
    function closest(self, point: vector): { t: number, point: vector, distance: number }
    -- Replaces every point (at least 2).
    function set_points(self, points: { vector }): ()
end

-- A running `path.follow`. `distance` and `speed` are writable; an open path sets `finished` at its end.
declare extern type PathFollow with
    -- Meters travelled so far. Assigning a value moves the object there on the next fixed step.
    distance: number
    -- Speed in m/s; NaN and infinity are errors.
    speed: number
    -- An open path reached its end and holds its last pose. Read-only.
    finished: boolean
    -- Stops the follower; false when it was already gone. A later read or write through this handle is a stale-handle
    -- error.
    function remove(self): boolean
end

-- Trails: `obj:trail(spec)` or `trail.attach(obj, spec)` makes a ribbon from an object's recent positions.
declare trail: {
    -- Gives `obj` a trail (replacing the one it has) and returns its handle. Unknown keys are errors.
    attach: (obj: Object, spec: TrailSpec) -> Trail,
    -- The trail an object already has, including one authored as [node.trail]; an error when it has none.
    of: (obj: Object) -> Trail,
}

-- Standalone polylines: debug paths, roads and markers that do not follow an object.
declare line: {
    -- Makes a polyline through `points` (2 to 1024 world-space points) and returns its handle.
    create: (points: { vector }, spec: LineSpec?) -> Line,
}

-- Splines: smooth curves through points, for paths and extruded meshes.
declare Spline: {
    -- A curve through `points` (at least 2). `opts.closed` joins the ends; `opts.kind` is "catmull" or "bezier".
    new: (points: { vector }, opts: { closed: boolean?, kind: SplineKind? }?) -> Spline,
    -- The spline an object has in world space (its transform applied), including one authored as [node.spline]; an
    -- error when it has none.
    of: (obj: Object) -> Spline,
}

-- Paths: move objects along a spline at a constant speed in the fixed simulation step.
declare path: {
    -- Moves `obj` along `spline`. `speed` is m/s (default 1), `loop` restarts at the end, and `orient` (default true)
    -- turns the object's -Z along the curve.
    follow: (obj: Object, spline: Spline, opts: { speed: number?, loop: boolean?, orient: boolean? }?) -> PathFollow,
}

-- ===================================================================== math

declare function vec3(x: number?, y: number?, z: number?): vector
-- A point of the plane: a vector whose z is 0. One number fills both.
declare function vec2(x: number?, y: number?): vector
declare function length(v: vector): number
declare function normalize(v: vector): vector
declare function dot(a: vector, b: vector): number
declare function cross(a: vector, b: vector): vector
declare function distance(a: vector, b: vector): number
-- numbers, vectors, colors and Quats
declare function lerp<T>(a: T, b: T, t: number): T

-- The plane: angles in radians, 0 to the right, growing towards +Y.
declare Vec2: {
    from_angle: (radians: number, length: number?) -> vector,
    angle: (v: vector) -> number,
    -- how far to turn from a to b, -pi..pi
    angle_between: (a: vector, b: vector) -> number,
    rotate: (v: vector, radians: number) -> vector,
    -- turned by a quarter
    perpendicular: (v: vector) -> vector,
    -- above 0 when b is a turn from a towards +Y
    cross: (a: vector, b: vector) -> number,
}

declare Quat: {
    identity: Quat,
    new: (x: number, y: number, z: number, w: number) -> Quat,
    -- pitch, yaw and roll in radians, as in `object.rotation`
    euler: ((pitch: number, yaw: number?, roll: number?) -> Quat) & ((angles: vector) -> Quat),
    axis_angle: (axis: vector, radians: number) -> Quat,
    -- turns -Z towards a direction
    look: (direction: vector, up: vector?) -> Quat,
    -- the shortest turn from one direction to another
    between: (from: vector, to: vector) -> Quat,
}

declare Curve: {
    -- points are { x, value } or { x, value, slope_in, slope_out }
    new: (points: { { number } }, ease: ("smooth" | "linear" | "step")?) -> Curve,
}

declare Gradient: {
    -- { 0, "red" } pairs with the place from 0 to 1, or colors alone, spread evenly
    new: (stops: { any }) -> Gradient,
}

export type NoiseOptions = {
    -- "simplex" (default): soft hills; "perlin"; "value": blurred squares; "cellular": stones and plates
    kind: ("simplex" | "perlin" | "value" | "cellular")?,
    seed: number?,
    -- features per metre (default 0.01: hills about 100 m apart)
    frequency: number?,
    -- how octaves add up: "fbm" (default), "ridged" (crests) or "billow" (humps)
    fractal: ("fbm" | "ridged" | "billow")?,
    -- 1..12 (default 1); every one is `lacunarity` (2) times finer and `gain` (0.5) times weaker
    octaves: number?,
    lacunarity: number?,
    gain: number?,
    -- metres by which places are pushed around first, for bent and flowing shapes
    warp: number?,
    warp_frequency: number?,
    -- what "cellular" gives: "distance" to the middle (default), to the "edge", or one value per "cell"
    cell: ("distance" | "edge" | "cell")?,
    -- how far the middles of cells stray from a grid, 0..1 (default 1)
    jitter: number?,
}

declare Noise: {
    new: (opts: NoiseOptions?) -> Noise,
}

-- Tables of weapons, items and levels: `*.data.toml` files, which Spark Editor shows as a table. The rows are read-only.
declare data: {
    -- the rows by id: data.load("weapons.data.toml").sword.damage. An unknown id is an error; rawget(rows, id) gives nil.
    load: (path: string) -> { [string]: any },
    -- the rows in the order of the file
    list: (path: string) -> { any },
}

-- ===================================================================== resources

declare Mesh: {
    cube: (size: number?) -> Mesh,
    box: (w: number?, h: number?, d: number?, opts: MeshOptions?) -> Mesh,
    plane: (w: number?, d: number?, opts: MeshOptions?) -> Mesh,
    quad: (w: number?, h: number?, opts: MeshOptions?) -> Mesh,
    sphere: (radius: number?, segments: number?) -> Mesh,
    cylinder: (radius: number?, height: number?, segments: number?) -> Mesh,
    -- A built-in plant, ready for `material.wind`.
    plant: (kind: PlantKind, opts: PlantOptions?) -> Mesh,
    triangles: (points: { vector }) -> Mesh,
    custom: (positions: { vector }, indices: { number }, uvs: { number }?, normals: { vector }?) -> Mesh,
    -- Sweeps a 2D profile along a spline. Two profile points make a flat strip (a road); three or more make a closed
    -- cross-section (a pipe). Profile X is the curve's side and Y its up.
    extrude: (spline: Spline, profile: { vector }) -> Mesh,
}

declare Texture: {
    -- Loads a PNG, JPEG, BMP, WebP, HDR or EXR as a single texture; HDR and EXR keep light brighter than white.
    -- Use Video for playback.
    load: (path: string) -> Texture,
    -- reads and decodes the file on a worker thread: poll `handle.ready` (or wait_until) and take `handle:get()`
    load_async: (path: string) -> Loading,
    checker: (a: ColorLike?, b: ColorLike?, cells: number?, size: number?) -> Texture,
    solid: (color: ColorLike) -> Texture,
    -- a picture a camera of `cameras` draws into: use it like any other texture. height defaults to width, at most 4096
    target: (width: number, height: number?) -> Texture,
    -- a picture a compute shader writes (`shader.output`), brighter than white if it wants; black until then
    compute: (width: number, height: number?) -> Texture,
}

declare GpuBuffer: {
    -- a number of zeroed elements (up to 8388608), or the values themselves
    new: (count: number | { number } | buffer) -> GpuBuffer,
}

declare Video: {
    -- engine-native `.spv` clip with an optional WAV soundtrack; the first frame is ready when it returns
    load: (path: string, opts: VideoOptions?) -> Video,
    -- the most clips one world can hold
    max: number,
}

declare Material: {
    color: (color: ColorLike) -> Material,
    unlit: (color: ColorLike) -> Material,
    texture: (texture: Texture | string, tint: ColorLike?) -> Material,
    checker: (a: ColorLike, b: ColorLike, repeats: number?) -> Material,
    pbr: (color: ColorLike?, metallic: number?, roughness: number?) -> Material,
}

declare Color: {
    rgb: (r: number, g: number, b: number) -> Color,
    rgba: (r: number, g: number, b: number, a: number) -> Color,
    hex: (hex: string) -> Color,
    lerp: (a: ColorLike, b: ColorLike, t: number) -> Color,
    WHITE: Color, BLACK: Color, GRAY: Color, GREY: Color, RED: Color, GREEN: Color, BLUE: Color,
    YELLOW: Color, ORANGE: Color, PURPLE: Color, PINK: Color, BROWN: Color, SKY: Color, CYAN: Color,
}

declare Model: {
    -- a .glb, .gltf, .fbx or .blend file (the last needs an installed Blender the first time)
    load: (path: string) -> Model,
    -- reads the file on a worker thread and builds the model on the frame thread, one model per frame
    load_async: (path: string) -> Loading,
}

declare Shader: {
    -- a .wgsl file, or a material graph (.graph.toml)
    load: (path: string) -> Shader,
    new: (code: string, name: string?) -> Shader,
}

declare Font: {
    -- fonts asked for characters that a font does not have, in this order
    fallbacks: (...Font) -> (),
    load: (path: string) -> Font,
    -- the emoji font of the operating system for `fallbacks`; nil where there is none, in checks and in tests
    emoji: () -> Font?,
}

-- ===================================================================== objects and scene

declare function spawn(what: Mesh | Model | string, material: (Material | Texture | ColorLike | SpawnProps)?, props: SpawnProps?): Object
declare function group(props: SpawnProps?): Object
-- Creates a standalone light object; `light()` creates a point light with default settings.
declare function light(spec: LightSpec?): Object
-- Text standing in the scene: a name above a head, a sign, damage numbers. The result is an ordinary object that turns to
-- the camera (`billboard = "none"` keeps it still); it can also take every key of SpawnProps.
export type LabelOptions = SpawnProps & {
    -- height of a line in meters (default 0.3)
    size: number?,
    font: Font?,
    -- wraps lines longer than this (meters)
    width: number?,
    align: ("left" | "center" | "right")?,
    line_height: number?,
    -- rim around the letters as a share of the line height, 0 to 0.25 (default 0)
    outline: number?,
    outline_color: ColorLike?,
    -- pixels per line of the picture, 8 to 256 (default 64): more is sharper up close
    pixels: number?,
}
declare function label(text: string | number, opts: LabelOptions?): Object

export type CameraOptions = {
    -- pose in the world, or relative to `object`; rotation in radians like `object.rotation`
    position: vector?, rotation: vector?,
    -- degrees, vertical field of view
    fov: number?,
    near: number?, far: number?, ortho: (number | false)?,
    layers: Layers?,
    -- the camera moves with this object
    object: Object?,
    -- draw into this `Texture.target(width, height)`
    target: Texture?,
    -- or over a part of the screen, `{ x, y, width, height }` as shares of it (default all of it)
    rect: { number }?,
    enabled: boolean?,
    -- draw every n-th frame only (default 1)
    every: number?,
    -- run the post effects of `graphics` on this picture too (default false)
    effects: boolean?,
    -- flat mirrors show what this camera sees in them (default true); each of them draws the scene once more
    mirrors: boolean?,
    -- color behind the scene instead of the sky; a transparent one leaves a texture empty there
    background: ColorLike?,
    -- views over the screen are drawn from the lowest to the highest
    order: number?,
}

-- A camera besides the main one. Its fields are those of CameraOptions and can be read and changed at any time.
declare extern type ExtraCamera with
    alive: boolean
    position: vector
    rotation: vector
    fov: number
    near: number
    far: number
    ortho: number?
    layers: Layers
    object: Object?
    target: Texture?
    rect: { number }?
    enabled: boolean
    every: number
    effects: boolean
    mirrors: boolean
    background: ColorLike?
    order: number
    function look_at(self, target: vector | Object): ()
    -- pixels of the screen, or of the texture the camera draws into; nothing behind the camera
    function world_to_screen(self, pos: vector | Object): (number?, number?, number?)
    function screen_to_ray(self, x: number?, y: number?): (vector?, vector?)
    -- false when it was already gone
    function remove(self): boolean
end

-- More cameras: a security monitor, a mirror, a map, split screen. Each draws the scene once more. Removed on restart.
declare cameras: {
    add: (opts: CameraOptions) -> ExtraCamera,
    clear: () -> (),
    count: () -> number,
}
declare function find(name: string): Object?
declare function find_all(name: string): { Object }
declare function find_all_tagged(tag: string): { Object }
declare function destroy(obj: Object): ()
declare function dump_scene(): string
-- The path of an asset by its stable id in spark.assets.toml (written by `spark assets --update`), e.g. `Texture.load(asset("a0001"))`.
-- Renaming the file keeps the id, so the game does not break. Raises an error for an unknown id.
declare function asset(id: string): string

-- Levels and prefabs (`.scene` / `.prefab` files, see docs/SCENE_FORMAT.md). `spawn("prefabs/door.prefab", props)` makes
-- an instance of a prefab: the second argument is the props table.
export type SceneLoadOptions = { replace: boolean? }
declare scene: {
    -- Creates the objects of a `.scene` and returns its root objects. `replace = true` deletes the current objects first
    -- and applies the file's sun / ambient / background / fog / sky; the default adds to the scene.
    load: (path: string, opts: SceneLoadOptions?) -> { Object },
    -- Writes every object and the environment to a `.scene` (not in a packed game). Returns warnings about changes to
    -- prefab instances that a file cannot hold (empty when there are none); anything else that cannot be saved is an error.
    -- Refuses to overwrite a concurrent Spark save; compares with the destination at the start of this call, not at scene.load.
    save: (path: string) -> { string },
    -- The current scene as text, e.g. for `save.set("slot1", scene.snapshot())`; `restore` replaces the scene with it.
    snapshot: () -> string,
    restore: (text: string) -> { Object },
}

-- The scene's camera. A loaded scene can contain an object with a `camera` component (`[node.camera]`); then this camera
-- follows the first active one and writing to it (`camera.position = ...`, `camera.fov = ...`) moves/changes that object,
-- so `scene.save` writes the new values. Without a camera object it is the free camera it always was.
declare camera: Camera
declare function sun(direction: vector, color: ColorLike?, intensity: number?, layers: Layers?): ()
declare function ambient(color: ColorLike): ()
declare function background(color: ColorLike): ()
declare function fog(color: ColorLike?, near: number?, far: number?): ()
-- atmosphere = true bakes a physically based sky (Rayleigh + Mie scattering) from the current sun; turbidity is haze
-- (1 clear .. 10 smog), exposure scales its brightness, sun_disk draws the sun. It re-bakes itself when the sun turns
-- (time of day); follow_sun = false keeps the first bake. Setting clouds, stars or moon selects this atmosphere,
-- even at 0 or false. Omit these keys for an image cubemap.
export type SkySpec = {
    -- Gradient color straight up.
    top: ColorLike?,
    -- Gradient color straight down; the horizon is half `top`, half `bottom`.
    bottom: ColorLike?,
    cubemap: (string | false)?,
    blend: number?,
    lighting: number?,
    atmosphere: boolean?,
    turbidity: number?,
    exposure: number?,
    sun_disk: boolean?,
    follow_sun: boolean?,
    -- Cloud coverage, clamped to 0..1. Default 0.
    clouds: number?,
    -- Star brightness after sunset, clamped to 0..1. Default 0.
    stars: number?,
    -- Draw the moon opposite the sun at night. Default false.
    moon: boolean?,
}
-- Sets the sky gradient and atmosphere; `false` removes the sky. Its fields: `spark api show SkySpec`.
declare function sky(spec: (SkySpec | boolean)?): ()

export type BloomSettings = { threshold: number?, knee: number?, strength: number?, radius: number? } | boolean
-- Automatic exposure (eye adaptation): meters the frame and scales linear light before tonemapping.
-- min_ev / max_ev clamp the metered exposure (default -4..4 stops), speed_up / speed_down are EV per second
-- for brightening / darkening, compensation is a manual offset in stops. nil / false = off (default).
export type AutoExposureSettings = {
    min_ev: number?, max_ev: number?, speed_up: number?, speed_down: number?, compensation: number?,
} | boolean
export type SsaoSettings = { radius: number?, samples: number?, strength: number?, bias: number? } | boolean
-- Diffuse irradiance probes: the bounce light of nearby geometry, including what is off screen (`nil` / `false` = off,
-- `true` = defaults, a table = settings). `min` / `max` are the volume corners in meters, `spacing` is the distance
-- between probes (0.25..16, default 2), `strength` (0..1, default 1) scales the bounce. With `auto` (default false),
-- a grid up to 32 m wide follows the camera instead of using `min` / `max`. Each axis holds at most 32 probes.
export type GiProbesSettings = {
    min: (vector | { number })?, max: (vector | { number })?, spacing: number?, strength: number?, auto: boolean?,
} | boolean
-- Output to a monitor in HDR mode (`nil` / `false` = off, `true` = as the monitor says, a table = settings).
export type HdrSettings = {
    -- Brightness of white in nits: menus, paper, a white wall in the light. Default: what the system is set to.
    white: number?,
    -- Brightest highlight in nits. Default: what the monitor reports.
    peak: number?,
} | boolean
-- Clouds with volume: a layer of air around the world (`nil` / `false` = off, `true` = defaults, a table = settings).
-- Reading `graphics.clouds` gives a copy: change it and assign it again.
export type CloudsSettings = {
    -- How much of the sky they cover, 0..1. Default 0.5.
    coverage: number?,
    -- How thick they are to look through. Default 1.
    density: number?,
    -- Heights of the lower and the upper side in meters. Default 1500 and 4000.
    bottom: number?,
    top: number?,
    -- Meters after which the billows repeat: smaller = smaller clouds. Default 6000.
    scale: number?,
    -- How frayed the edges are, 0..1. Default 1.
    detail: number?,
    -- Where they drift, in meters per second (x and z). Default vec3(12, 0, 5).
    wind: (vector | { number })?,
    -- Clouds farther than this many meters melt into the sky. Default 40000.
    distance: number?,
    -- How dark their shadow on the ground is, 0..1. Default 0.7.
    shadows: number?,
    -- Brightness of their light. Default 1.
    brightness: number?,
    -- Most steps along a view ray, 8..256: more = finer and slower. Default 64.
    steps: number?,
} | boolean
-- One fixed diffuse GI box. At most four boxes share 32768 probes (32 per axis) and a 64-probe frame budget.
export type GiVolumeSettings = {
    min: (vector | { number }), max: (vector | { number }), spacing: number?, strength: number?,
}
export type MotionBlurSettings = { strength: number?, samples: number? } | boolean
export type DofSettings = { focus: number?, aperture: number?, focal_range: number?, samples: number? } | boolean
export type ColorGradingSettings = {
    exposure: number?, contrast: number?, saturation: number?, temperature: number?, tint: number?,
    lift: (vector | { number })?, gamma: (vector | { number })?, gain: (vector | { number })?,
} | boolean
export type ChromaticAberrationSettings = { amount: number?, radial: boolean? } | boolean
export type FilmGrainSettings = { strength: number?, size: number? } | boolean
-- A color table: a `.cube` file, or an image of N squares of N x N pixels in one row. strength 0..1 (default 1).
export type LutSettings = Texture | string | { texture: (Texture | string), strength: number? } | boolean
-- Ghosts and a halo around bright lights. threshold is the brightness that starts one (default 2), ghosts 0..8.
export type LensFlareSettings = {
    strength: number?, threshold: number?, ghosts: number?, spacing: number?, halo: number?, dispersion: number?, tint: ColorLike?,
} | boolean
-- Lowers and raises the size of the 3D image to hold a frame rate: fps to hold (default 60), scale between min and max.
export type DynamicResolutionSettings = { fps: number?, min: number?, max: number? } | boolean
export type VignetteSettings = { strength: number?, inner: number?, outer: number?, color: ColorLike? } | boolean

declare graphics: {
    height: number?,
    scale: number,
    -- temporal upscale ratio 0.5..1: TAA reconstructs a smaller 3D image at window resolution (same knob as scale)
    render_scale: number,
    -- how a smaller 3D image is stretched to the window ("fsr" = along its edges, then sharpened)
    upscale: "linear" | "nearest" | "fsr",
    sharpness: number, -- of upscale = "fsr" and render_scale, 0..1 (0.5)
    filter: "linear" | "nearest",
    msaa: number,
    -- GPU culling and mixed detail within terrain and static glTF meshes (default false; falls back to whole meshes).
    meshlet_lod: boolean,
    -- draw meshes that have clusters as virtual geometry (default true; false = their coarse stand-ins)
    virtual_geometry: boolean,
    -- pixels a simplified surface may be off (default 1; larger = fewer triangles)
    virtual_error: number,
    -- megabytes of the GPU for clusters (default 512); what does not fit is drawn coarser
    virtual_memory: number,
    -- read-only counters of the last frame
    virtual_stats: VirtualStats,
    shadows: boolean,
    shadow_distance: number,
    shadow_size: number,
    shadow_cascades: number,
    light_shadows: number,
    light_shadow_size: number,
    light_shadow_updates: number,
    light_shadow_soft: boolean,
    -- Fog scattering (0 = off, 0.3 light haze, 1 strong shafts; use fog() and graphics.taa).
    -- Sun shafts need sun shadows. Point and spot lights cast shadows in fog when allocated a shadow cube.
    volumetric_light: number,
    -- screen-space reflections on glossy surfaces (0 = off, 1 = full); reflects last frame's screen, the sky elsewhere
    ssr: number,
    -- how far (meters) a reflection ray marches (default 30)
    ssr_distance: number,
    -- screen-space global illumination: light bouncing off nearby on-screen surfaces (0 = off, 1 = full)
    ssgi: number,
    -- how far (meters) a bounce ray looks for a surface (default 3)
    ssgi_distance: number,
    -- read-only: whether this device can trace rays. Where it cannot, the rt_* settings do nothing and ssr, ssgi, ssao and
    -- the shadow maps stay in force
    ray_tracing: boolean,
    -- ray traced reflections of the scene, off screen too (0 = off, 1 = full); instead of ssr
    rt_reflections: number,
    -- ray traced shadows of the sun and of the 7 nearest lamps with shadows, softer the farther the caster (default false)
    rt_shadows: boolean,
    -- ray traced ambient occlusion (0 = off, 1 = full); instead of ssao
    rt_ao: number,
    -- how far (meters) one surface darkens another (default 1.5)
    rt_ao_distance: number,
    -- ray traced light that bounced once off the scene (0 = off, 1 = full); instead of ssgi and gi_probes
    rt_gi: number,
    -- how far from the camera (meters) rays find the scene (default 100)
    rt_distance: number,
    -- width of the sun in degrees: softness of its traced shadows (default 1; the real one is 0.5)
    rt_sun_size: number,
    -- radius of point and spot lights in meters for traced shadows (default 0.05); a rect light has its own size
    rt_light_size: number,
    -- one ray for four pixels (default true); false is sharper and about four times the work
    rt_half_resolution: boolean,
    -- light bounced by nearby geometry, including off screen: nil / false = off, true = defaults, table = settings
    gi_probes: GiProbesSettings?,
    -- highlights brighter than white on a monitor in HDR mode; nil = off
    hdr: HdrSettings?,
    -- clouds with volume; nil = off
    clouds: CloudsSettings?,
    -- Local boxes override the single grid; nil or {} restores it. Overlapping boxes blend, not add.
    gi_volumes: { GiVolumeSettings }?,
    -- Optional game-relative .sparkgi cache. Missing files and changed rooms use live tracing.
    gi_bake: string?,
    -- Game-relative .sparklight file made by `spark bake-light`: bounced light, glow, lamps with `baked = true` and the
    -- share of the sky for everything that stands still. A missing file reads back as nil.
    lightmap: string?,
    -- One to four game-relative .sparkgi paths, in authored room order. Reassign to reload. nil or {} clears.
    gi_stream: { string }?,
    -- Read-only per-path snapshot: idle, queued, loading, ready, missing, invalid, stale or unavailable.
    gi_stream_status: { string }?,
    -- screen-space contact shadows from the sun and local lights (0 = off, 1 = full)
    contact_shadows: number,
    -- maximum contact ray length in meters (default 0.4); local rays stop at the light
    contact_shadow_length: number,
    -- height fog: how fast fog() thins out above fog_height, per meter (0 = same everywhere; 0.1 = a third 10 m up)
    fog_falloff: number,
    -- the height (meters) below which the fog has its full strength (default 0)
    fog_height: number,
    -- the wind over the scene (x and z): how far, per meter of height, it bends what has material.wind
    wind: vector,
    -- how softly levels of detail swap: a share of the distance where the next one begins (default 0.1, 0 = hard)
    lod_fade: number,
    -- what the player's machine can take: "low", "medium", "high" (default, as the game was made) or "ultra". It scales the settings
    -- of the game and adds no effect the game does not use.
    quality: "low" | "medium" | "high" | "ultra",
    -- video memory for textures, in megabytes (default 1024). Beyond it far textures stay blurrier; 0 = no limit, everything
    -- is uploaded in full
    texture_budget: number,
    -- characters far away or out of sight are posed less often (default true)
    animation_lod: boolean,
    -- see-through surfaces put in the right order for every pixel, on average (default 0 = whole objects are sorted
    -- by distance; 0..16, 4 suits most scenes); each takes 16 bytes of GPU memory per pixel
    transparent_layers: number,
    -- flat mirrors drawn per frame, 0 to 4 (default 2); each draws the scene once more
    mirrors: number,
    -- size of the picture in a mirror as a share of the 3D image, 0.1 to 1 (default 0.5)
    mirror_resolution: number,
    -- "off" | "albedo" | "normals" | "roughness" | "metallic" | "lighting" | "reflections" | "probes" | "probe_coverage" | "light_complexity" | "wireframe" | "overdraw" | "clusters" | "cluster_levels"
    -- probe_coverage: effective diffuse GI weight (red = none, green = full), independent of the gathered color
    -- clusters: every cluster of virtual geometry in its own color; cluster_levels: red = full detail ... blue = coarsest
    -- light_complexity: local light overlap before shadows; 0 black, 1 blue, 2–3 cyan, 4–7 green, 8–15 yellow, 16+ red
    debug_view: string,
    scene_width: number,
    scene_height: number,
    shader: Shader?,
    -- Shader, list of Shaders / { shader = s, size = "screen" | "scene" }, or nil
    post: any,
    -- built-in post effects: nil / false = off, true = defaults, table = settings
    tonemap: "off" | "aces" | "reinhard" | "hejl",
    fxaa: boolean,
    -- dither the final image by one 8-bit step so gradients do not band (default true; off for exact pixel-art colours)
    dither: boolean,
    -- temporal antialiasing: steadier edges over several frames (no trails behind moving objects, they stay a bit sharper)
    taa: boolean,
    bloom: BloomSettings?,
    auto_exposure: AutoExposureSettings?,
    ssao: SsaoSettings?,
    motion_blur: MotionBlurSettings?,
    dof: DofSettings?,
    color_grading: ColorGradingSettings?,
    chromatic_aberration: ChromaticAberrationSettings?,
    film_grain: FilmGrainSettings?,
    vignette: VignetteSettings?,
    lut: LutSettings?,
    lens_flare: LensFlareSettings?,
    -- works in a window; screenshots and `spark bench` keep the full size
    dynamic_resolution: DynamicResolutionSettings?,
}

-- Effects of a place: inside the box they replace those of `graphics`, `blend` meters around it they fade in.
export type PostZoneSpec = {
    position: vector?, rotation: vector?,
    -- size of the box, or one number for a cube; nil = everywhere
    size: (vector | number)?,
    -- meters around the box over which the effects fade in (default 1)
    blend: number?,
    -- where zones overlap the higher one is applied last
    priority: number?,
    -- 0..1, for fading a zone by script
    weight: number?,
    bloom: BloomSettings?, auto_exposure: AutoExposureSettings?, ssao: SsaoSettings?, motion_blur: MotionBlurSettings?,
    dof: DofSettings?, color_grading: ColorGradingSettings?, vignette: VignetteSettings?, film_grain: FilmGrainSettings?,
    chromatic_aberration: ChromaticAberrationSettings?, lens_flare: LensFlareSettings?, lut: LutSettings?,
}
-- `alive`, `remove()` and the fields of PostZoneSpec; the effects are write only.
declare extern type PostZone with
    alive: boolean
    function remove(self): boolean
    [string]: any
end
declare post_zones: {
    add: (opts: PostZoneSpec) -> PostZone,
    clear: () -> (),
    count: () -> number,
}

-- A cloud of fog in a box or a ball: mist in a valley, smoke in a room.
export type FogZoneSpec = {
    position: vector?, rotation: vector?,
    size: (vector | number)?,
    shape: ("box" | "sphere")?,
    color: ColorLike?,
    -- how thick it is, per meter (default 0.1)
    density: number?,
    -- share of the size over which the border fades, 0..1
    softness: number?,
    -- how fast it thins out upwards, per meter (0 = evenly)
    falloff: number?,
}
declare extern type FogZone with
    alive: boolean
    position: vector?
    rotation: vector?
    size: vector?
    shape: ("box" | "sphere")?
    color: ColorLike?
    density: number?
    softness: number?
    falloff: number?
    function remove(self): boolean
end
declare fog_zones: {
    add: (opts: FogZoneSpec) -> FogZone,
    clear: () -> (),
    count: () -> number,
    -- read only: how many can exist at once (64)
    max: number,
}

-- ===================================================================== scheduler, events, tweens

declare function after(seconds: number, fn: () -> (), owner: Object?): Timer
declare function every(seconds: number, fn: (n: number) -> (), opts: (number | { times: number?, owner: Object? })?): Timer
declare function next_frame(fn: () -> (), owner: Object?): Timer
declare function after_frames(n: number, fn: () -> (), owner: Object?): Timer
declare function task(fn: (...any) -> (), ...: any): Task
declare function wait(seconds: number?): number
declare function wait_frames(n: number?): ()
declare function wait_until(condition: () -> boolean, timeout: number?): boolean?
declare function wait_event(name: string, timeout: number?): ...any

declare function on(name: string, fn: (...any) -> ...any, opts: ListenerOptions?): Listener
declare function once(name: string, fn: (...any) -> ...any, opts: ListenerOptions?): Listener
declare function emit(name: string, ...: any): boolean
declare function emit_later(name: string, ...: any): ()
declare function off(listener: Listener | string): ()

declare function tween(target: any, goals: { [string]: any }, seconds: number, ease: (Ease | TweenOptions)?): Tween
declare function timeline(cues: { TimelineCue }): Timeline

-- ===================================================================== physics

declare physics: {
    gravity: vector,
    enabled: boolean,
    -- Gravity at a point, with the zones there.
    gravity_at: (point: vector | Object) -> vector,
    -- Reads a surface (nil when there is none), or makes or changes it.
    surface: (name: string, spec: SurfaceSpec?) -> SurfaceSpec?,
    layers_collide: (a: string, b: string, collide: boolean?) -> boolean,
    raycast_all: (origin: vector | Object, dir: vector, max: number?, opts: QueryOptions?) -> { Hit },
    overlap: (shape: QueryShape, position: vector | Object, opts: ShapeQueryOptions?) -> { Object },
    sweep: (shape: QueryShape, position: vector | Object, dir: vector, max: number?, opts: ShapeQueryOptions?) -> Hit?,
    joint: (a: Object, b: Object, opts: JointOptions?) -> Joint,
    rope: (a: vector | Object, b: vector | Object, opts: RopeOptions?) -> Rope,
    ragdoll: (model: Object, opts: RagdollOptions?) -> Ragdoll,
    character: (obj: Object, opts: CharacterOptions?) -> Character,
    water: (spec: WaterSpec) -> Water,
}
declare function raycast(origin: vector, dir: vector, max: number?, opts: QueryOptions?): Hit?
declare function pick(origin: vector, dir: vector, max: number?, opts: { ignore: Object? }?): Hit?

-- ===================================================================== streamed world

-- One loaded cell of a streamed world.
export type WorldCell = {
    -- Cell X index: the cell covers [x * cell_size, (x + 1) * cell_size).
    x: number,
    -- Cell Z index.
    z: number,
    -- Game-relative file of the cell, e.g. "world/cell_1_-2.scene".
    file: string,
}

export type WorldStreamOptions = {
    -- Folder with `world.toml`, `persistent.scene` and `cell_X_Z.scene` files. Default "world".
    folder: string?,
    -- Cells around the center to keep loaded (Chebyshev); 2 loads a 5x5 square. 0..64, default 2.
    radius: number?,
    -- Cells instantiated per frame at most. 1..64, default 1.
    budget: number?,
    -- Follow this object instead of the camera.
    target: Object?,
}

-- What a streamed world is doing now; also the `stream` member of `spark bench --json` / `spark report --json`.
export type WorldStreamStats = {
    active: boolean,
    folder: string,
    -- Cell size in meters.
    cell_size: number,
    radius: number,
    budget: number,
    -- Cells whose objects are in the scene.
    cells_loaded: number,
    -- Cells being read and decoded on the background thread.
    cells_loading: number,
    -- Cells that are needed but not requested yet.
    cells_pending: number,
    -- Cells that finished loading since the stream started.
    loads: number,
    -- Cells unloaded since the stream started.
    unloads: number,
    -- Cell files that could not be read, parsed or instantiated.
    errors: number,
    -- The most cells one frame instantiated (never more than `budget`).
    max_cells_per_frame: number,
}

-- A world of `cell_X_Z.scene` files around the camera. The folder also has `world.toml` (cell size) and
-- `persistent.scene` (always loaded). Split a big scene with `spark world split big.scene --cell 64`.
declare world: {
    -- Loads cells within `radius` of the camera (or `target`) and unloads them beyond radius + 1. Loading happens on a
    -- background thread; a frame instantiates at most `budget` cells. Calling it again with the same folder and cell
    -- size only changes the options. Desktop players read cells directly from the packed game; Web has no cell worker.
    stream: (options: WorldStreamOptions?) -> (),
    -- Stops the stream, unloads every cell and clears the stats. Objects of `persistent.scene` stay.
    stop: () -> (),
    -- The loaded cells, in X then Z order.
    cells: () -> { WorldCell },
    -- The counters of the stream now.
    stats: () -> WorldStreamStats,
    -- Asks to move the origin of the world to `to` (a position of today). It moves at the start of the next frame, in whole
    -- steps of 1024 m; the answer is how far it will move.
    shift: (to: vector) -> vector,
    -- Moves the origin to the camera whenever it is farther away than `distance` metres (at least 1024). nil or 0 = off.
    auto_shift: (distance: number?) -> (),
    -- Where the origin is on the map: add it to a position to get a place that never changes.
    origin: () -> vector,
    -- What to add to `obj.position` to get its place on the map; zero for an object that its parent carries.
    offset: (obj: Object | Camera) -> vector,
    -- Listens for "cell_loaded" / "cell_unloaded" (the handler gets a WorldCell) or "origin_shifted" (it gets the vector to
    -- add to every position the script remembers). Other names are an error.
    on: (event: string, fn: ((cell: WorldCell) -> ()) | ((by: vector) -> ()), opts: ListenerOptions?) -> Listener,
}

-- Independent XY solver with +Y down by default. Returned vectors have Z = 0.
declare physics2d: {
    gravity: vector,
    enabled: boolean,
    layers_collide: (a: string, b: string, collide: boolean?) -> boolean,
    raycast: (origin: vector | Object, dir: vector, max: number?, opts: QueryOptions?) -> Hit?,
    raycast_all: (origin: vector | Object, dir: vector, max: number?, opts: QueryOptions?) -> { Hit },
    overlap: (shape: QueryShape2d, position: vector | Object, opts: ShapeQueryOptions2d?) -> { Object },
    sweep: (shape: QueryShape2d, position: vector | Object, dir: vector, max: number?, opts: ShapeQueryOptions2d?) -> Hit?,
    joint: (a: Object, b: Object, opts: JointOptions2d?) -> Joint2d,
}

-- Cars, tanks, motorcycles, boats, planes and helicopters on an object with a dynamic body. A car is a raycast-wheel
-- vehicle: one suspension ray per wheel, spring-damper suspension,
-- engine/brake force along the (steered) wheel forward and lateral friction clamped by `grip`. A `drivetrain` table adds
-- an engine torque curve, gearbox, differential, Pacejka tyres, wheel spin, anti-roll bars, downforce, ABS and traction
-- control; rpm, gear and per-wheel slip are then readable.
declare vehicle: {
    -- Puts a vehicle on `obj` (a dynamic body) and returns its handle. Unknown keys are errors.
    attach: (obj: Object, spec: VehicleSpec) -> Vehicle,
    -- The vehicle `obj` already has (from a scene's `[node.vehicle]` or `vehicle.attach`); an error when it has none.
    of: (obj: Object) -> Vehicle,
}

-- Deterministic Verlet cloth drawn as the object's mesh: flags, capes, curtains and banners.
declare cloth: {
    -- Replaces `obj`'s mesh with a simulated cloth and returns its handle. Unknown keys are errors.
    attach: (obj: Object, spec: ClothSpec) -> Cloth,
    -- A part of a skinned character becomes clothes with weight. The same part again replaces its garment.
    wear: (part: Object, options: GarmentOptions?) -> Garment,
    -- The handle of the cloth an object already has: authored as [node.cloth] or attached earlier. Errors if it has none.
    of: (obj: Object) -> Cloth,
}

-- Meshes that bend, squash and spring back: jelly, rubber, clay, balloons.
declare soft: {
    -- Makes `obj` soft and returns its handle. It takes the place of a `body`. Unknown keys are errors.
    attach: (obj: Object, spec: SoftSpec?) -> SoftBody,
    -- The handle of an object that is soft already: authored as [node.soft_body] or attached earlier. Errors if it is not.
    of: (obj: Object) -> SoftBody,
}

-- Hair and fur: strands that grow on a mesh, swing, and catch the light.
declare hair: {
    -- Grows hair on `obj` (one coat per object; a second call replaces it) and returns its handle.
    grow: (obj: Object, spec: HairSpec?) -> Hair,
    -- The same with the defaults of a short dense coat that is not simulated strand by strand.
    fur: (obj: Object, spec: HairSpec?) -> Hair,
    -- Hair of your own: every strand is a list of points from its root to its tip, in the space of the object. With `count`
    -- more strands grow between them. Only for scripts; a scene does not keep the points.
    strands: (obj: Object, strands: { { vector } }, spec: HairSpec?) -> Hair,
    -- The handle of the hair an object has already. Errors if it has none.
    of: (obj: Object) -> Hair,
}

-- CPU height grid drawn as chunked LOD meshes with per-pixel layers and a rapier heightfield collider.
declare terrain: {
    -- Creates a terrain centred on the origin and returns its handle. Unknown keys are errors.
    create: (spec: TerrainSpec) -> Terrain,
}

-- Copies placed by hand: fences, stones, lamps, crowds of props.
declare instances: {
    create: (what: Mesh | Model | Object | PlantKind | string, opts: InstanceOptions?) -> Instances,
}

-- Plants that grow by a rule around the camera, in any number, always the same in the same place.
declare foliage: {
    create: (what: PlantKind | Mesh | Model | Object | string, opts: FoliageOptions) -> Instances,
}

export type CrowdOptions = {
    -- Clips to keep ready. Default: all clips of the model.
    clips: { string }?,
    -- Clip of those who stand. Default: the first one.
    idle: string?,
    -- Clip of those who walk. Default: the `idle` one.
    walk: string?,
    -- Metres per second at which the feet of the `walk` clip do not slide; also how fast people go by default. Default 1.4.
    walk_speed: number?,
    -- Room a person takes, in metres. Default 0.35.
    radius: number?,
    -- The ground to stand on. Without it people keep the height of their way.
    terrain: Terrain?,
    -- Turn in radians for a model whose front is not +Z.
    front: number?,
    -- Metres at which the last people vanish. Default 500.
    distance: number?,
    -- People thin out from this share of the distance on, 0..1 (1 = never).
    thin_from: number?,
    -- Metres up to which people cast shadows. Default 60.
    shadow_distance: number?,
    -- Size of the squares people are culled in, in metres, 4..64. Default 16.
    cell: number?,
}

-- One person, as `crowd:get` tells it.
export type CrowdPerson = {
    position: vector,
    velocity: vector,
    -- Turn around the vertical axis in radians.
    rotation: number,
    scale: number,
    color: Color,
    walking: boolean,
    clip: string,
}

-- Thousands of people of one model. A person is a number, not an object. Where a call takes `who`, that is a number, a
-- list of numbers, or nil for everybody.
declare extern type Crowd with
    -- People there are now. Read-only.
    count: number
    -- The object that carries the crowd: hide or move it. Read-only.
    object: Object
    -- Names of the clips. Read-only.
    clips: { string }
    -- Adds a person at a point and returns its number, or people at a list of points and returns the list of numbers.
    -- The numbers of removed people are given out again.
    function add(self, at: vector | { vector }, opts: { rotation: number?, scale: number?, color: ColorLike? }?): any
    function remove(self, who: (number | { number })?): ()
    function clear(self): ()
    -- Sends people to a point or along a list of points, past each other. `loop` goes on from the last point to the first.
    function walk(self, who: (number | { number })?, way: vector | { vector }, opts: { speed: number?, loop: boolean? }?): ()
    function stop(self, who: (number | { number })?): ()
    -- Plays a clip until the next `walk`; without a clip the crowd chooses between `idle` and `walk` again.
    function play(self, who: (number | { number })?, clip: string?, opts: { fade: number?, speed: number?, loop: boolean? }?): ()
    -- Puts people somewhere at once.
    function place(self, who: (number | { number })?, at: vector, rotation: number?): ()
    function get(self, who: number): CrowdPerson
    -- Numbers of the people around a point, nearest first.
    function near(self, at: vector, radius: number): { number }
    -- People keep this many metres away from an object, a player or a car; 0 ends it.
    function avoid(self, object: Object, radius: number): ()
    function destroy(self): ()
end

-- Crowds of one animated model: the graphics card bends every person, so thousands cost little.
declare crowd: {
    create: (model: Model | string, opts: CrowdOptions?) -> Crowd,
}

-- ===================================================================== sound

declare sound: {
    -- A file, or the name of a sound from `sound.define` or `sounds.toml`; `volume` and `pitch` then multiply its own.
    play: (path: string, opts: SoundOptions?) -> Sound,
    -- Plays a sound made from a description, with no file.
    synth: (patch: SynthPatch, opts: SoundOptions?) -> Synth,
    -- The samples of such a sound: a buffer of f32, one channel. `seconds` counts when the patch has no length (default 1),
    -- `rate` is 48000 when left out.
    render: (patch: SynthPatch, seconds: number?, rate: number?) -> buffer,
    -- Plays samples: a buffer of f32 or a list of numbers from -1 to 1, one channel, at most 2880000.
    from_samples: (samples: buffer | { number }, rate: number?, opts: SoundOptions?) -> Sound,
    -- The frequency of a note in Hz.
    note: (name: Pitch) -> number,
    define: (name: string, spec: SoundSpec) -> (),
    -- Names of the defined sounds.
    names: () -> { string },
    -- Starts with the first section.
    music: (opts: { sections: { MusicSection }, bus: (string | Bus)?, volume: number?, fade_in: number? }) -> Music,
    playlist: (tracks: { string }, opts: { volume: number?, pitch: number?, bus: (string | Bus)?, crossfade: number?, looped: boolean? }?) -> Playlist,
    reverb_zone: (opts: ReverbZoneOptions) -> ReverbZone,
    bus: (name: string) -> Bus,
    volume: number,
    -- Most sounds at once (default 128, at most 512); playlists and music do not count.
    max_voices: number,
    -- How many are heard now, and how many loops go on in silence.
    voices: () -> (number, number),
    stop_all: (fade: number?) -> (),
    enabled: () -> boolean,
}

-- The microphone of the player. It is closed until the game opens it, and the system may ask the player first.
declare mic: {
    -- The device of the system, or one of `mic.devices()`. False and the reason when there is none. What goes wrong while
    -- opening shows a moment later in `mic.error`.
    start: (device: string?) -> (boolean, string?),
    stop: () -> (),
    devices: () -> { string },
    -- What was heard since the last call, at most ten seconds: a buffer of f32, one channel, `mic.rate` a second.
    read: () -> buffer,
    on: boolean,
    -- loudness now, 0..1
    level: number,
    -- 48000
    rate: number,
    error: string?,
}

-- Players of a network game talk to each other.
declare voice: {
    -- While true, what the microphone hears is sent. The microphone opens by itself.
    talk: boolean,
    -- whether something is sent right now
    talking: boolean,
    -- How a player is heard, or everybody with "all". What is not named stays as it was.
    set: (who: number | "all", opts: VoiceOptions) -> (),
    -- loudness of a player now, 0..1
    level: (player: number) -> number,
    -- the players who are heard now
    speakers: () -> { number },
    -- Host: whether `to` may hear `from`. Asked about four times a second for every pair; without it all hear all.
    route: ((from: number, to: number) -> boolean)?,
    -- Quieter than this is not sent, 0..1 (default 0.01); 0 sends everything.
    gate: number,
    -- Brings quiet and loud microphones to the same volume (default true).
    auto_level: boolean,
    -- bits per second, 6000 to 128000 (default 24000)
    bitrate: number,
    -- The player hears themself, also without a session: for a settings screen.
    echo: boolean,
}

-- ===================================================================== 2D drawing (inside render())

declare draw: {
    rect: (x: number, y: number, w: number, h: number, color: ColorLike?, opts: RectOptions?) -> (),
    -- a frame picture: its corners keep their size, its edges and its middle stretch
    nine: (texture: Texture | string, x: number, y: number, w: number, h: number, opts: NineOptions?) -> (),
    -- draws what the function draws over everything else of the layer
    on_top: (body: () -> ()) -> (),
    circle: (x: number, y: number, r: number, color: ColorLike?, opts: { line: number? }?) -> (),
    line: (x1: number, y1: number, x2: number, y2: number, color: ColorLike?, width: number?) -> (),
    polygon: (points: { number }, color: ColorLike?, opts: { line: number? }?) -> (),
    sprite: (texture: Texture | string, x: number, y: number, opts: {
        w: number?, h: number?, scale: number?, rotation: number?, color: ColorLike?, align: Align?,
        flip_x: boolean?, flip_y: boolean?, region: { number }?, grid: { number }?, frame: number?, frames: { number }?, fps: number?,
        filter: ("nearest" | "linear")?,
    }?) -> (),
    -- Light what is drawn after it on its layer: a point of light with a radius, applied per pixel on the GPU.
    -- `shadows` makes 2D bodies and solid tile cells (merged into long walls) between it and a shape cast a shadow;
    -- `soft` is the width of the shadow edge in pixels. `layer` defaults to the current draw layer.
    light2d: (opts: {
        x: number?, y: number?, color: ColorLike?, energy: number?, radius: number?, falloff: number?,
        shadows: boolean?, soft: number?, layer: ("ui" | "scene")?,
    }?) -> (),
    -- Draws the bones of an object's attached 2D skeleton as lines and joints.
    bones: (object: Object, opts: { color: ColorLike?, width: number? }?) -> (),
    sprites: (entries: { { texture: Texture | string, x: number, y: number, depth: number?, opts: { [string]: any }? } }) -> (),
    -- Draw on the active canvas layer at x,y in virtual pixels; return the text block's width and height.
    text: (text: string | number, x: number, y: number, opts: TextOptions?) -> (number, number),
    measure: (text: string | number, opts: { size: number?, font: Font?, width: number? }?) -> (number, number),
    push: () -> (),
    pop: () -> (),
    translate: (x: number, y: number) -> (),
    rotate: (radians: number) -> (),
    scale: (sx: number, sy: number?) -> (),
    layer: (name: ("ui" | "scene")?) -> string,
    filter: (mode: "nearest" | "linear") -> (),
    stats: () -> { [string]: number },
    tilemap: (map: Tilemap, x: number, y: number, opts: { scale: number?, layer: string?, color: ColorLike?, filter: ("nearest" | "linear")? }?) -> (),
    -- what is drawn next is seen from (x, y) in the middle of the screen (undo with draw.push / draw.pop)
    camera: (x: number, y: number, zoom: number?, rotation: number?) -> (),
    -- Snap the camera to the active layer's pixel grid and use nearest-neighbour filtering.
    pixel_camera: (x: number, y: number, zoom: number?) -> (),
    spark_badge: (opts: { align: Align?, margin: number?, width: number?, alpha: number?, x: number?, y: number? }?) -> (boolean, boolean),
}

export type WidgetId = string | number
export type UiRect = { x: number, y: number, w: number, h: number }
export type UiSpan = { text: string?, text_key: string?, color: ColorLike? }
export type UiAnchor = { x0: number?, y0: number?, x1: number?, y1: number?, left: number?, top: number?, right: number?, bottom: number? }

-- One item of a ui.flex layout. Main-axis and cross-axis sizes are virtual pixels, the same space as ui.split.
export type UiFlexItem = {
    -- Main-axis size before growing or shrinking: a number of virtual pixels, or "*" / "2*" for a share weight (basis 0 and grow 1 / 2), exactly like a ui.split size. An explicit grow overrides the share weight. Default 0.
    basis: (number | string)?,
    -- Unitless weight of the free main-axis space the item takes: 2 takes twice as much as 1. Default 0 (no growth).
    grow: number?,
    -- Unitless weight of the overflow the item gives up when space is short: 0 keeps its basis. Default 1.
    shrink: number?,
    -- Main-axis minimum, in virtual pixels. Default 0. The name avoids min, which a slider node uses for its range.
    min_size: number?,
    -- Main-axis maximum, in virtual pixels. Default no limit (math.huge).
    max_size: number?,
    -- Cross-axis size, in virtual pixels. Default nil: fill the line (the cross size the layout gives).
    cross: number?,
}

-- Options of ui.flex. All sizes are virtual pixels, the same space as ui.split.
export type UiFlexOptions = {
    -- Main axis: "row" (default) lays items left to right, "column" lays them top to bottom.
    direction: ("row" | "column")?,
    -- Space between items and between wrapped lines, in virtual pixels. Default 0.
    gap: number?,
    -- Space between the rectangle's edge and the content, in virtual pixels; one number for all four sides. Default 0.
    padding: number?,
    -- Where items sit on the cross axis (top/bottom in a row, left/right in a column): "start", "center", "end" or "stretch" (fills the line). Default "stretch".
    align: ("start" | "center" | "end" | "stretch")?,
    -- Where the items sit as a group on the main axis. Default "start".
    justify: ("start" | "center" | "end")?,
    -- Start a new line when the items do not fit. Default false. With no explicit cross, the container's cross axis is divided evenly between the lines.
    wrap: boolean?,
    -- The items to lay out, in drawing order. Required: at least one item.
    items: { UiFlexItem },
}

-- What a style can say; see ui.define_style. Colors, border and corners of a style with `transition` change over that many seconds.
export type UiStyleFields = {
    extends: string?, background: ColorLike?, border: ColorLike?, text: ColorLike?, text_size: number?, pad: number?, gap: number?,
    -- background under the mouse and while pressed
    hover: ColorLike?, pressed: ColorLike?,
    radius: (number | { number })?, border_width: number?, gradient: Gradient2d?, shadow: BoxShadow?, blur: number?,
    -- a frame picture instead of the plain box, tinted by the background (see draw.nine)
    image: (Texture | string)?, image_border: (number | { number })?, image_scale: number?, image_tile: boolean?,
    -- outline and glow of the text
    outline: number?, outline_color: ColorLike?, glow: number?, glow_color: ColorLike?,
    transition: number?,
}

-- Style of a retained-view node. pad and gap are virtual pixels, as in ui.split. align/justify/wrap switch a row or column to flex layout (see ui.flex).
export type UiViewStyle = {
    -- A named style from ui.define_style: its fields fill in whatever this table leaves unset.
    name: string?,
    -- Space between the container's edge and its children, in virtual pixels. Default 0.
    pad: number?,
    -- Space between the children of a row, column or grid, in virtual pixels. Default 0.
    gap: number?,
    -- The text colour (`text`, or its old name `color`) and size: both inherit to child nodes unless they set their own.
    background: ColorLike?, border: ColorLike?, color: ColorLike?, text: ColorLike?, text_size: number?,
    -- Cross-axis alignment of a row/column's children: start, center, end or stretch (default). Uses the ui.flex solver.
    align: ("start" | "center" | "end" | "stretch")?,
    -- Main-axis distribution of a row/column's children: start (default), center or end. Uses the ui.flex solver.
    justify: ("start" | "center" | "end")?,
    -- Wrap a row/column's children onto new lines (default false); with no explicit cross, lines share the cross axis evenly.
    wrap: boolean?,
    hover: ColorLike?, pressed: ColorLike?, radius: (number | { number })?, border_width: number?, gradient: Gradient2d?,
    shadow: BoxShadow?, blur: number?, image: (Texture | string)?, image_border: (number | { number })?, image_scale: number?,
    image_tile: boolean?, outline: number?, outline_color: ColorLike?, glow: number?, glow_color: ColorLike?, transition: number?,
}
export type UiViewValue = string | number | boolean
-- One node of a retained view. A child of a row or column also takes the flex keys below; a slider's min/max stay its value range.
export type UiViewNode = {
    kind: "row" | "column" | "grid" | "overlay" | "scroll" | "panel" | "label" | "rich_text" | "button" | "checkbox" | "slider" | "text_field" | "text_area"
        | "image" | "progress" | "dropdown",
    -- A style name (a string) or inline fields, which may carry name = "a style" for the fields they leave unset.
    id: string?, children: { UiViewNode }?, style: (UiViewStyle | string)?, anchor: UiAnchor?, size: (number | string)?,
    -- Flex key of a child of a row/column: unitless weight of the free main-axis space (default 0). Any flex key switches the container to the ui.flex solver.
    grow: number?,
    -- Flex key: unitless weight of the overflow the child gives up when space is short (default 1).
    shrink: number?,
    -- Flex key: main-axis size in virtual pixels, or "*" / "2*" for a share weight. Default: inherited from size, else 0.
    basis: (number | string)?,
    -- Flex key: main-axis minimum in virtual pixels (default 0). Not the slider range, which is min/max.
    min_size: number?,
    -- Flex key: main-axis maximum in virtual pixels (default no limit).
    max_size: number?,
    -- Flex key: cross-axis size in virtual pixels. Default nil: fill the line.
    cross: number?,
    columns: { number | string }?, rows: { number | string }?, text: string?, text_key: string?, spans: { UiSpan }?,
    value: UiViewValue?, label: string?, min: number?, max: number?,
    -- where the text of a label sits in its cell
    text_align: ("left" | "center" | "right")?, text_valign: ("top" | "middle" | "bottom")?,
    -- of an `image`; `tint` also colors a `progress`
    texture: (Texture | string)?, tint: ColorLike?,
    -- of a `dropdown`, whose value is the number of the chosen one
    options: { string }?,
    -- false leaves the node out; it keeps its place
    visible: boolean?,
    -- shown next to the mouse that rests on the node
    tooltip: string?,
}
-- What ui.view_set changes.
export type UiViewChange = {
    text: string?, text_key: string?, value: UiViewValue?, visible: boolean?, texture: (Texture | string)?, tint: ColorLike?,
    spans: { UiSpan }?, options: { string }?, tooltip: string?,
}
export type UiSurfaceOptions = {
    -- size of the screen the function draws on, in its own pixels; default that of the texture, or of the window in logical pixels
    width: number?, height: number?,
    background: ColorLike?,
    -- the object that shows the texture: the player points at it with the mouse, or with the middle of the view while the mouse is locked
    object: Object?,
    -- from how far, in metres (default 3)
    reach: number?,
}
export type UiViewEvent = { id: string, kind: "click" | "change" | "submit", value: UiViewValue }
export type UiTheme = {
    panel: ColorLike?, widget: ColorLike?, widget_hover: ColorLike?, widget_pressed: ColorLike?,
    border: ColorLike?, track: ColorLike?, fill: ColorLike?, fill_hover: ColorLike?,
    check: ColorLike?, text: ColorLike?, focus: ColorLike?, button_text_size: number?,
    -- corner radius of the widgets, and seconds their colors take to change
    radius: number?, transition: number?,
}

declare ui: {
    -- sets widget colors and label size; omitted fields use defaults, no argument restores the default theme
    theme: (options: UiTheme?) -> (),
    -- defines (or redefines) a named style; extends names a style whose fields it starts from
    define_style: (name: string, fields: UiStyleFields) -> (),
    -- the named style resolved over the theme: every field filled in, colours as "#rrggbbaa"
    style: (name: string) -> { name: string, background: string, border: string, text: string, text_size: number, pad: number, gap: number },
    -- defines several styles by name; one may extend another of them
    define_styles: (styles: { [string]: UiStyleFields }) -> (),
    -- only the fields the style and the styles it extends actually set
    style_fields: (name: string) -> UiStyleFields,
    -- every defined style name, sorted
    styles: () -> { string },
    -- pushes a named style and/or inline fields as the active style; an unknown name is an error
    push_style: (name: string?, fields: UiStyleFields?) -> (),
    -- pops the innermost pushed style; true when there was one
    pop_style: () -> boolean,
    -- calls draw with the named style pushed, and pops it even when draw raises
    with_style: (name: string, draw: () -> ()) -> (),
    -- mounts a copy of the widget tree and owns its control values across frames
    -- a path of a `*.ui.toml` file mounts that file; while the game is made, a saved change shows at once
    mount: (id: WidgetId, root: UiViewNode | string) -> (),
    -- defines the styles of a `*.ui.toml` file and returns its tree
    load: (path: string) -> UiViewNode,
    unmount: (id: WidgetId) -> (),
    -- draws a mounted tree and returns control events in drawing order
    view: (id: WidgetId, x: number, y: number, w: number, h: number) -> { UiViewEvent },
    view_value: (id: WidgetId, node: string, value: UiViewValue?) -> UiViewValue?,
    -- changes a mounted node: its text, picture, options, whether it is there
    view_set: (id: WidgetId, node: string, fields: UiViewChange) -> (),
    -- where a node was drawn last; nil when it was not
    view_rect: (id: WidgetId, node: string) -> UiRect?,
    -- a number or a color on its way to `target`, which it reaches in `seconds` (default 0.15); call it every frame
    animate: ((id: WidgetId, target: number, seconds: number?) -> number) & ((id: WidgetId, target: ColorLike, seconds: number?) -> Color),
    -- draws an interface into a Texture.target or a window of window:open; true while the player points at it
    surface: (texture: Texture | GameWindow, options: UiSurfaceOptions?, body: () -> ()) -> boolean,
    -- something to pick up and carry; preview(x, y, payload) draws the copy under the mouse. "drop" on the frame it is let go
    drag: (id: WidgetId, x: number, y: number, w: number, h: number, payload: any, preview: ((x: number, y: number, payload: any) -> ())?) -> ("click" | "start" | "drag" | "drop")?,
    -- a place to drop things on: what was dropped here this frame, and what hangs over it now
    drop: (id: WidgetId, x: number, y: number, w: number, h: number, accepts: ((payload: any) -> boolean)?) -> (any, any),
    -- what is being carried
    dragging: () -> any,
    cancel_drag: () -> (),
    -- a hint next to the mouse that rests on the rectangle for `delay` seconds (default 0.4); true while it is shown
    tooltip: (x: number, y: number, w: number, h: number, text: string, delay: number?) -> boolean,
    anchor: (x: number, y: number, w: number, h: number, left: number, top: number, right: number, bottom: number, offsets: UiAnchor?) -> UiRect,
    -- assigns a screen reader label to a widget just drawn this frame
    describe: (id: WidgetId, label: string) -> (),
    button: (id: WidgetId, x: number, y: number, w: number, h: number, text: string) -> boolean,
    slider: (id: WidgetId, x: number, y: number, w: number, h: number, value: number, min: number?, max: number?) -> number,
    checkbox: (id: WidgetId, x: number, y: number, size: number, checked: boolean) -> boolean,
    panel: (x: number, y: number, w: number, h: number, color: ColorLike?, border: ColorLike?) -> boolean,
    label: (x: number, y: number, text: string, size: number?, color: ColorLike?) -> (),
    measure: (text: string, size: number?) -> (number, number),
    rich_text: (x: number, y: number, spans: { UiSpan }, size: number?) -> number,
    image: (x: number, y: number, w: number, h: number, texture: Texture | string, tint: ColorLike?) -> (),
    progress: (x: number, y: number, w: number, h: number, t: number, color: ColorLike?) -> (),
    -- the text (changed by typing), and true on the frame Enter was pressed in it
    text_field: (id: WidgetId, x: number, y: number, w: number, h: number, text: string, opts: { hint: string?, max: number? }?) -> (string, boolean),
    -- Enter inserts a line break and Ctrl+Enter submits
    text_area: (id: WidgetId, x: number, y: number, w: number, h: number, text: string, opts: { hint: string?, max: number? }?) -> (string, boolean),
    -- calls `body(top)` with the y where the content starts; what sticks out is cut off, the wheel scrolls
    scroll: (id: WidgetId, x: number, y: number, w: number, h: number, content_height: number, body: (top: number) -> ()) -> (),
    -- cells of a rectangle: pixels, or "*" / "2*" for shares of the rest
    split: (x: number, y: number, w: number, h: number, direction: "row" | "column", sizes: { number | string }, gap: number?) -> { UiRect },
    -- flex layout of one row or column: one rect per item, in order (see UiFlexOptions)
    flex: (x: number, y: number, w: number, h: number, options: UiFlexOptions) -> { UiRect },
    -- grid[row][column]; sizes are pixels or shares, as in ui.split
    grid: (x: number, y: number, w: number, h: number, columns: { number | string }, rows: { number | string }, column_gap: number?, row_gap: number?) -> { { UiRect } },
    -- a row of tab buttons; returns the number of the selected tab (1-based)
    tabs: (id: WidgetId, x: number, y: number, w: number, h: number, names: { string }, selected: number, accent: ColorLike?) -> number,
    -- a button that opens a list of options below it; returns the number of the selected option
    dropdown: (id: WidgetId, x: number, y: number, w: number, h: number, options: { string }, selected: number?, placeholder: string?) -> number?,
    -- a dialog over a dimmed backdrop; body(x, y, w, h) draws the content; true on the frame it is closed (Close or Escape)
    modal: (id: WidgetId, w: number, h: number, title: string, body: (x: number, y: number, w: number, h: number) -> (), close_text: string?) -> boolean,
    -- a yes/no dialog on ui.modal; returns "ok" or "cancel" (Close, Escape) on the frame it is answered, nil while it is open
    confirm: (id: WidgetId, title: string, message: string, ok_text: string?, cancel_text: string?) -> ("ok" | "cancel")?,
    -- a scrolling list of rows of one height; row(index, y, width) is called only for visible rows (1-based); returns how many it drew
    list: (id: WidgetId, x: number, y: number, w: number, h: number, count: number, row_height: number, row: (index: number, y: number, w: number) -> ()) -> number,
    -- a table with a header and a virtual list of rows; columns width is pixels or "*" / "2*"; cell(row, column, x, y, w, h) draws a cell; returns how many rows it drew
    table: (id: WidgetId, x: number, y: number, w: number, h: number, columns: { { title: string, width: (number | string)?, color: ColorLike? } }, count: number, row_height: number, cell: (row: number, column: number, x: number, y: number, w: number, h: number) -> ()) -> number,
    -- nodes { label, id?, children? } one row each; "+" / "-" open nodes; returns the path of the node clicked this frame ("/Root/Child") and the height used
    tree: (id: WidgetId, x: number, y: number, w: number, row_height: number, nodes: { { label: string, id: string?, children: { any }? } }) -> (string?, number),
    -- arrows, Tab and gamepad move the focus; Enter / A presses the focused widget
    navigation: (on: boolean?) -> boolean,
    focus: (id: WidgetId?) -> (),
    focused: (id: WidgetId?) -> boolean,
    -- starts the focus order at the first focusable widget that is not skipped (true), or leaves it free (false)
    initial_focus: (on: boolean?) -> boolean,
    -- keeps a widget out of the focus order (default true)
    focus_skip: (id: WidgetId, skip: boolean?) -> (),
    -- moves the focus to the first focusable widget; false when there is none
    focus_first: () -> boolean,
    hovered: () -> boolean,
}

-- Shapes for the `solid` component. They stand on y = 0 with their middle at the origin; stairs and slopes rise towards -Z.
declare Solid: {
    box: (size: vector) -> SolidShape,
    -- `sides` around the vertical axis (default 16)
    cylinder: (size: vector, sides: number?) -> SolidShape,
    cone: (size: vector, sides: number?) -> SolidShape,
    sphere: (size: vector, sides: number?) -> SolidShape,
    wedge: (size: vector) -> SolidShape,
    -- without `steps` each one is about 18 cm high
    stairs: (size: vector, steps: number?) -> SolidShape,
    -- a bow over an opening; `wall` is how thick it is (default 0.15 of the width)
    arch: (size: vector, wall: number?, sides: number?) -> SolidShape,
    -- an outline on the ground (x and z of the points) pulled up; it may have dents
    prism: (outline: { vector }, height: number) -> SolidShape,
    -- points, and for each face the numbers of its points, counter-clockwise from outside
    custom: (points: { vector }, faces: { { number } }) -> SolidShape,
    from_text: (text: string) -> SolidShape,
}

-- The 24 turns of a piece in a `blocks` level.
declare Blocks: {
    -- The turn after quarter turns (default 1) about an axis of the level.
    turned: (turn: number, axis: "x" | "y" | "z" | vector, quarters: number?) -> number,
    -- A turn as a rotation, and the turn closest to a rotation.
    rotation: (turn: number) -> vector,
    turn_of: (rotation: vector) -> number,
}

declare Tilemap: {
    new: (opts: {
        texture: Texture | string,
        -- Size of a cell. Default 16.
        tile: (number | vector | { number })?,
        -- Size of one picture of the texture when it is not that of a cell. It stands on the lower left corner of the cell.
        art: (number | vector | { number })?,
        columns: number, set_columns: number?, solid: { number }?,
        data: { number }?, layers: { { name: string, data: { number } } }?,
        -- Default "orthogonal".
        orientation: ("orthogonal" | "isometric" | "staggered" | "hexagonal")?,
        -- As in Tiled: rows ("y") or columns ("x") are moved, the odd or the even ones. Default "y" and "odd".
        stagger_axis: ("x" | "y")?, stagger_index: ("odd" | "even")?,
        -- Length of the straight side of a hexagon.
        side_length: number?,
    }) -> Tilemap,
    -- Load a Tiled JSON map of any orientation by path or asset ID. Use CSV layer data and image atlases (inline or external .tsj).
    -- A boolean spark.markers on a layer or group excludes its cells from automatic drawing and collisions.
    -- Read points and rectangles with map:objects or map:object. An object-only level needs no tileset.
    load: (path: string) -> Tilemap,
}

declare screen: {
    width: number,
    height: number,
    scale: number,
    -- Ambient light every 2D draw of the frame starts from; white (the default) leaves colors unchanged. Dark +
    -- lights = night. The GPU applies it to the whole frame, so its position among the draws does not matter.
    ambient: ColorLike,
    pixel_width: number,
    pixel_height: number,
    -- how many times brighter than white the picture can be now: 1 unless graphics.hdr works on this monitor
    headroom: number,
    mouse: () -> (number, number),
    center: () -> (number, number),
}

-- ===================================================================== input and time

-- Axes as the player holds the pad: x to the right, y up out of its face, z towards the player.
export type PadMotion = {
    -- turning in radians per second, counter-clockwise: x = nose up, y = to the left, z = rolling to the left
    gyro: vector,
    -- in g; a pad at rest reads 1 g upwards
    acceleration: vector,
    -- where the ground is: a steady unit vector
    down: vector,
}

declare input: {
    down: (key: Key) -> boolean,
    pressed: (key: Key) -> boolean,
    released: (key: Key) -> boolean,
    -- went down or auto-repeated this frame (key held): menus, text fields
    repeated: (key: Key) -> boolean,
    -- text typed this frame (keyboard layout and IME aware, no control characters); "" if none
    text: () -> string,
    mouse_down: (button: MouseButton?) -> boolean,
    mouse_pressed: (button: MouseButton?) -> boolean,
    mouse_released: (button: MouseButton?) -> boolean,
    mouse: () -> (number, number),
    mouse_delta: () -> (number, number),
    wheel: () -> number,
    lock_mouse: (on: boolean?) -> (),
    mouse_locked: () -> boolean,
    pad_down: (button: PadButton, pad: number?) -> boolean,
    pad_pressed: (button: PadButton, pad: number?) -> boolean,
    pad_released: (button: PadButton, pad: number?) -> boolean,
    pad_axis: (axis: PadAxis, pad: number?) -> number,
    pad_stick: (stick: "left" | "right", pad: number?) -> (number, number),
    -- radial dead zone of the sticks, 0..0.95 (default 0.15): inside it an axis is 0, the rest is rescaled to 0..1
    dead_zone: (value: number) -> (),
    pads: () -> number,
    pad_name: (pad: number?) -> string?,
    -- Motion sensors of a pad (DualShock 4, DualSense), or of the first pad that has them; nil without sensors. The first
    -- call turns them on, so it also gives nil until they answer.
    motion: (pad: number?) -> PadMotion?,
    any_pressed: () -> boolean,
    -- vibrates a gamepad, or all: the heavy and the light motor 0..1 (default: the same), seconds (default 0.2, at most 10).
    -- Vibrations add up; 0 stops them. False when there is no gamepad.
    rumble: (low: number, high: number?, seconds: number?, pad: number?) -> boolean,
    -- how strongly the two motors turn now
    rumbling: (pad: number?) -> (number, number),
    -- actions that work only while their set is on: "menu", "driving"
    action_set: (set: string, actions: { [string]: string | { string } }) -> (),
    -- turns these sets on and every other one off; actions outside sets always work
    use_sets: (...string) -> (),
    sets: () -> { string },
    -- seconds the action has been held (0 = up); with `seconds`, true in the one frame it gets that long
    held: ((action: string) -> number) & ((action: string, seconds: number) -> boolean),
    -- let go this frame after a press of at most `seconds` (default 0.25)
    tapped: (action: string, seconds: number?) -> boolean,
    -- names a series of actions, at most `window` seconds apart (default 0.35); without `steps`: was it finished this frame
    combo: ((name: string, steps: { string }, window: number?) -> ()) & ((name: string) -> boolean),
    -- Actions: names bound to keys ("space"), "mouse:left", "pad:a", "pad:left_x+". Replaces the old bindings.
    bind: ((action: string, bindings: string | { string }) -> ()) & ((all: { [string]: string | { string } }) -> ()),
    bindings: ((action: string) -> { string }) & (() -> { [string]: { string } }),
    -- the bindings as plain data for save.set: { action = { "space", "pad:a" } }
    save_bindings: () -> { [string]: { string } },
    -- replaces all bindings from save_bindings; an unknown binding text is an error naming the action and the text
    load_bindings: (bindings: { [string]: string | { string } }) -> (),
    action: (action: string) -> boolean,
    action_pressed: (action: string) -> boolean,
    action_released: (action: string) -> boolean,
    -- 0..1 (how far a stick or trigger is pressed)
    strength: (action: string) -> number,
    -- strength(plus) - strength(minus): -1..1
    axis: (minus: string, plus: string) -> number,
    -- (x, y) from four actions: x = axis(left, right), y = axis(down, up), length at most 1 (diagonals are not faster)
    vector: (left: string, right: string, down: string, up: string) -> vector,
    -- what was pressed this frame, as a binding (a "press a key" menu); nil if nothing
    captured: () -> string?,
}

declare time: {
    dt: number,
    elapsed: number,
    frame: number,
    fps: number,
    unscaled_dt: number,
    unscaled_elapsed: number,
    scale: number,
    fixed_dt: number,
}

-- ===================================================================== scenario tests (spark test only)

export type TestWidget = { id: string, kind: string, x: number, y: number, w: number, h: number, text: string }

-- Exists only in files under tests/ run by `spark test`.
declare test: {
    press: (key: Key) -> (),
    release: (key: Key) -> (),
    tap: (key: Key) -> (),
    hold: (key: Key, seconds: number?) -> (),
    mouse: (x: number, y: number) -> (),
    button: (name: string, down: boolean) -> (),
    pad_button: (button: PadButton, down: boolean) -> (),
    pad_axis: (axis: PadAxis, value: number) -> (),
    tap_pad: (button: PadButton) -> (),
    -- what input.motion gives from the next frame on; acceleration defaults to a pad held flat
    pad_motion: (gyro: vector, acceleration: vector?) -> (),
    click: (x: number?, y: number?, button: string?) -> (),
    text: (s: string) -> (),
    type: (s: string) -> (),
    -- what the player does to a window of window:open: the mouse in its pixels (nil = leaves it), the wheel, its size, the close button
    window_mouse: (window: GameWindow, x: number?, y: number?) -> (),
    window_button: (window: GameWindow, button: MouseButton, down: boolean) -> (),
    window_wheel: (window: GameWindow, amount: number) -> (),
    window_resize: (window: GameWindow, width: number, height: number) -> (),
    window_close: (window: GameWindow) -> (),
    -- The microphone hears this from now on, and then silence: samples as `sound.from_samples` takes them, at 48000.
    speak: (samples: buffer | { number }) -> (),
    -- the interactive widgets drawn last frame, by the id the game gave them (ui.button"save", ...)
    widgets: () -> { TestWidget },
    widget: (id: WidgetId) -> TestWidget,
    -- clicks the middle of the widget
    click_widget: (id: WidgetId) -> (),
    wait: (seconds: number?) -> number,
    frames: (n: number?) -> (),
    wait_until: (condition: () -> boolean, timeout: number?, what: string?) -> (),
    wait_event: (name: string, timeout: number?) -> ...any,
    find: (name: string, timeout: number?) -> Object,
    expect: <T>(cond: T, msg: string?) -> T,
    eq: (actual: any, expected: any, msg: string?) -> (),
    near: (actual: any, expected: any, eps: number?, msg: string?) -> (),
    fail: (msg: string?) -> (),
    step: (name: string) -> (),
    snapshot: (name: string, state: any?) -> (),
    -- every text drawn in the last completed frame (draw.text and ui), in draw order; shadow copies are listed once
    texts: () -> { string },
    -- File paths queued for playback in the last completed frame, including muted and headless runs. Not speaker output.
    -- For a sound triggered on press, read immediately after test.tap("e") or test.press("e") followed by test.frames(2).
    -- test.frames(1) after press is too early: the game has updated but the frame has not finished.
    played_sounds: () -> { string },
    -- true when s is part of any drawn text (reads the last finished frame: call test.frames(1) after a state change)
    sees: (s: string) -> boolean,
    -- true when one drawn string is exactly s
    sees_exact: (s: string) -> boolean,
    expect_script_error: (text: string) -> (),
    expect_text: (s: string, msg: string?) -> (),
    wait_text: (s: string, timeout: number?) -> (),
    -- multiplayer tests (`-- players: N`): this instance's number 1..N, N, and a meeting point of all players
    player: number,
    players: number,
    sync: (name: string, timeout: number?) -> (),
}

-- ===================================================================== saving, window, misc

declare save: {
    -- Store a value in this game's slot. Changes are batched at frame end; nil removes the key.
    set: (key: string, value: any) -> (),
    -- Read a stored value or the supplied default if the key is absent.
    get: <T>(key: string, default: T?) -> T,
    -- Whether this slot contains the key.
    has: (key: string) -> boolean,
    -- Remove a key and return whether it was present.
    delete: (key: string) -> boolean,
    -- Remove game keys but keep the migration version.
    clear: () -> (),
    keys: () -> { string },
    -- Wait for writes. Raises on I/O failure or if another player changed this slot on disk.
    flush: () -> (),
    -- The file backing this slot, or nil for an in-memory headless run.
    path: () -> string?,
    -- the data version stored with the save (0 for a save that never ran save.migrate)
    version: () -> number,
    -- upgrades old saves: the function steps[v] gets the data and turns version v-1 into v (change data in place or return a new table); runs the
    -- missing steps in order, all or nothing, and stores `version`. A save from a newer game is an error and is never overwritten
    migrate: (version: number, steps: { [number]: (data: { [string]: any }) -> { [string]: any }? }) -> number,
}

-- The kind of the main surface, or the name another one was baked with.
export type NavMode = "grid" | "mesh" | string
export type NavArea = { name: string, min: vector, max: vector, cost: number? }
export type NavLink = { from: vector, to: vector, bidirectional: boolean?, cost: number? }

-- One node of a behavior tree. A node is a table whose first entry names it:
-- `{ "selector", child1, child2, ... }`, `{ "sequence", ... }`, `{ "parallel", ... }`; a decorator has one child:
-- `{ "inverter", child }`, `{ "succeeder", child }`, `{ "repeat", n, child }`, `{ "cooldown", seconds, child }`,
-- `{ "wait", seconds, child? }`; a leaf is `{ "condition", fn }` or `{ "action", fn }` (a bare function is an action).
-- Actions return "running", "success" or "failure"; conditions return true/false (or the same strings).
-- A selector re-tests from its first child each tick; a running sequence resumes its action and re-checks the condition children above it.
export type BehaviorNode = any

-- When a state tree goes to another state. All conditions given must hold.
export type StateRule = {
    to: string,
    -- "success", "failure" or "done" (either) of this state's `run`, or the name of an event from `states:send`
    on: string?,
    -- seconds this state has lasted
    after: number?,
    -- the data of the event comes third
    when: ((agent: Object, board: { [string]: any }, data: any) -> boolean)?,
}

-- A state of a state tree; the states inside it stand in the list part of the table.
export type StateSpec = {
    -- unique in the tree; the outermost table may leave it out
    name: string?,
    -- may the state be entered?
    when: ((agent: Object, board: { [string]: any }) -> boolean)?,
    -- how good the state is, for a parent with `pick = "score"`
    score: ((agent: Object, board: { [string]: any }) -> number)?,
    enter: ((agent: Object, board: { [string]: any }) -> ())?,
    -- every tick while the state is active; "success" or "failure" ends it
    run: ((agent: Object, board: { [string]: any }, dt: number) -> any)?,
    -- `next` is the state that takes its place
    exit: ((agent: Object, board: { [string]: any }, next: string?) -> ())?,
    -- where to go from here, the first rule that holds
    go: { StateRule }?,
    -- which inner state to enter: the first that may be entered (default) or the one with the best score
    pick: ("first" | "score")?,
    [number]: StateSpec,
}

export type PerceptionSight = {
    -- how far the agent sees (m)
    -- Default 20.
    range: number?,
    -- horizontal field of view, degrees (360 = all around)
    -- Default 90.
    fov_deg: number?,
    -- physics layers a line of sight is tested against, as in raycast (nil = all layers)
    layers: (string | { string })?,
    -- seconds a last-known position stays in memory after the target disappears
    -- Default 6.
    memory: number?,
    -- objects `visible()` checks; without a list it uses every object tagged `tag`
    targets: { Object }?,
    -- tag `visible()` looks for when `targets` is absent
    -- Default "perceivable".
    tag: string?,
}

export type PerceptionHearing = {
    -- how far a noise of loudness 1 carries (m); louder noises carry proportionally farther
    -- Default 10.
    range: number?,
    -- seconds a heard position stays in `heard()`
    -- Default 6.
    memory: number?,
}

export type PerceptionSpec = { sight: PerceptionSight?, hearing: PerceptionHearing? }

export type SeparationSpec = {
    -- groups push each other apart inside this distance (m)
    -- Default 1.2.
    radius: number?,
    -- how hard the push is (0 = none)
    -- Default 1.
    strength: number?,
}

export type DecalSpec = {
    -- the point on the surface (required)
    position: vector,
    -- image or image path; alpha is coverage. Without one the decal is a solid `color` rectangle
    texture: (Texture | string)?,
    -- the direction the decal faces, out of the surface (default up)
    normal: vector?,
    -- width, height, depth of the box in meters, or one number for a square (depth = half its width); default 1
    size: (vector | number)?,
    -- degrees around `normal`; at 0 the image's top points up on walls and towards +Z on floors
    rotation: number?,
    -- multiplied with the image; alpha fades the decal
    color: ColorLike?,
    -- render layers of the surfaces it marks (default all)
    layers: Layers?,
}

-- Images pressed onto surfaces (bullet holes, footprints, scorch marks, road markings): every opaque surface of the
-- default shader inside the box shows it, lit like the surface. Not saved with the scene; at `decals.max` the oldest goes.
declare decals: {
    add: (opts: DecalSpec) -> Decal,
    clear: () -> (),
    count: () -> number,
    -- read only: the fixed limit of live decals (4096); assigning to it is SPK-1007
    max: number,
}

declare extern type Decal with
    -- false once removed, cleared, or pushed out by newer decals
    alive: boolean
    -- World-space centre. Set a vector to move the projection; reads nil after removal.
    position: vector?
    -- write only: multiplied with the image
    color: ColorLike
    layers: Layers?
    -- removes it; false when it was already gone
    function remove(self): boolean
end

export type ReflectionProbeSpec = {
    -- centre of the box (required): the scene is captured from here
    position: vector,
    -- width, height, depth of the box in meters, or one number for a cube; default 10
    size: (vector | number)?,
    -- how much the probe replaces the sky in a reflection: 0 = sky only, 1 = the probe only; default 1
    blend: number?,
    -- "once" (default): on first sight and when the probe changes; "always": refresh as capture capacity permits; "manual": on update() or field changes
    update: string?,
    -- capture side in pixels, 16 to 128 (rounded down to a power of two); default 128
    resolution: number?,
}

-- A box-shaped capture of the scene, reflected by the surfaces inside it: a mirror in a hallway reflects the hallway
-- instead of the sky. Outside every box, and where `blend` leaves room, surfaces keep reflecting the sky. At most 8
-- probes exist at once; adding one more drops the oldest. Not saved with the scene.
-- Captures include up to 16 nearby point/spot lights, even off camera, with no shadows. Use "always" for moving lights.
declare function reflection_probe(spec: ReflectionProbeSpec): ReflectionProbe

declare extern type ReflectionProbe with
    -- false once removed or pushed out by newer probes
    alive: boolean
    position: vector
    size: vector
    blend: number
    -- "once", "always" or "manual"
    mode: string
    resolution: number
    -- marks the capture stale, so a "manual" probe captures again (a "once" probe also re-captures)
    function update(self): boolean
    -- removes it; false when it was already gone
    function remove(self): boolean
end

-- Walkable places of the level (made from its physics bodies), paths and walking objects.
declare nav: {
    bake: (opts: {
        min: vector?, max: vector?, cell: number?, radius: number?, height: number?, step: number?, slope: number?,
        ignore: Object?, layers: (string | { string })?, name: string?,
    }) -> number,
    -- A grid for a large world, up to 400 million cells, baked tile by tile: near the camera and the agents first, `speed`
    -- tiles per fixed step (default 2), or everything now with `wait`. Returns the number of tiles.
    world: (opts: {
        min: vector?, max: vector?, cell: number?, radius: number?, height: number?, step: number?, slope: number?,
        ignore: Object?, layers: (string | { string })?, name: string?, wait: boolean?, speed: number?,
    }) -> number,
    -- Share of the surface that is baked, 0..1.
    ready: () -> number,
    -- Bakes the tiles of `nav.world` that touch a box again. Returns their number. Sculpted terrain is noticed by itself.
    refresh: (min: vector | Object, max: vector | Object) -> number,
    -- Bake merged polygons, clearance-tested portals and authored traversals. Does not overwrite the grid.
    bake_mesh: (opts: {
        min: vector?, max: vector?, cell: number?, radius: number?, height: number?, step: number?, slope: number?,
        ignore: Object?, layers: (string | { string })?, name: string?, areas: { NavArea }?, links: { NavLink }?,
    }) -> number,
    -- Inspect up to 4096 baked polygons by 1-based index, for debug drawing.
    polygons: (first: number?, count: number?) -> { { vertices: { vector }, area: string } },
    path: (from: vector | Object, to: vector | Object, mode: NavMode?) -> { vector }?,
    nearest: (point: vector | Object, reach: number?, mode: NavMode?) -> vector?,
    go: (object: Object, target: vector | Object, opts: {
        speed: number?, max_speed: number?, radius: number?, stop: number?, turn: boolean?,
        avoidance_priority: number?, mode: NavMode?, surface: NavMode?,
    }?) -> boolean,
    -- Remaining world-space waypoints of the object's trip; nil if it has no agent.
    route: (object: Object) -> { vector }?,
    stop: (object: Object) -> boolean,
    arrived: (object: Object) -> boolean,
    walking: (object: Object) -> boolean,
    -- A dynamic obstacle: agents steer around it; `carve` also cuts the baked surface where it stands (moving the object
    -- moves the cut). `radius`/`pad` add clearance around its bounds (m).
    obstacle: (object: Object, opts: { carve: boolean?, radius: number?, pad: number? }?) -> boolean,
    -- Stops treating the object as an obstacle; a carved surface is restored. False when it was not one.
    unobstacle: (object: Object) -> boolean,
    -- A runtime link between two points; works on both surfaces and joins islands. `on_traverse(object, link)` runs once
    -- per crossing, on the next fixed step. Returns the handle, or errors when a point is off the surface.
    link: (from: vector | Object, to: vector | Object, opts: {
        bidirectional: boolean?, cost: number?, on_traverse: ((object: Object, link: number) -> ())?,
    }?) -> number,
    -- Removes a runtime link by handle; false when it was already gone.
    unlink: (id: number) -> boolean,
    -- Sets the distance multiplier (0.01 to 1000) of a painted area name; false when no painted area has that name yet.
    area: (name: string, cost: number) -> boolean,
    -- Paints a world-space volume with an area name: paths pay its price inside it. Later volumes win overlaps.
    mark: (name: string, min: vector, max: vector) -> boolean,
}

-- Behavior trees, perception and steering for game agents.
declare ai: {
    -- Builds a tree from a BehaviorNode; invalid nodes are errors. Tick it every frame with the agent it controls.
    tree: (root: BehaviorNode) -> BehaviorTree,
    -- Builds a tree of states for game logic: characters, bosses, quests, rounds. Tick it every frame.
    states: (root: StateSpec) -> StateTree,
    -- Senses for one object. `sight` tests range, cone and a raycast; `hearing` receives `ai.noise`.
    perceive: (object: Object, spec: PerceptionSpec) -> Perception,
    -- Makes a noise heard by every perceiver in range; loudness scales that range. Returns how many heard it.
    noise: (position: vector, loudness: number?) -> number,
    -- Follows a nav route with arrival slowing; false when there is no route.
    move_to: (object: Object, point: vector | Object, speed: number?) -> boolean,
    -- Runs from a point (or object) to a walkable place away from it; false when there is no route.
    flee: (object: Object, from: vector | Object, speed: number?, distance: number?) -> boolean,
    -- Walks a cycle of points (or objects), advancing on arrival. Returns the current goal; pass the same list each call.
    patrol: (object: Object, points: { vector | Object }, speed: number?) -> vector?,
    -- Pushes close objects apart: kinematic bodies use move, dynamic bodies get an impulse, plain objects shift position.
    separate: (objects: { Object }, opts: SeparationSpec?) -> (),
}

-- A state tree with its own state and blackboard for every agent.
declare extern type StateTree with
    -- One step for `agent`; returns the active state with its parents, such as "combat/attack". nil = none may be entered.
    function tick(self, agent: Object, dt: number?): string?
    -- An event the rules with `on` see at the next tick, once.
    function send(self, agent: Object, event: string, data: any?): ()
    -- Goes to a state now, whatever its `when` says; false when none of its inner states may be entered.
    function go(self, agent: Object, name: string): boolean
    -- The active state with its parents; nil before the first tick.
    function state(self, agent: Object): string?
    -- Is this state, or one inside it, active?
    function is_in(self, agent: Object, name: string): boolean
    function blackboard(self, agent: Object): { [string]: any }
    -- Forgets the agent (or every agent); `exit` is not called.
    function reset(self, agent: Object?): ()
end

-- A behavior tree with its own per-agent state and blackboard. Actions get `(agent, blackboard, dt)`.
declare extern type BehaviorTree with
    -- One step for `agent`; the tree keeps its running nodes, wait timers and blackboard per agent.
    function tick(self, agent: Object, dt: number?): ("success" | "failure" | "running")
    -- The agent's blackboard table, created on first use; the actions share it.
    function blackboard(self, agent: Object): { [string]: any }
    -- Drops the agent's tree state and blackboard (or every agent's when omitted).
    function reset(self, agent: Object?): ()
end

-- Perception for one object: what it sees now and what it remembers.
declare extern type Perception with
    sight: PerceptionSight?
    hearing: PerceptionHearing?
    -- Range, cone and an unobstructed raycast to the target; a sighting refreshes its last-known position.
    function sees(self, target: Object): boolean
    -- The targets seen now (from `sight.targets` or the `sight.tag` search).
    function visible(self): { Object }
    -- Where the target was last seen, or nil once `sight.memory` seconds have passed.
    function last_known(self, target: Object): vector?
    -- Noise positions heard recently, with their loudness.
    function heard(self): { { position: vector, loudness: number } }
    -- Forgets one target, or every sighting and noise when called without one.
    function forget(self, target: Object?): ()
end

-- Texts of the game in several languages.
declare locale: {
    -- "en" until changed; "pt-BR" falls back to "pt", then to `fallback`
    language: string,
    fallback: string,
    -- A `.csv` (key,en,ru,...) or a `.json` of one language (its name, or `language`).
    load: (path: string, language: string?) -> (),
    languages: () -> { string },
    has: (key: string) -> boolean,
    -- the file of an asset in the current language: for "voice/hi.ogg" in Russian "voice/ru/hi.ogg" or "voice/hi.ru.ogg",
    -- then the same in the fallback language, then the path itself
    asset: (path: string) -> string,
}
export type SubtitleOptions = {
    -- how long it stays (default: as long as it takes to read)
    seconds: number?,
    speaker: string?,
    color: ColorLike?,
    -- where it comes from: an arrow shows the side while that is out of view
    from: (vector | Object)?,
    -- a sound and not speech: hidden while `subtitles.captions` is off
    caption: boolean?,
    -- subtitles.play only: goes along with this sound
    sound: Sound?,
}
-- Lines at the bottom of the screen, over everything. Texts may be keys of `locale`. The fields are the settings of the player.
declare subtitles: {
    show: (text: string, opts: SubtitleOptions?) -> number,
    -- the lines of an `.srt` or `.vtt` file, in the current language (see locale.asset)
    play: (path: string, opts: SubtitleOptions?) -> number,
    stop: (id: number) -> boolean,
    playing: (id: number) -> boolean,
    clear: () -> (),
    -- what is shown now, oldest first
    lines: () -> { { id: number, text: string, speaker: string, left: number, caption: boolean } },
    -- the settings a game starts with
    reset: () -> (),
    -- false: nothing is drawn; `lines` still works for a game that draws its own
    enabled: boolean,
    captions: boolean,
    speakers: boolean,
    size: number,
    -- how dark the box behind a line is, 0..1
    background: number,
    -- widest line and distance from the bottom, as parts of the screen
    width: number,
    bottom: number,
    -- most lines at once
    rows: number,
    color: ColorLike,
}
-- The text of a key in the current language; `{name}` is replaced by `params.name`, `params.count` picks the plural form.
declare function tr(key: string, params: { [string]: any }?): string

-- Named messages between a host and its clients (UDP; ADR 0008, 0009). Handlers run at the start of the frame.
declare net: {
    -- Peer number (host 1, clients 2, 3, ...); nil before welcome or after close. Unchanged during reconnect.
    id: number?,
    -- Read-only: true when launched by `spark serve` or `--serve`, even before net.host; false in ordinary headless runs.
    dedicated: boolean,
    is_host: boolean,
    connected: boolean,
    -- A client that sent its hello and waits for the host's answer
    joining: boolean,
    -- A client whose link was lost and that dials the host again (up to 10 s; reliable messages wait)
    reconnecting: boolean,
    -- Host: its fixed-step tick; client: the host's tick now (estimated); nil when not connected
    tick: number?,
    -- Port the host listens on (a client: the host's port)
    port: number?,
    -- The public key of the host as text (a client: of its host): what `join` takes as `key`. nil in `spark test`.
    host_key: string?,
    -- The tick a client shows the objects of others at (`interpolation` behind `tick`); the host: its tick
    view_tick: number?,
    -- Starts hosting; returns the port. Only 127.0.0.1 unless `public = true`. Clients of another game (title) are
    -- refused. max_players counts clients (default 8); the host is always player 1 and is not counted.
    -- max_players: 1 to 1000. migrate: when the host is gone, a client goes on as the host, see net.on("migrate")
    -- secret: keeps `host_key` the same after a restart (from net.new_secret, saved by the game); never send it to anyone
    -- web: players in a browser can join too: the host also listens on the TCP port of the same number. A game in a
    -- browser cannot be the host
    -- open_port: asks the router (UPnP) to let the port through until the session ends. server: a meeting server
    -- ("host:port", "password@host:port", see `spark relay`) for players no open port helps. Both need public = true
    host: (options: { port: number?, max_players: number?, public: boolean?, password: string?, secret: string?, migrate: boolean?, web: boolean?, open_port: boolean?, server: string? }?) -> number,
    -- Host: one line with everything `join` needs (addresses, key, password, server). Read it when you show it: it gets
    -- better when the router answers. nil on a client and in `spark test`
    invite: string?,
    -- Host: who can reach it. asking: an answer is missing yet; address: public, the router let the port through;
    -- code: six characters for `join` with the same server; errors: what did not work. nil on a client
    reach: { asking: boolean, address: string?, code: string?, errors: { string } }?,
    -- Whether the meeting server carries the traffic of this player, because no direct way was found
    relayed: (peer: number) -> boolean,
    -- Starts joining "host:port"; net.on("join") runs when welcomed, net.on("leave") with the reason when refused or after 5 s
    -- key: only the host with this `host_key` is accepted, whoever answers at the address
    -- Also takes an `invite`, or with `server` a code: then it tries every way to the host for up to 12 s
    -- In a browser the host needs `web = true`, and the address may also be "wss://..." (see "Web" in the guide)
    join: (address: string, options: { password: string?, key: string?, server: string? }?) -> (),
    -- A new secret for `host`
    new_secret: () -> string,
    -- "all" (host: every client; client: the host) or a peer number. Data: numbers, strings, booleans, vectors, tables; <= 64 KiB
    send: (to: "all" | number, name: string, data: any, options: { channel: ("reliable" | "unreliable" | "sequenced")? }?) -> (),
    -- One handler per name: "join" (peer), "leave" (peer, reason), "migrate" (the number the new host had) or a message
    -- name (peer, data); nil removes it
    on: (name: string, handler: ((peer: number, data: any) -> ())?) -> (),
    -- The other side only: the host's clients, or { 1 } on a client; empty while joining or closed, never includes id.
    peers: () -> { number },
    kick: (peer: number) -> (),
    -- migrate = false: a session that could go on with another host ends for everybody
    close: (options: { migrate: boolean? }?) -> (),
    -- Replication: states per second (1..120, default 20)
    send_rate: number,
    -- Replication: bytes per second per client (default 65536)
    bandwidth: number,
    -- Replication: seconds clients show objects in the past (0..1, default 0.1)
    interpolation: number,
    -- Replication: clients get no state updates of objects farther than this (metres) from their first owned object;
    -- the initial scene and spawns still arrive. nil = no limit.
    relevance: number?,
    -- Replication: metres per second an owner removes its disagreement with the host (0 = all at once, default 20)
    correction_speed: number,
    -- Replication: a disagreement bigger than this (metres) snaps to the host's pose instead of being smoothed (default 4)
    snap_distance: number,
    -- Host: sends the object (and its children) to every client and keeps transform and `sync` fields in step.
    -- owner: the player who moves it (default 1, the host); validate(peer, position, rotation) may refuse its moves;
    -- always: sent whatever the distance (net.relevance)
    replicate: (obj: Object, options: { sync: { string }?, owner: number?, validate: ((peer: number, position: vector, rotation: vector) -> boolean)?, always: boolean? }?) -> (),
    -- The player who moves a replicated object (1 = the host); nil when not replicated
    owner: (obj: Object) -> number?,
    -- The player's own body: the last move the host acknowledged, how many moves are unconfirmed and how far the last one
    -- disagreed (metres); nil when this client does not own the object or nothing was acknowledged yet
    prediction: (obj: Object) -> { sequence: number, pending: number, error: number, position: vector }?,
    -- Host: the owner jumps to where the host has the object
    correct: (obj: Object) -> (),
    -- Host: runs `look` while the replicated objects stand where the player saw them when it sent the message being
    -- handled, and returns what it returned. For shots: raycasts and overlaps inside hit what the player aimed at.
    -- tick: the `view_tick` the player sent along, more exact than the estimate
    rewind: <T...>(peer: number, look: () -> T..., options: { tick: number? }?) -> T...,
    -- Host: the furthest `rewind` goes back, in seconds (0..2, default 0.5)
    max_rewind: number,
    -- Calls the method named by `method` (an rpc_... name, e.g. "rpc_open") on the object's script on the other side:
    -- method(self, peer, ...) (client -> host, host -> every client)
    rpc: (obj: Object, method: string, ...any) -> (),
    -- Whether the object is replicated (host: sent; client: received)
    replicated: (obj: Object) -> boolean,
    -- Link quality: rtt (seconds), loss (0..1), bytes_sent, bytes_received; nil for an unknown peer
    stats: (peer: number) -> { rtt: number, loss: number, bytes_sent: number, bytes_received: number }?,
}

declare discord: {
    connect: (app_id: string) -> (),
    set: (presence: {
        details: string?,
        state: string?,
        large_image: string?,
        large_text: string?,
        small_image: string?,
        small_text: string?,
        start: (boolean | number)?,
        finish: number?,
        buttons: { { label: string, url: string } }?,
    }) -> (),
    clear: () -> (),
    shutdown: () -> (),
    status: () -> "off" | "connecting" | "connected",
}

-- Background jobs: the work runs on a worker thread, the frame only collects the result (one worker per CPU core less one, at least 4).
declare jobs: {
    -- a UTF-8 text file of the game (at most 16 MiB); handle:get() is its text
    read_text: (path: string) -> Loading,
    -- runs a Luau chunk in a fresh bounded VM on another core; the chunk receives input as ... and returns plain data.
    -- time_limit in seconds (default 0.25, up to 60), memory_limit in MiB (default 16, up to 512)
    compute: (source: string, input: any?, options: { time_limit: number?, memory_limit: number? }?) -> Loading,
    -- UTF-8 HTTPS GET from a hostname in game.toml http_hosts; get() returns { status, text }
    fetch: (url: string) -> Loading,
}

export type HttpOptions = {
    headers: { [string]: string }?,
    -- in seconds, 0.1..120 (default 10)
    timeout: number?,
}
export type HttpRequest = {
    url: string,
    method: ("GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE")?,
    headers: { [string]: string }?,
    -- a string goes out as it is, a table as JSON, a buffer as bytes
    body: (string | buffer | { [any]: any })?,
    timeout: number?,
}

-- Requests to the hosts in `http_hosts` of game.toml, on worker threads. get() of the handle returns
-- { status, ok, headers, text, json }: `ok` is true for 200..299, `json` the parsed body of a JSON answer.
declare http: {
    get: (url: string, opts: HttpOptions?) -> Loading,
    post: (url: string, body: (string | buffer | { [any]: any })?, opts: HttpOptions?) -> Loading,
    request: (request: HttpRequest) -> Loading,
    -- a WebSocket (wss://); at most 16 are open at a time
    socket: (url: string, opts: { headers: { [string]: string }? }?) -> Socket,
}

export type ConsoleCommandOptions = {
    help: string?,
    -- the words after the name, like "<item> [count]"
    usage: string?,
    -- works only while console.cheats is true
    cheat: boolean?,
    -- what Tab offers for the word being typed
    complete: ((word: string) -> { string })?,
}
export type ConsoleSettingOptions = {
    help: string?,
    min: number?,
    max: number?,
    -- the only texts it may be
    options: { string }?,
    cheat: boolean?,
    -- called after the value changed
    changed: ((value: any) -> ())?,
}

-- The console over the running game: ` opens it. `help` lists what it knows, Tab completes, `=` before a line runs it as Luau while the
-- game is made. While it is open the game gets no input.
declare console: {
    -- the words after the name arrive as strings; what the function returns is printed
    command: (name: string, action: (...string) -> any, opts: ConsoleCommandOptions?) -> (),
    -- a value to read and change by name; the first value decides whether it is a switch, a number or a text
    setting: (name: string, value: boolean | number | string, opts: ConsoleSettingOptions?) -> (),
    get: (name: string) -> any,
    set: (name: string, value: boolean | number | string) -> (),
    -- as if it was typed; `;` separates commands. False when one failed.
    run: (line: string) -> boolean,
    print: (...any) -> (),
    clear: () -> (),
    names: () -> { string },
    -- whether the key opens it: true while the game is made, false in a build until the game says otherwise
    enabled: boolean,
    open: boolean,
    key: Key,
    cheats: boolean,
}

declare storage: {
    read_text: (name: string) -> Loading,
    write_text: (name: string, text: string) -> Loading,
    list: () -> Loading,
    remove: (name: string) -> Loading,
}

export type ModInfo = {
    id: string,
    name: string,
    version: string,
    author: string,
    description: string,
    -- its files inside the game: "mods/<id>"
    folder: string,
    -- for require: its init.luau; nil when it has none or is not loaded
    main: string?,
    -- the player's choice, from the next start on
    enabled: boolean,
    -- part of this run
    loaded: boolean,
    -- why an enabled mod is not loaded
    problem: string?,
}

-- Mods the player added (mods = true in game.toml).
declare mods: {
    -- in the order they were loaded
    list: () -> { ModInfo },
    -- turns a mod on or off from the next start; false when there is no such mod
    enable: (id: string, on: boolean?) -> boolean,
    -- where the player puts mods on this computer
    folder: () -> string?,
}

export type AchievementOptions = {
    -- default: the id
    title: string?,
    description: string?,
    -- how much progress unlocks it (default 1)
    goal: number?,
    -- for your list: do not say what it is before it is unlocked
    hidden: boolean?,
    -- place in achievements.list(); without it after the others, by id
    order: number?,
    -- anything the game keeps with it: a picture, points
    data: any?,
}
export type Achievement = {
    id: string, title: string, description: string, goal: number, progress: number, hidden: boolean, unlocked: boolean,
    -- when it was unlocked, as os.time()
    time: number?,
    data: any?,
}

-- What the player reached. Kept in a file of its own: `save.clear` and other save slots do not touch it.
declare achievements: {
    -- adds achievements by id; again with the same id changes its texts and goal, not the progress
    define: (list: { [string]: AchievementOptions }) -> (),
    -- each of the three returns true when the achievement was unlocked by this very call; progress never goes back
    unlock: (id: string) -> boolean,
    add: (id: string, by: number?) -> boolean,
    set: (id: string, progress: number) -> boolean,
    get: (id: string) -> Achievement,
    list: () -> { Achievement },
    on_unlock: (f: (achievement: Achievement) -> ()) -> (),
    -- forgets the progress of one or of all
    reset: (id: string?) -> (),
}

export type Score = { place: number, player: string, score: number, time: number, data: any? }

declare leaderboard: {
    -- a table of results on this computer. order: "high" (default) or "low" puts the best first; size: lines kept (default 100);
    -- best = true keeps one line for a player
    open: (name: string, opts: { order: ("high" | "low")?, size: number?, best: boolean? }?) -> Leaderboard,
    -- a table on your server (`spark scores`), one line for a player. Its host must be in http_hosts of game.toml
    online: (url: string, name: string) -> OnlineLeaderboard,
}

-- A video (.avi) of what the game shows and plays, in the folder of its files on this computer. Not in the browser.
declare recording: {
    -- begins a video and gives its path; `name` without a folder (default clip-<time>), 60 pictures per second, quality 1 to 100
    -- (default 90), sound true. A recording that runs is finished first.
    start: (opts: { name: string?, fps: number?, quality: number?, sound: boolean? }?) -> string,
    stop: () -> (),
    active: boolean,
    -- the file being written
    path: string?,
    -- seconds in it
    time: number,
    -- why the last one ended early or could not begin
    error: string?,
}

-- Reports of crashes of the engine on this computer. Nothing is sent by itself: ask the player, then use http.post.
declare crashes: {
    -- the newest report (time = unix time, seconds), nil when there is none
    last: () -> { time: number, text: string }?,
    -- deletes the reports, after they were sent or refused
    clear: () -> (),
    -- a line for the next report: the level, the quest, the number of players; nil removes it
    note: (key: string, value: string?) -> (),
}

declare dialogs: {
    open_text: (title: string?) -> Loading,
    save_text: (text: string, title: string?) -> Loading,
}

-- The text copied by Ctrl+C / Ctrl+X in a text field (inside the engine: the operating system clipboard is not connected).
declare clipboard: {
    get: () -> string,
    set: (text: string) -> (),
}

export type WindowOptions = {
    title: string?,
    -- content size in logical pixels, default 640 x 480
    width: number?, height: number?,
    -- top left corner in pixels of the desktop; default: the system chooses, or the middle of `monitor`
    x: number?, y: number?,
    resizable: boolean?, borderless: boolean?,
    -- stays above other windows
    on_top: boolean?,
    -- covers `monitor`, a number in window:monitors(), or the one it is on
    fullscreen: boolean?, monitor: number?,
    -- the close button sets `close_asked` and the game decides; without it the window closes
    ask_close: boolean?,
}
export type MonitorInfo = { name: string, x: number, y: number, width: number, height: number, scale: number, primary: boolean }

-- One more window of the system. It shows its texture: give the window to a camera as `target` or to `ui.surface`.
-- Once it is closed, changes to it do nothing. Keys come through `input`, whichever window of the game has the focus.
declare extern type GameWindow with
    read open: boolean
    -- always as large as the content
    read texture: Texture?
    -- pixels; `scale` of them make a logical pixel
    read width: number
    read height: number
    read scale: number
    read focused: boolean
    -- true for one frame after a click on the close button
    read close_asked: boolean
    read wheel: number
    title: string
    ask_close: boolean
    borderless: boolean
    on_top: boolean
    fullscreen: boolean
    monitor: number?
    -- false when it was already closed
    function close(self): boolean
    -- content size in logical pixels
    function resize(self, width: number, height: number): ()
    -- pixels of the desktop
    function move(self, x: number, y: number): ()
    function focus(self): ()
    -- pixels of the content; nothing while the mouse is not over this window
    function mouse(self): (number?, number?)
    function mouse_down(self, button: MouseButton?): boolean
    function mouse_pressed(self, button: MouseButton?): boolean
    function mouse_released(self, button: MouseButton?): boolean
end

declare window: {
    -- one more window, at most 16; not in the browser. In headless runs nothing is shown, the rest works
    open: (self: any, options: WindowOptions?) -> GameWindow,
    -- empty in headless runs
    monitors: (self: any) -> { MonitorInfo },
    fullscreen: boolean,
    -- no title bar and frame of the system, for a program that draws its own
    borderless: boolean,
    -- call it while the left mouse button goes down: the window follows the mouse
    drag: (self: any) -> (),
    title: string?,
    width: number,
    height: number,
    -- request a content size in logical pixels (the window manager may adjust it)
    resize: (self: any, width: number, height: number) -> (),
    -- platform minimum in logical pixels; omit both dimensions to clear
    min_size: (self: any, width: number?, height: number?) -> (),
    -- wait for the monitor (the start value is `vsync` of game.toml); `--no-vsync` wins
    vsync: boolean,
    -- most frames per second, nil = no limit; `--max-fps` wins
    max_fps: number?,
    -- the mouse cursor: "default", "none" (hidden), "pointer", "text", "move", "grab", "grabbing", "crosshair", "wait", "progress",
    -- "help", "not-allowed", "all-scroll", "ew-resize", "ns-resize", "nwse-resize", "nesw-resize", "zoom-in", "zoom-out", "copy"
    cursor: string,
    -- a picture as the cursor, `size` logical pixels high (default 32, at most 128); x and y are the point that clicks, 0..1
    cursor_image: (self: any, image: Texture | string, size: number?, x: number?, y: number?) -> (),
}

export type SoundEventOptions = {
    -- An object it follows, or a point of the world. Without it the event is heard the same everywhere.
    at: (Object | vector)?,
    -- Values it starts with: numbers, or labels (Wwise: switches).
    parameters: { [string]: number | string | boolean }?,
    -- FMOD only. Default 1.
    volume: number?,
    -- FMOD only. Default 1.
    pitch: number?,
    paused: boolean?,
    -- Goes on while the game is paused. Default false.
    always: boolean?,
}

-- An event of FMOD or Wwise that was started. When it has ended, writing to it does nothing.
declare extern type SoundEvent with
    -- Its name; nil when it has ended.
    read event: string?
    read playing: boolean
    paused: boolean
    -- FMOD only.
    volume: number
    -- FMOD only.
    pitch: number
    -- Seconds from its start; writing jumps there.
    time: number
    -- A parameter of this event alone; a string is a label (Wwise: a switch of its object).
    function set(self, name: string, value: number | string | boolean): ()
    -- Ends it with the fade it was made with, or at once. False if it had ended already.
    function stop(self, now: boolean?): boolean
end

-- A bus ("bus:/Music") or a VCA ("vca:/Voices") of FMOD. In Wwise a bus follows a parameter: use `middleware.set`.
declare extern type SoundEventBus with
    function set_volume(self, volume: number): ()
    function pause(self, on: boolean?): ()
    function mute(self, on: boolean?): ()
    -- Ends every event in it.
    function stop(self, now: boolean?): ()
end

-- FMOD Studio or Wwise with your own libraries (see "FMOD and Wwise" in the guide). The first call starts the engine that
-- `[middleware]` of game.toml names, and is an error when it cannot. Events: `on("middleware_ended", fn(event))`,
-- `on("middleware_marker", fn(event, name, seconds))`, `on("middleware_beat", fn(event, bar, beat, tempo))`.
declare middleware: {
    -- Starts the engine. False and the reason when that fails, instead of an error.
    ready: () -> (boolean, string?),
    -- "fmod" or "wwise" and its version; nil before it was started.
    engine: () -> (string?, string?),
    -- Loads a bank of the folder of banks: "Master", "Init", "cars/Engines". False if it was loaded already.
    load: (bank: string) -> boolean,
    -- Ends the events that need it. False if it was not loaded.
    unload: (bank: string) -> boolean,
    -- Files of the loaded banks.
    banks: () -> { string },
    start: (event: string, options: SoundEventOptions?) -> SoundEvent,
    -- A parameter of the whole game (a string is a label; Wwise: a state), or of everything on an object, also of events that
    -- start there later (a string is a label; Wwise: a switch).
    set: (name: string, value: number | string | boolean, object: Object?) -> (),
    bus: (path: string) -> SoundEventBus,
    -- Who hears, at most 8: one for each player of a split screen. Without a list, the camera.
    listeners: (objects: { Object }?) -> (),
    -- Reads or sets the volume of all it plays.
    volume: (volume: number?) -> number,
    -- Lets the sound device go, and time stands still; `false` goes on.
    suspend: (on: boolean?) -> (),
}

-- Functions of the game written in C, C++ or Rust (see "Native code" in the guide).
declare native: {
    -- the functions of native/bin/<platform>/<name>.dll (.so, .dylib); an error when it is missing, was not built on this
    -- computer and not allowed with `spark native trust`, or in the browser
    load: (name: string) -> { [string]: (...any) -> ...any },
    -- "windows-x86_64", "linux-x86_64", "macos-aarch64", "web", ...
    platform: string,
}

-- Spark's debug overlay merged with the standard Luau debug library.
declare debug: {
    enabled: boolean,
    hotkey: boolean,
    show_fps: boolean,
    show_gpu: boolean,
    show_scene: boolean,
    show_physics: boolean,
    fps: number, -- read-only
    frame_time: number, -- read-only (ms)
    toggle: () -> boolean,
    avg_frame_ms: () -> number,
    add_line: (text: string, color: ColorLike?) -> (),
    clear_lines: () -> (),
    traceback: (message: string?, level: number?) -> string,
    info: (...any) -> ...any,
}

declare function quit(): ()
declare function restart(): ()

-- Callbacks the engine calls if the game defines them (globals in main.luau):
--   function start() end              once, after every (re)load; runs as a task (may wait)
--   function update(dt: number) end   every frame
--   function fixed_update(dt: number) end   constant 1/60 s steps (physics)
--   function late_update(dt: number) end    after animations
--   function render() end             2D drawing with draw.*
-- Built-in events (on(name, fn)): key_pressed(key), key_released(key), mouse_pressed(button, x, y),
--   mouse_released(button, x, y), wheel(amount), collision(a, b, info) / obj:on("collision", fn(other, info)),
--   cell_loaded(cell) and cell_unloaded(cell) for streamed worlds (see world.stream and WorldCell).
--   origin_shifted(by) when the origin of a huge world has moved (see world.auto_shift).
