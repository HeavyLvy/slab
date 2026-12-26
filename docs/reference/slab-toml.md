# Slab.toml

`Slab.toml` describes a project: its name, the Minecraft version it is for and the build options. It sits at the top of the project, next to the `src/` folder.

```toml
[project]
name = "my_game"                 # required
version = "0.1.0"
description = "Shown by /datapack list"
namespace = "my_game"            # optional
minecraft = "26.4"               # optional; or a list: ["26.3", "26.4"]

[build]
abort-on-unwrap = false
pack-id = "file/my_game"
command = ["tools/make.sh", "build/extra.zip"]
inputs = ["images", "tools"]
include-pack = ["build/extra.zip"]
task-budget = 30000
command-limit = 1000000
optimize = "normal"

[lint]
naming = "warn"                  # or "off"
own-storage = "warn"             # or "off"

[test]
accept-eula = false
timeout = 60
seed = 0
strict-commands = false
memory = 1
```

## `[project]`

| Key | Meaning |
|---|---|
| `name` | **Required.** The project's name. It is also the pack's namespace unless `namespace` says otherwise (lowercased, with every character that is not a letter or digit turned into `_`: `My-Game` becomes `my_game`). |
| `version` | Free text, for you. |
| `description` | Shown by `/datapack list`. |
| `namespace` | The pack's namespace, when it should differ from the name. Lowercase letters, digits and `_ - . +`. It is the prefix of everything the pack creates (`<namespace>:boot`, the scoreboard objective `<namespace>`, the storage `<namespace>:vars`). |
| `minecraft` | The game version the pack is for, or a list of them on one line: `1.21.1`, `26.1`, `26.2`, `26.3` and `26.4` (a patch release such as `26.4.1` counts as its family). `slab build` and `slab test` use the newest one unless told otherwise, and `slab check` covers all of them: see [Several Minecraft versions](../lang/versions.md). The version sets the data pack format in `pack.mcmeta` (101.1, 107.1, 121.0 and 129.0). Default: the newest, `26.4`. |
| `uses` | Mods and other data packs whose ids the code names, as a list of namespaces: `["create"]`. slab [checks ids](../lang/ids.md); the ids of these are allowed without a check. Ids of mods can be checked too: `slab mods` reads them from the jars. |
| `commands` | Commands of mods the code uses, by their first word: `["somemod"]`. What follows it is not checked. |

## `[build]`

| Key | Meaning |
|---|---|
| `abort-on-unwrap` | When `unwrap()`/`expect()` fails, besides telling the players, run `datapack disable` for the pack. Default `false`. |
| `pack-id` | The pack that command disables. Default `file/<namespace>`. |
| `command` | A program and its arguments, run in the project folder before each build, without a shell: `["tools/make.sh", "build/extra.zip"]`. `slab build` and `slab test` run it, `slab check` and the editor never do. See [Packs made by other programs](../guide/build-commands.md). |
| `inputs` | Paths in the project. With them, `command` runs again only when a file under them changed, or a pack of `include-pack` is missing. Without them it runs on every build. |
| `include-pack` | Data packs in the project, folders or zip files, whose files go into the pack. Function tags such as `load.json` are joined; any other file that is in two of them is an error. |
| `task-budget` | Commands a [`task fn`](../lang/tasks.md) may use per tick before it waits for the next. 100 or more; default 30000. |
| `command-limit` | Raise the game's `max_command_sequence_length` (65,536 by default) to this when the pack loads; `_uninstall` puts the old value back. See [Tasks](../lang/tasks.md) and [Projects and modules](../lang/modules.md). It is a rule of the whole world. |
| `optimize` | `"normal"` (the default) copies small functions and functions called from one place into their callers ([inlining](../lang/codegen.md#inlining)). `"none"` leaves every call a call, which is easier to read in the generated pack. `--optimize` wins over it. |

## `[test]`

| Key | Meaning |
|---|---|
| `accept-eula` | `true`: you accept the [Minecraft EULA](https://aka.ms/MinecraftEULA), so `slab test` may download the server. Default `false`. |
| `timeout` | Seconds one test may take, 1 to 3600. Default 60. |
| `seed` | The world seed of the test server (a whole number). Default 0. |
| `strict-commands` | `true`: every test fails when a command whose result it ignores fails (a test says `#[test(lenient)]` to opt out). Default `false`. See [Testing](../guide/testing.md#catching-failed-commands-and-heavy-ticks). |
| `memory` | Gigabytes of memory for the test server, from 1 to 64 (`--memory`). Default `1`. |

## `[dependencies]`

```toml
[dependencies]
lib = { path = "../deps-lib" }
```

| Key | Meaning |
|---|---|
| `path` | the dependency's project folder, from the folder of this `Slab.toml`. Its code is compiled into this pack ([guide](../guide/dependencies.md)). |
| `link` | `"static"`, the default: compiled into this pack. `"dynamic"` comes later. |

The name before `=` is the one the code imports (`import lib::counter;`): lowercase letters, digits and `_`, and not `main` or a module of the standard library. `git` sources come later; one is an error that says so.

## `[lint]`

| Key | Meaning |
|---|---|
| `naming` | `"warn"` (default) reports names that break the [naming conventions](style.md) as warnings; `"off"` turns that off. The warnings never stop a build. |
| `own-storage` | `"warn"` (default) warns about a `run_command` that names the storage where slab keeps the pack's variables (`<namespace>:globals`, `<namespace>:vars`): slab cannot check such a command, and it breaks when the variable is renamed. `"off"` turns it off. |

Only this part of TOML is read: tables, and `key = "text"`, `true`/`false`, a number, a list of texts or a table such as `{ path = ".." }` on one line, with `#` comments. A key slab does not know is an error that names the line, so a typo cannot be ignored silently.

The same settings exist as [command line options](cli.md), and those win.
