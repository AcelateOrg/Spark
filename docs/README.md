# Spark documentation

## Make a game

Start with the [short game guide](AI_GUIDE.md). Keep it open for the edit, run and test loop.
Use the [game API guide](SPARK_API.md) by topic, the [signature reference](API_REFERENCE.md) for names
and types, and the [recipes](GAME_RECIPES.md) for complete examples.

- [Contracts](CONTRACTS.md) for the units, axes, field names and error rules every system obeys.
- [Pitfalls](PITFALLS.md) for the mistakes that compile, look right and fail later, with the fix for each.
- [Debugging](DEBUGGING.md) for breakpoints, stepping and values, in Spark Editor and through `spark debug` in other editors.
- [MCP server](MCP.md) for driving the edit, check and diagnose loop from an AI client.
- [Scene and prefab format](SCENE_FORMAT.md) for authoring or migrating scene files.
- [Shaders](SPARK_SHADERS.md) for custom WGSL surface and post shaders.
- [Luau definitions](spark.d.luau) for editor and static analysis tooling.
- [Definitions for editor extensions](editor.d.luau) and [how to write one](api/editor-extensions.md).
- [JSON API registry](api.json) for programs that consume the API.

[llms.txt](../llms.txt) is the complete index: one line per shipped file, including the 38 topic pages under `api/`.

`spark new` and `spark docs` install version-matched documentation inside a game. The generated index,
reference and registry come from the API sources. Follow the [reference regeneration steps](dev/RELEASING.md#regenerate-luau-reference) in the external QA workspace.

## Work on the engine

Read the [engine instructions](../AGENTS.md). Use the [architecture](dev/ARCHITECTURE.md)
for runtime contracts and limits, the [roadmap](dev/ROADMAP.md) for priorities and risks, and the
[release checklist](dev/RELEASING.md) for the release process.
