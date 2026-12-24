# Plan: Minecraft versions, checked commands, faster branches

Status: **steps 1 and 2 are done, and the first three parts of step 3.** The others are not started.

Each step is its own pull request, tested on a real server of every version.

## Step 1: 26.4 and several versions from one project (done)

[Several Minecraft versions from one project](versions.md). Measured first: slab's packs run unchanged on 26.1, 26.2, 26.3 and 26.4.

## Step 2: Minecraft 1.21.1 (done)

The oldest version slab will support, because many modpacks use it. **Older ones are not planned**: 1.20.1 has no macros (they came in 1.20.2), and slab needs them for `list[i]` and f-strings.

All of slab's packs now pass on a 1.21.1 server. [What is different there](versions.md#minecraft-1211). What had to change:

* Text for `tellraw` is JSON instead of SNBT, and SNBT strings have no escapes such as `\n` and `\u0024`.
* Lists with mixed types do not exist. The call stack for recursion mixed them (a string set over a number is lost without an error), so each entry is now a compound.
* `/rotate` does not exist (`Entity::face` and `set_rotation` use it): they use `tp` there.
* Game rules have their old names, and `pack.mcmeta` has `pack_format`.
* `slab test` works there too, with Java 21 or newer (tested with 27).

Possible later: text with line breaks. The game can read it from a loot table, which is a JSON file (tried on a server), so slab could put such text there and copy it to storage when the pack loads.

## Step 3: commands that are checked

In parts, each its own pull request:

1. **Ids in slab's own functions** (done): [Ids are checked](ids.md). The data is built into the compiler: 450 KB for all versions.
2. **`/commands`** (done): [Commands in slab](commands.md). The same check reads the text of `run_command`, and `command::parse` asks the game about text that is only known there.
3. **The editor** (done): completion for commands and ids, also in `run_command` and in slab's own functions.
4. **Ids of mods**, read from the mods themselves. Until then `uses` in `Slab.toml` allows them unchecked.

Minecraft's own syntax, written directly in slab, with `$(..)` for values:

```text
/effect give @a minecraft:freezing $(seconds);
let hit = /damage @s 4 minecraft:freeze;
```

**Everything is checked against the version being built:** the command, its arguments, and every id in it. In a `#[minecraft(..)]` block the versions of that block count. Nothing about it depends on a dialect for each version: the syntax is the same, and the data decides what is allowed.

| What | Where the data comes from |
|---|---|
| Commands and their arguments | `reports/commands.json` of the server's data generator (26.4 changed its format) |
| Blocks, with their states and the values of each | `reports/blocks.json` |
| Items, entities, attributes, effects, sounds, particles, item components, statistics, game rules | `reports/registries.json` |
| Enchantments, damage types, biomes, structures, loot tables, advancements, and all tags | the files in the server jar's `data/minecraft` |

Limits: the contents of NBT and of item components are not in Mojang's data beyond their names. An id put together while the game runs cannot be known. Both stay for `slab test`. Commands of mods stay with `run_command`.

## Step 4: faster `if` and `match`

Picking one of N cases, in microseconds on a real 26.3 server (26.4 is the same):

| 48 cases | Today | Best form |
|---|---|---|
| `else if` on an int | 22.4 | 1.9 (groups of 8, as `match` does) |
| `match` on a string | 21.2 | 2.3 (by length first) |

* Chains of `else if`, and rows of `if .. { return; }`, that compare one value become the same jump as `match`.
* Other `else if` chains stop nesting.
* `match` on strings tests the length first. `match` on enums reads the variant once.
* From about 100 cases on, a macro jump (`function case/$(k)`).
* `#[hot]` on an arm tests it first.
* On 26.3 and later, a calculation with several operations becomes one `compute`: `a*b + c*d + e*f` took 0.55 instead of 1.5. For `a + b` it is slower. `compute` fails when a number gets too large where slab's `int` wraps around, so it needs a fallback.
