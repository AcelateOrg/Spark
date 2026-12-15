# Fabric Lab

Three customers need a pattern and a finish. Read the brief, slide along the rack with
**A / D** or **Left / Right**, and press **Space** to change the selected swatch
between silk and matte. **Enter** delivers the order; **R** resets the collection.
A wrong guess costs a revision, not a restart.

```sh
spark tests/fixtures/games/graphics/fabric-lab
spark build tests/fixtures/games/graphics/fabric-lab --out dist/fabric-lab
```

## Read the material

In [main.luau](main.luau), `start` loads a single glTF model and saves each panel's
imported material. `with_sheen(0, ...)` makes a matte copy. Switching back restores
the original, complete with both maps. Watch the highlights on the folds, not just
the name below the sample.

The three static panels share geometry but use independent materials. Each has
a base print on `TEXCOORD_0`, a woven RGB sheen tint on `TEXCOORD_1` with
`KHR_texture_transform`, and sheen roughness in the **alpha** channel of a
second texture on `TEXCOORD_2`. These glTF indices start at zero.

## Make your own print

The binary asset is ready to play. To change it, edit the three palettes or
the pattern function in [the generator](../../../../../tools/make_fabric_lab.py).
For example, set the Sunburst ray count from 16 to 8. From the repository root:

```sh
python tools/make_fabric_lab.py
spark tests/fixtures/games/graphics/fabric-lab
```

Only `assets/collection.glb` is replaced. To try the generator without changing
the example, pass `--out another.glb`. The cloth, patterns and maps are original
procedural assets under MPL-2.0; Python uses only its standard library.
