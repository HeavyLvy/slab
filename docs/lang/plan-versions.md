# Plan: Minecraft versions, checked commands, faster branches

Status: **step 1 is done.** The others are not started.

Each step is its own pull request, tested on a real server of every version.

## Step 1: 26.4 and several versions from one project (done)

[Several Minecraft versions from one project](versions.md). Measured first: slab's packs run unchanged on 26.1, 26.2, 26.3 and 26.4.

## Step 2: Minecraft 1.21.1

The oldest version slab will support, because many modpacks use it. **Older ones are not planned**: 1.20.1 has no macros (they came in 1.20.2), and slab needs them for `list[i]` and f-strings.

slab's packs were tried on a 1.21.1 server. After converting 48 lines by hand, 267 of 281 checks passed. What has to change:

* Text for `tellraw` as JSON instead of SNBT, and no `\uXXXX` in SNBT strings.
* Lists with mixed types do not exist. The call stack for recursion mixes them: a string set over a number is lost without an error.
* `/rotate` does not exist (`Entity::face` and `set_rotation` use it): another way, or `#[minecraft(..)]` on the methods.
* `slab test` has to work there too, with Java 21.

## Step 3: commands that are checked

Minecraft's own syntax, written directly in slab, with `$(..)` for values:

```text
/effect give @a minecraft:freezing $(seconds);
let hit = /damage @s 4 minecraft:freeze;
```

**Everything is checked against the version being built:** the command, its arguments, and every id in it. In a `#[minecraft(..)]` block the versions of that block count. Nothing about it depends on a dialect for each version: the syntax is the same, and the data decides what is allowed.

The same check applies to ids in slab's own functions: `summon("minecraft:cwo", ..)` and `effect::give(.., "minecraft:frezing", ..)` become errors too.

| What | Where the data comes from |
|---|---|
| Commands and their arguments | `reports/commands.json` of the server's data generator (26.4 changed its format) |
| Blocks, with their states and the values of each | `reports/blocks.json` |
| Items, entities, attributes, effects, sounds, particles, item components, statistics, game rules | `reports/registries.json` |
| Enchantments, damage types, biomes, structures, loot tables, advancements, and all tags | the files in the server jar's `data/minecraft` |

An id with another namespace is looked up in the project; for ids of mods and other packs there has to be a way to declare them, to be designed with this step.

Limits: the contents of NBT and of item components are not in Mojang's data beyond their names. An id put together while the game runs cannot be known. Both stay for `slab test`. Commands of mods stay with `run_command`.

To settle by measuring: how large the data is for all versions, and whether it is built into the compiler or downloaded once.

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
