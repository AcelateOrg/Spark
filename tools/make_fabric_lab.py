"""Rebuild Fabric Lab's three woven samples. No input files or dependencies."""

import argparse
import json
from math import atan2, cos, hypot, pi, sin, sqrt
from pathlib import Path
import struct
import zlib

DEFAULT = Path(__file__).resolve().parents[1] / "tests/fixtures/games/graphics/fabric-lab/assets/collection.glb"


def pattern(style, x, y):
    """Three textile designs, with a woven selvedge on all four sides."""
    ground, mid, light = [
        ((155, 44, 31), (224, 90, 43), (255, 196, 99)),
        ((8, 63, 76), (14, 133, 146), (159, 228, 204)),
        ((54, 33, 89), (126, 67, 144), (241, 175, 192)),
    ][style]
    edge = min(x, 127 - x, y, 191 - y)
    if edge < 11:
        ink = light if edge in (2, 9) or (edge == 5 and (x + y) % 4 < 2) else ground
    elif style == 0:
        u, v = x - 64, y - 90
        r = hypot(u, v)
        ray = cos(16 * atan2(v, u))
        ink = light if r < 23 or 27 <= r < 29 else mid if r > 32 and ray > 0 else ground
    elif style == 1:
        # Successive rows of broken scallops woven into the warp.
        row = y // 18
        u = (x + row * 16) % 32 - 16
        wave = y % 18 - 12 + sqrt(256 - u * u) * 0.6
        ink = light if 0 < wave < 2 else mid if 4 < wave < 11 else ground
    else:
        u = abs(x - 64)
        v = (y + 0.48 * u + (9 if x < 64 else 0)) % 28 - 14
        leaf = abs(v) / 9 + ((u - 22) / 21) ** 2
        ink = light if u < 2 or (leaf < 1 and v < 0) else mid if leaf < 1 else ground
    thread = 5 if (x + 2 * y) % 4 < 2 else -5
    return tuple(min(255, c + thread) for c in ink) + (255,)


def png(w, h, pixel):
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

    raster = b"".join(b"\0" + bytes(c for x in range(w) for c in pixel(x, y)) for y in range(h))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">2I5B", w, h, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raster, 9)) + chunk(b"IEND", b""))


def drape():
    # A scalloped lower hem and shallow pleats. glTF faces the viewer along +Z.
    cols, rows = 48, 16
    data = {key: [] for key in ("POSITION", "NORMAL", "TEXCOORD_0", "TEXCOORD_1", "TEXCOORD_2")}
    indices = []
    for j in range(rows + 1):
        for i in range(cols + 1):
            u, v = i / cols, j / rows
            phase = 7 * pi * u + 0.7 * v
            depth = 0.084 * sin(phase)
            slope = -0.084 * 7 * pi * cos(phase) / 1.66
            height = 3.56 - 2.58 * v + 0.045 * v**3 * cos(phase)
            data["POSITION"].append(((u - 0.5) * 1.66, height, depth))
            data["NORMAL"].append((slope / hypot(1, slope), 0, 1 / hypot(1, slope)))
            data["TEXCOORD_0"].append((u, v))
            data["TEXCOORD_1"].append((u + 0.04 * sin(phase), 2 * v))
            data["TEXCOORD_2"].append((v, 3 * u))
            if i < cols and j < rows:
                a = j * (cols + 1) + i
                c = a + cols + 1
                indices.extend([(a,), (c,), (a + 1,), (a + 1,), (c,), (c + 1,)])
    return data, indices


def build():
    binary = bytearray()
    doc = {
        "asset": {"version": "2.0", "generator": "Spark Fabric Lab"},
        "scene": 0, "scenes": [{"nodes": [0, 1, 2]}],
        "extensionsUsed": ["KHR_materials_sheen", "KHR_texture_transform"],
        "buffers": [], "bufferViews": [], "accessors": [], "images": [],
        "textures": [], "materials": [], "meshes": [], "nodes": [],
    }

    def add(key, entry):
        doc[key].append(entry)
        return len(doc[key]) - 1

    def view(raw):
        offset = len(binary)
        binary.extend(raw)
        binary.extend(b"\0" * (-len(raw) % 4))
        return add("bufferViews", {"buffer": 0, "byteOffset": offset, "byteLength": len(raw)})

    def accessor(values, indices=False):
        width = len(values[0])
        packer = struct.Struct("<" + ("H" if indices else "f") * width)
        raw = b"".join(packer.pack(*v) for v in values)
        # Bounds describe the actual float32 data, not unrounded Python floats.
        axes = list(zip(*packer.iter_unpack(raw)))
        return add("accessors", {
            "bufferView": view(raw), "componentType": 5123 if indices else 5126,
            "count": len(values), "type": {1: "SCALAR", 2: "VEC2", 3: "VEC3"}[width],
            "min": list(map(min, axes)), "max": list(map(max, axes)),
        })

    def texture(raw):
        image = add("images", {"bufferView": view(raw), "mimeType": "image/png"})
        return add("textures", {"source": image})

    data, indices = drape()
    attrs = {key: accessor(values) for key, values in data.items()}
    tris = accessor(indices, indices=True)
    # Sheen tint is RGB; roughness is the *alpha* of the second, independent map.
    tint = texture(png(32, 32, lambda x, y: (255, 224, 183, 255) if (x + y) % 8 < 6
                       else (151, 196, 255, 255)))
    gloss = texture(png(32, 32, lambda x, y: (255, 255, 255, 210 if (x - y) % 8 < 5 else 115)))
    for i, name in enumerate(("Sunburst", "Tide", "Fern")):
        base = texture(png(128, 192, lambda x, y: pattern(i, x, y)))
        sheen = {
            "sheenColorFactor": [0.95, 0.84, 0.77],
            "sheenRoughnessFactor": 0.94,
            "sheenColorTexture": {"index": tint, "texCoord": 1, "extensions": {
                "KHR_texture_transform": {"offset": [0.1, 0], "scale": [0.8, 1]},
            }},
            "sheenRoughnessTexture": {"index": gloss, "texCoord": 2},
        }
        mat = add("materials", {
            "name": name,
            "pbrMetallicRoughness": {"baseColorTexture": {"index": base},
                                    "roughnessFactor": 0.81, "metallicFactor": 0},
            "extensions": {"KHR_materials_sheen": sheen},
        })
        mesh = add("meshes", {"primitives": [{"attributes": attrs, "indices": tris, "material": mat}]})
        add("nodes", {"name": name, "mesh": mesh, "translation": [(i - 1) * 2, 0, 0]})

    doc["buffers"].append({"byteLength": len(binary)})
    header = json.dumps(doc, separators=(",", ":")).encode()
    header += b" " * (-len(header) % 4)
    return (struct.pack("<4sII", b"glTF", 2, 28 + len(header) + len(binary))
            + struct.pack("<I4s", len(header), b"JSON") + header
            + struct.pack("<I4s", len(binary), b"BIN\0") + binary)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=DEFAULT)
    output = parser.parse_args().out
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(build())
