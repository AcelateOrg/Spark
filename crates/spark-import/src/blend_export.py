# Run by Spark in a background Blender: blender ... --python export.py -- <file.blend> <out.glb>
import sys
import traceback


def bake_modifiers(bpy):
    """Applies modifiers to the meshes without shape keys. The exporter's own option drops all shape keys of a file."""
    for obj in list(bpy.context.scene.objects):
        if obj.type != "MESH" or obj.data.shape_keys:
            continue
        rig = [(m, m.show_viewport) for m in obj.modifiers if m.type == "ARMATURE"]
        if len(rig) == len(obj.modifiers):
            continue
        # The skeleton stays a skeleton: only the rest is baked.
        for modifier, _ in rig:
            modifier.show_viewport = False
        graph = bpy.context.evaluated_depsgraph_get()
        baked = bpy.data.meshes.new_from_object(obj.evaluated_get(graph), preserve_all_data_layers=True, depsgraph=graph)
        for modifier in [m for m in obj.modifiers if m.type != "ARMATURE"]:
            obj.modifiers.remove(modifier)
        obj.data = baked
        for modifier, shown in rig:
            modifier.show_viewport = shown


def hair_to_lines(bpy):
    """The exporter knows no hair. Curves of hair and strands of particles become meshes of edges, which it writes as lines."""
    scene = bpy.context.scene
    graph = bpy.context.evaluated_depsgraph_get()
    made = []

    def add(name, strands, place):
        points = [p for s in strands for p in s]
        edges = []
        at = 0
        for s in strands:
            edges.extend((i, i + 1) for i in range(at, at + len(s) - 1))
            at += len(s)
        if edges:
            made.append((name, points, edges, place))

    for obj in list(scene.objects):
        if obj.type == "CURVES":
            data = obj.evaluated_get(graph).data
            where = data.attributes["position"].data
            strands = [
                [tuple(where[i].vector) for i in range(c.first_point_index, c.first_point_index + c.points_length)]
                for c in data.curves
            ]
            add(obj.name, strands, obj.matrix_world.copy())
        elif obj.type == "MESH":
            evaluated = obj.evaluated_get(graph)
            for system in evaluated.particle_systems:
                if system.settings.type != "HAIR":
                    continue
                strands = [[tuple(k.co) for k in p.hair_keys] for p in system.particles if len(p.hair_keys) > 1]
                add(obj.name + "." + system.name, strands, obj.matrix_world.copy())
    for name, points, edges, place in made:
        mesh = bpy.data.meshes.new(name)
        mesh.from_pydata(points, edges, [])
        lines = bpy.data.objects.new(name + ".lines", mesh)
        lines.matrix_world = place
        scene.collection.objects.link(lines)
    return bool(made)


def main():
    import addon_utils
    import bpy

    source, target = sys.argv[sys.argv.index("--") + 1:][:2]
    # Text blocks and drivers of the file never run.
    bpy.ops.wm.open_mainfile(filepath=source, load_ui=False, use_scripts=False)
    addon_utils.enable("io_scene_gltf2")
    morphs = any(o.type == "MESH" and o.data.shape_keys for o in bpy.context.scene.objects)
    # Before the modifiers are baked: particle hair is one of them.
    try:
        lines = hair_to_lines(bpy)
    except Exception as error:
        # Hair is extra: a version of Blender that keeps it another way still exports the model.
        print("SPARK: hair left out:", error, flush=True)
        lines = False
    if morphs:
        bake_modifiers(bpy)
    wanted = dict(
        use_mesh_edges=lines,
        export_format="GLB",
        export_apply=not morphs,
        export_animations=True,
        export_morph=True,
        export_skins=True,
        export_extras=True,
        export_cameras=True,
        export_lights=True,
        export_tangents=False,
        export_yup=True,
        use_active_scene=True,
    )
    # Options come and go between versions of Blender.
    known = set(bpy.ops.export_scene.gltf.get_rna_type().properties.keys())
    bpy.ops.export_scene.gltf(filepath=target, **{k: v for k, v in wanted.items() if k in known})


try:
    main()
except BaseException as error:
    traceback.print_exc()
    print("SPARK:", error, flush=True)
    sys.stdout.flush()
    # Not every version turns an exception into the exit code by itself.
    import os

    os._exit(3)
