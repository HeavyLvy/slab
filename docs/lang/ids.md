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
* What is inside NBT and particle options.

The ids in [commands](commands.md) are checked as well.

`slab test` finds the rest, as long as a test runs the code.

## Mods and other data packs

slab can read the ids of your mods from their jars. Run this in the project, with the `mods` folder of your instance or with some jars:

```text
$ slab mods path/to/instance/mods --minecraft 1.21.1
wrote mods-1.21.1.txt: 210417 ids from 494 jars, for Minecraft 1.21.1
```

The ids go into a text file next to `Slab.toml`. Commit it: then the project can be checked anywhere, also without the mods. Each version of the project has its own file. Run it again when the mods change. The editor offers the ids as well.

```text
error: there is no item `create:cogwhel` in your mods
  = hint: did you mean `create:cogwheel`? If not, `uses = ["create"]` in Slab.toml allows it
```

A jar has no list of what its code adds, so slab looks at its files: block states, item models, names in the language file, sounds, particles and data files. On a server with 83 mods from a large modpack, slab knew 40,516 of the 40,522 blocks, 99.4% of the 50,584 items, and all effects, enchantments, damage types, biomes and structures. Entity types (91%), sounds (98%), particles (81%) and attributes (42%) leave fewer traces, so there **an unknown id is a warning, not an error**. Some ids in the file are not real: mods bring files for other mods that are not installed.

Block states and item components of mods are not checked, and neither are ids that a pack or script adds. Commands of mods have to be [named](../reference/slab-toml.md).

For mods and packs without jars at hand, name them in `Slab.toml`. Their ids are then allowed, but not checked:

```toml
[project]
name = "my_pack"
uses = ["create", "farmersdelight"]
```

The names are namespaces: the part of an id before the `:`.

## How it works

`src/gamedata/ids.txt` is part of the compiler. `tools/gamedata.py` writes it from the data generator and the data files of Mojang's servers. `src/ids.rs` is the check, with `src/flow.rs` to follow a value back; it runs on the typed program, once for each version, for `slab check`, `slab build` and the editor.

Every entity type, effect, particle, block, dimension and statistic in it was tried on a real server of each version (55,000 commands). The servers refused none except the particles without options, and those are in the data as well.
