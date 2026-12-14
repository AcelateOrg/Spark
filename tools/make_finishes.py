"""Rebuild the original pair of flacons in tests/fixtures/games/graphics/material-import. No external assets."""
import base64
import json
import math
from pathlib import Path
import struct
import zlib


def flacon():
    # A closed profile in metres, starting on the underside and turning in at the neck.
    rings = [(0, 0), (0.62, 0), (0.70, 0.02), (0.74, 0.08), (0.75, 0.18),
             (0.75, 1.53), (0.73, 1.63), (0.66, 1.75), (0.46, 1.89), (0.30, 1.94),
             (0.24, 1.99), (0.24, 2.15), (0, 2.15)]
    steps = 48
    positions, normals, triangles = [], [], []
    for row, (radius, y) in enumerate(rings):
        r0, y0 = rings[max(row - 1, 0)]
        r1, y1 = rings[min(row + 1, len(rings) - 1)]
        dr, dy = r1 - r0, y1 - y0
        length = math.hypot(dr, dy)
        for column in range(steps):
            angle = math.tau * column / steps
            x, z = math.cos(angle), math.sin(angle)
            positions.append((x * radius, y, z * radius))
            normals.append((dy * x / length, -dr / length, dy * z / length))
            if row:
                a = (row - 1) * steps + column
                b = (row - 1) * steps + (column + 1) % steps
                if r0:
                    triangles.append((a, a + steps, b))
                if radius:
                    triangles.append((b, a + steps, b + steps))
    return positions, normals, triangles


def swatch(rgba):
    """One exact RGBA texel, with unrelated color and roughness channels."""
    def chunk(tag, payload):
        return struct.pack(">I", len(payload)) + tag + payload + struct.pack(">I", zlib.crc32(tag + payload))
    header = struct.pack(">IIBBBBB", 1, 1, 8, 6, 0, 0, 0)
    png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
           + chunk(b"IDAT", zlib.compress(bytes([0, *rgba]))) + chunk(b"IEND", b""))
    return {"uri": "data:image/png;base64," + base64.b64encode(png).decode()}


def build(fabric=False):
    positions, normals, triangles = flacon()
    data = bytearray()
    views = []
    for items, fmt in ((positions, "<3f"), (normals, "<3f"), (triangles, "<3H")):
        offset = len(data)
        for item in items:
            data.extend(struct.pack(fmt, *item))
        views.append({"buffer": 0, "byteOffset": offset, "byteLength": len(data) - offset})

    def finish(name, rgb, roughness, extensions):
        return {"name": name, "pbrMetallicRoughness": {
            "baseColorFactor": [*rgb, 1], "metallicFactor": 0, "roughnessFactor": roughness,
        }, "extensions": extensions}

    finishes = [
        finish("Lacquer", [0.52, 0.024, 0.036], 0.56, {
            "KHR_materials_clearcoat": {"clearcoatFactor": 1, "clearcoatRoughnessFactor": 0.10},
        }),
        finish("Glass", [0.84, 0.96, 1], 0.60, {
            "KHR_materials_transmission": {"transmissionFactor": 0.92},
            "KHR_materials_ior": {"ior": 1.47},
            "KHR_materials_volume": {"thicknessFactor": 0.12},
        }),
    ]
    if fabric:
        # Same base color, separate RGB and alpha images on the left, packed on the right.
        def cloth(name, rgb, roughness, color_map):
            return finish(name, [0.020, 0.010, 0.030], 0.68, {"KHR_materials_sheen": {
                "sheenColorFactor": rgb, "sheenRoughnessFactor": roughness,
                "sheenColorTexture": {"index": color_map}, "sheenRoughnessTexture": {"index": 1},
            }})
        finishes = [cloth("Velvet", [0.85, 0.10, 0.28], 0.86, 0), cloth("Satin", [0.125, 0.60, 1], 0.42, 1)]

    doc = {
        "asset": {"version": "2.0", "generator": "Spark material-import"},
        "scene": 0, "scenes": [{"nodes": [0, 1]}],
        "nodes": [{"name": m["name"], "mesh": i, "translation": [2 * i - 1, 0, 0]}
                  for i, m in enumerate(finishes)],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1},
                                    "indices": 2, "material": i}]} for i in range(2)],
        "materials": finishes,
        "extensionsUsed": [ext for m in finishes for ext in m["extensions"]],
        "buffers": [{"byteLength": len(data)}], "bufferViews": views,
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "type": "VEC3", "count": len(positions),
             "min": [-0.75, 0, -0.75], "max": [0.75, 2.15, 0.75]},
            {"bufferView": 1, "componentType": 5126, "type": "VEC3", "count": len(normals)},
            {"bufferView": 2, "componentType": 5123, "type": "SCALAR", "count": 3 * len(triangles)},
        ],
    }
    if fabric:
        doc["extensionsUsed"] = doc["extensionsRequired"] = ["KHR_materials_sheen"]
        doc["images"] = [swatch((240, 169, 223, 108)), swatch((92, 203, 255, 225))]
        doc["textures"] = [{"source": 0}, {"source": 1}]
        views.append({"buffer": 0, "byteOffset": len(data), "byteLength": len(positions) * 8})
        doc["accessors"].append({"bufferView": 3, "componentType": 5126, "type": "VEC2", "count": len(positions)})
        for x, y, _ in positions:
            data.extend(struct.pack("<2f", 0.5 + x / 1.5, 1 - y / 2.15))
        doc["buffers"][0]["byteLength"] = len(data)
        for mesh in doc["meshes"]:
            mesh["primitives"][0]["attributes"]["TEXCOORD_0"] = 3

    meta = json.dumps(doc, separators=(",", ":")).encode()
    meta += b" " * (-len(meta) % 4)
    header = struct.pack("<4sII", b"glTF", 2, 28 + len(meta) + len(data))
    return header + struct.pack("<I4s", len(meta), b"JSON") + meta + struct.pack("<I4s", len(data), b"BIN\0") + data


if __name__ == "__main__":
    sample = Path(__file__).resolve().parents[1] / "tests/fixtures/games/graphics/material-import/assets"
    sample.mkdir(exist_ok=True, parents=True)
    (sample / "finishes.glb").write_bytes(build())
    (sample / "velvet.glb").write_bytes(build(fabric=True))
