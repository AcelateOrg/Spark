# Debugging scripts

Spark can pause a game at any line of a script and show its call stack and values. Breakpoints work in `main.luau`, in
modules loaded with `require`, in object scripts and in tasks and coroutines, and they survive a hot reload.

There are two ways to use the debugger: inside Spark Editor, or from another code editor through `spark debug`.

## In Spark Editor

| Do | How |
|---|---|
| Set or remove a breakpoint | Click left of the line number, or `F9` for the line of the caret |
| Condition, hit count, log text | Right-click left of the line number |
| Continue | `F5` while paused (`F6` works too) |
| Step over, into, out | `F10`, `F11`, `Shift+F11` |
| Run to a line | `Ctrl+F10`, or right-click left of the line number |
| Pause now | The pause button of the **Debugger** panel |
| See a value | Point at a name in the code while the game is paused |
| Change a value | Double-click it in the panel |
| Open the panel | `Ctrl+Shift+D` |

The keys can be changed in the settings, like all others. The panel has the call stack, the waiting tasks, the variables of
the chosen call, watches, all breakpoints, and a line that evaluates an expression or runs a statement in the chosen call.
Breakpoints and watches are remembered for each project on this computer. They are not written into the game folder.

Both ways of playing can be debugged: the Game tab and the separate window.

## What a breakpoint can do

- **Condition**: an expression, for example `hp < 10`. The game stops only when it is true. A condition with a mistake in it
  stops the game and says so.
- **Hit count**: `5` stops at the fifth hit. `>= 5`, `> 5`, `< 5`, `<= 5` and `% 5` (every fifth) work too. Only hits whose
  condition is true are counted.
- **Log text**: writes a line to the log and does not stop. Values go in braces: `hp is {self.hp}`.

A breakpoint on a line without code moves to the next line that has some.

## Errors

The debugger can stop where a script error happens, before the call stack is gone:

- **Uncaught errors**: those that no `pcall` or `xpcall` of the game catches.
- **All errors**: also the caught ones. For `pcall` in the main code (not in a task) this has to be chosen before the game
  starts.

## While the game is paused

The whole game stands still in the middle of its frame: physics, tasks, timers and sound wait. The mouse is released, held
keys are let go, and script time limits do not run. After the pause the game goes on from the same moment, without a jump in
time.

An expression can use the whole API and can change the game: `player.position = vec3(0, 5, 0)` is a valid entry. It has two
seconds to finish and cannot wait (`wait`, `coroutine.yield`).

Limits:

- A multiplayer peer that waits for a paused game may time out.
- On Linux and macOS the window of a paused game does not redraw or react until the game goes on.
- While a debugger is attached, scripts run in the interpreter and slower than usual. Do not measure speed then. Without a
  debugger nothing changes.

## `spark debug`: other code editors

```
spark debug [path/to/game] [--port N] [game flags]
```

This is a server for the [Debug Adapter Protocol](https://microsoft.github.io/debug-adapter-protocol/). It talks over standard
input and output, or with `--port N` over TCP on `127.0.0.1` only. It starts the game itself, once the editor has sent its
breakpoints. Game flags such as `--headless --frames 600` are passed on.

`launch` takes these arguments:

| Argument | Meaning |
|---|---|
| `program` | Folder of the game, or its `main.luau`. Default: the path of the command line, else the current folder |
| `args` | List of game flags. Replaces those of the command line |
| `stopOnEntry` | `true` pauses at the first line |
| `noDebug` | `true` only runs the game |

`attach` connects to a game that an earlier client left running (with `--port`), and starts one when there is none.
`disconnect` ends a launched game unless the client sends `terminateDebuggee: false`.

### VS Code

VS Code only starts debuggers that an extension announces. A folder with this `package.json` is enough. Put it into
`~/.vscode/extensions/spark-debug/` and restart VS Code. `spark` has to be in `PATH`; else write its full path as `program`.

```json
{
  "name": "spark-debug",
  "publisher": "local",
  "version": "1.0.0",
  "engines": { "vscode": "^1.80.0" },
  "contributes": {
    "breakpoints": [{ "language": "luau" }, { "language": "lua" }],
    "debuggers": [
      {
        "type": "spark",
        "label": "Spark",
        "languages": ["luau", "lua"],
        "program": "spark",
        "args": ["debug"],
        "configurationAttributes": {
          "launch": {
            "properties": {
              "program": { "type": "string", "default": "${workspaceFolder}" },
              "args": { "type": "array", "items": { "type": "string" } },
              "stopOnEntry": { "type": "boolean", "default": false }
            }
          },
          "attach": { "properties": {} }
        }
      }
    ]
  }
}
```

Then `.vscode/launch.json` in the game:

```json
{
  "version": "0.2.0",
  "configurations": [
    {
      "type": "spark",
      "request": "launch",
      "name": "Play",
      "program": "${workspaceFolder}",
      "args": []
    }
  ]
}
```

To use a server that already runs (`spark debug . --port 4711`), add `"debugServer": 4711` to the configuration.

The colors and the `luau` language come from a Luau extension. Without one VS Code does not know the file type and refuses
breakpoints; `"debug.allowBreakpointsEverywhere": true` in its settings helps then.

### Neovim (nvim-dap)

```lua
local dap = require("dap")
dap.adapters.spark = { type = "executable", command = "spark", args = { "debug" } }
dap.configurations.luau = {
  { type = "spark", request = "launch", name = "Play", program = "${workspaceFolder}" },
}
```

### Any other client

Start `spark debug` as a stdio adapter with the `launch` arguments above, or let the client connect to `spark debug --port N`.
Supported requests: `initialize`, `launch`, `attach`, `setBreakpoints`, `setExceptionBreakpoints` (filters `uncaught` and
`all`), `configurationDone`, `threads`, `stackTrace`, `scopes`, `variables`, `setVariable`, `evaluate`, `exceptionInfo`,
`continue`, `next`, `stepIn`, `stepOut`, `pause`, `terminate`, `disconnect`.
