# Ids are checked

An id is a name such as `minecraft:pig`. slab knows every id of every Minecraft version it builds for, so a misspelled one is an error where you wrote it, not a function the server refuses to load:

```text
error: there is no entity type `minecraft:cwo` in Minecraft
 --> src/main.slab:9:16
  |
9 |     spawn_ring("minecraft:cwo");
  |                ^^^^^^^^^^^^^^^
  = hint: did you mean `minecraft:cow`?
```

An id that only some versions have is an error in the others, unless it is in code for the [versions](versions.md) that have it:

```text
error: the effect `minecraft:freezing` is only there since Minecraft 26.4
  = hint: put the use in a block for the versions that have it: `#[minecraft(">=26.4")] { .. }`
```

## What is checked

| Where | What |
|---|---|
| `summon` | entity types, and that the game can summon them (not `player`) |
| `setblock` | blocks |
| `effect::give` | effects |
| `particle` | particles, and that the ones that need options have them (`dust`) |
| `@e[type=..]` | entity types and their tags (`#minecraft:undead`) |
| `in ".." { }` | dimensions |
| `objective o = "..";` | what it counts, with the block, item, entity or statistic in it |

The id does not have to be written right there. slab follows it back through constants, parameters, `let`s, lists, `match` and the results of functions, and reports the place where it was written.

## What is not checked

* Ids put together while the game runs: `f"minecraft:{color}_wool"`.
* A variable that is assigned again later, or that the code compares (`if kind == "" { return; }`), because it can hold something that is not an id.
* The text of `run_command` and what is inside NBT and particle options. Commands are the next part of the [plan](plan-versions.md).

`slab test` finds the rest, as long as a test runs the code.

## Mods and other data packs

slab only knows Minecraft's own ids. For others, name the mods and packs in `Slab.toml`. Their ids are then allowed, but not checked:

```toml
[project]
name = "my_pack"
uses = ["create", "farmersdelight"]
```

The names are namespaces: the part of an id before the `:`.

## How it works

`src/gamedata/ids.txt` is part of the compiler. `tools/gamedata.py` writes it from the data generator and the data files of Mojang's servers. `src/ids.rs` is the check, with `src/flow.rs` to follow a value back; it runs on the typed program, once for each version, for `slab check`, `slab build` and the editor.

Every entity type, effect, particle, block, dimension and statistic in it was tried on a real server of each version (55,000 commands). The servers refused none except the particles without options, and those are in the data as well.
