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


def main():
    import addon_utils
    import bpy

    source, target = sys.argv[sys.argv.index("--") + 1:][:2]
    # Text blocks and drivers of the file never run.
    bpy.ops.wm.open_mainfile(filepath=source, load_ui=False, use_scripts=False)
    addon_utils.enable("io_scene_gltf2")
    morphs = any(o.type == "MESH" and o.data.shape_keys for o in bpy.context.scene.objects)
    if morphs:
        bake_modifiers(bpy)
    wanted = dict(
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
