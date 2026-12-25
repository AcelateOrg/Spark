# FBX models

> Loading Autodesk FBX 7.x: nodes, meshes, skins, animation stacks and PBR sets found by name.

Spark 1.0.2. Generated from `docs/api/_guide.md` and `docs/spark.d.luau`; do not edit this page. Change the
source and run `SPARK_BLESS=1 cargo test -p spark-api`. Router: [SPARK_API.md](../SPARK_API.md); all names:
[API_REFERENCE.md](../API_REFERENCE.md).

## FBX models

`Model.load("x.fbx")` / `spawn("x.fbx")` read Autodesk FBX 7.x (binary and ASCII; FBX 6.x ASCII is not supported): node
hierarchy, polygon meshes (split per material), normals, UV sets (the color and the normal texture may name different ones), unit scale and up axis (converted to meters, Y up), skins
(4 influences per vertex) and animation stacks (translation / rotation / scale curves, one clip per stack, named like the stack).
Pivots, blend shapes, cameras and lights are ignored. Textures are found next to the file (any folder written in the FBX is
ignored; case, spaces vs underscores and the image extension do not matter) and PBR sets are discovered by name:
next to `Oak_bark_Basecolor.png` the loader uses `_Normal`, `_AO`, `_Roughness`, `_Metallic`, `_Opacity` / `_alfa` when they exist
(opacity is merged into the color alpha, AO / roughness / metallic into one ORM map). FBX materials are PBR (`mat.pbr`) by default.
`SPARK_FBX_DEBUG=1` logs axes, skin bind-pose deviation and every mesh / material found.

## API reference

Signatures, field names, defaults and units for the items on this page. The full declarations are in
[`spark.d.luau`](../spark.d.luau); `spark api show <name>` prints one item.

