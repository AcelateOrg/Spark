#!/usr/bin/env python3
"""Build a test-only articulated calibration GLB without input art or third-party assets.

The transform and clip contract is intentional: separate mesh/skeleton roots test node selection;
the opposite branches test planted-foot IK; three durations cover animation/layer/root motion.
The mesh is five joint markers, not character art. Do not copy the QA assets into the product.
Output is deterministic, uses only the standard library, and contains no file metadata.
"""
import json
from pathlib import Path
import struct
import sys


NODES = (
    ("root", None, (0.0, 0.0, 0.0)),
    ("foot.L", 0, (0.2, 0.0, 0.0)),
    ("spine", 0, (0.0, 1.0, 0.0)),
    ("head", 2, (0.0, 1.1, 0.0)),
    ("hand.R", 2, (-0.4, 0.8, 0.0)),
)
DIMS = (
    (0.13, 0.13, 0.13),
    (0.19, 0.16, 0.21),
    (0.32, 0.52, 0.24),
    (0.21, 0.23, 0.19),
    (0.23, 0.19, 0.18),
)


def generate():
    data = bytearray()
    accessors = []
    views = []

    def add(rows, pattern, code, kind, limits=False, target=None):
        data.extend(b"\0" * (-len(data) % 4))
        start = len(data)
        for row in rows:
            data.extend(struct.pack("<" + pattern, *row))
        view = {"buffer": 0, "byteOffset": start, "byteLength": len(data) - start}
        if target is not None:
            view["target"] = target
        item = {"bufferView": len(views), "componentType": code, "count": len(rows), "type": kind}
        if limits:
            item["min"] = list(map(min, zip(*rows)))
            item["max"] = list(map(max, zip(*rows)))
        views.append(view)
        accessors.append(item)
        return len(accessors) - 1

    def float_vectors(rows, kind, limits=False, target=None):
        return add(rows, "f" * len(rows[0]), 5126, kind, limits, target)

    world = []
    nodes = []
    for index, (name, parent, local) in enumerate(NODES):
        world.append(local if parent is None else tuple(a+b for a, b in zip(world[parent], local)))
        node = {"name": name, "translation": local}
        children = [i for i, (_, p, _) in enumerate(NODES) if p == index]
        if children:
            node["children"] = children
        nodes.append(node)
    nodes.append({"name": "body", "mesh": 0, "skin": 0})

    # Each joint gets a separate solid octahedral marker. Keep vertices on the joints
    # (mostly rigid weights, a deliberately blended ring around the spine), not in artist meshes.
    pos, normals, joints, weights, indices = [], [], [], [], []
    for joint, (center, sizes) in enumerate(zip(world, DIMS)):
        for sx in (-1, 1):
            for sy in (-1, 1):
                for sz in (-1, 1):
                    face = [(sx, 0, 0), (0, sy, 0), (0, 0, sz)]
                    if sx * sy * sz < 0:
                        face.reverse()
                    v = (sx / sizes[0], sy / sizes[1], sz / sizes[2])
                    magnitude = sum(x*x for x in v) ** 0.5
                    norm = tuple(x/magnitude for x in v)
                    for corner in face:
                        pos.append(tuple(c + s*z for c, s, z in zip(center, sizes, corner)))
                        normals.append(norm)
                        blended = joint == 2 and corner[0] != 0
                        joints.append((joint, 0, 0, 0))
                        weights.append((0.75, 0.25, 0, 0) if blended else (1, 0, 0, 0))
                        indices.append((len(indices),))
    attrs = {
        "POSITION": float_vectors(pos, "VEC3", True, 34962),
        "NORMAL": float_vectors(normals, "VEC3", False, 34962),
        "JOINTS_0": add(joints, "4H", 5123, "VEC4", False, 34962),
        "WEIGHTS_0": float_vectors(weights, "VEC4", False, 34962),
    }
    ind = add(indices, "H", 5123, "SCALAR", False, 34963)
    inverse = [(1,0,0,0, 0,1,0,0, 0,0,1,0, -x,-y,-z,1) for x,y,z in world]
    ibms = float_vectors(inverse, "MAT4")

    def clip(name, *tracks):
        channels, samplers = [], []
        for joint, kind, times, points in tracks:
            channels.append({"sampler": len(samplers), "target": {"node": joint, "path": kind}})
            samplers.append({
                "input": float_vectors([(x,) for x in times], "SCALAR", True),
                "output": float_vectors(points, "VEC4" if kind == "rotation" else "VEC3"),
                "interpolation": "LINEAR",
            })
        return {"name": name, "channels": channels, "samplers": samplers}

    # Exact constants (not libm trig) make rotations portable and reproducible.
    upright = (0,0,0,1)
    tilted = (0.25,0,0,0.9682458365518543)
    backwards = (-tilted[0], *tilted[1:])
    clips = [
        clip("idle", (2, "translation", (0, 1, 2), [(0, 1, 0), (0, 1.03, 0), (0, 1, 0)])),
        clip("walk",
             (1, "rotation", (0, 0.3, 0.6, 0.9, 1.2), [upright, tilted, upright, backwards, upright]),
             (2, "translation", (0, 0.6, 1.2), [(0,1,0), (0,1.08,0), (0,1,0)])),
        clip("reach", (4, "translation", (0, 1), [(-0.4, 0.8, 0), (-0.4, 0.8, -1)])),
    ]
    doc = {
        "asset": {"version": "2.0", "generator": "Spark QA: synthetic articulated calibration markers"},
        "scene": 0, "scenes": [{"nodes": [0,5]}],
        "nodes": nodes,
        "meshes": [{"name": "joint calibration", "primitives": [{"attributes": attrs, "indices": ind, "material": 0}]}],
        "materials": [{"pbrMetallicRoughness": {"baseColorFactor": [0.19, 0.63, 0.81, 1], "metallicFactor": 0, "roughnessFactor": 0.7}}],
        "skins": [{"joints": list(range(len(NODES))), "inverseBindMatrices": ibms, "skeleton": 0}],
        "animations": clips, "bufferViews": views, "accessors": accessors,
        "buffers": [{"byteLength": len(data)}],
    }
    raw = json.dumps(doc, separators=(",", ":"), sort_keys=True, ensure_ascii=True).encode("ascii")
    raw += b" " * (-len(raw) % 4)
    data.extend(b"\0" * (-len(data) % 4))
    return (struct.pack("<4sII", b"glTF", 2, 28 + len(raw) + len(data))
            + struct.pack("<I4s", len(raw), b"JSON") + raw
            + struct.pack("<I4s", len(data), b"BIN\0") + data)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: generate_probe_rig.py OUTPUT.glb")
    with Path(sys.argv[1]).open("xb") as target:
        target.write(generate())
