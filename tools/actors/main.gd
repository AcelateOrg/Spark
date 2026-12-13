extends SceneTree

const WARM := 30
const SAMPLES := 180
var actors: Array[MeshInstance3D] = []
var edits := PackedInt64Array()
var intervals := PackedInt64Array()
var tick := 0
var previous := 0
var windowed := false
var valid := true
var warm_drawn := 0

func _initialize() -> void:
    windowed = DisplayServer.get_name() != "headless"
    print("GODOT_BUILD ", "editor" if OS.has_feature("editor") else "export", " ",
        "debug" if OS.is_debug_build() else "release")
    var camera := Camera3D.new()
    camera.position = Vector3(0, 0, 18)
    camera.fov = 60
    camera.near = 0.1
    camera.far = 500
    camera.environment = Environment.new()
    camera.environment.background_mode = Environment.BG_COLOR
    camera.environment.background_color = Color.BLACK
    root.add_child(camera)
    var cube := BoxMesh.new()
    cube.size = Vector3.ONE * 0.625
    var material := StandardMaterial3D.new()
    material.shading_mode = BaseMaterial3D.SHADING_MODE_UNSHADED
    cube.material = material
    for i in range(576):
        var actor := MeshInstance3D.new()
        actor.mesh = cube
        actor.cast_shadow = GeometryInstance3D.SHADOW_CASTING_SETTING_OFF
        root.add_child(actor)
        actors.append(actor)
    if windowed:
        print("RENDERER ", RenderingServer.get_current_rendering_driver_name(), " ",
            RenderingServer.get_current_rendering_method(), " ", RenderingServer.get_video_adapter_name())

func _process(_delta: float) -> bool:
    var now := Time.get_ticks_usec()
    tick += 1
    if tick == WARM + 1:
        warm_drawn = Engine.get_frames_drawn()
    if tick > WARM + 1:
        intervals.append(now - previous)
        if windowed:
            valid = valid and root.mode != Window.MODE_MINIMIZED and root.size == Vector2i(960, 540)
    previous = now
    if tick == WARM + SAMPLES + 1:
        var state := 0
        for actor in actors:
            var p := actor.position
            state = posmod(state * 31 + roundi(2 * p.x) + 32 * roundi(2 * p.y) + 1024 * roundi(128 * p.z), 1000003)
        if windowed:
            valid = valid and Engine.get_frames_drawn() - warm_drawn == SAMPLES
            valid = valid and RenderingServer.get_rendering_info(RenderingServer.RENDERING_INFO_TOTAL_PRIMITIVES_IN_FRAME) >= 576 * 12
        if valid:
            print("ACTORS ", state, " ", root.size.x, "x", root.size.y, " ",
                ",".join(Array(edits).map(str)), " ", ",".join(Array(intervals).map(str)))
        return true
    var begin := Time.get_ticks_usec()
    for i in range(576):
        actors[i].position = Vector3(i % 32 - 15.5, floori(i / 32.0) - 8.5, ((17 * i + tick) % 64) / 128.0)
    var elapsed := Time.get_ticks_usec() - begin
    if tick > WARM:
        edits.append(elapsed)
    return false
