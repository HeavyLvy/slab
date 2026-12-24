# Commands in slab

There are three ways to run a command that slab has no function for:

| | For | Checked |
|---|---|---|
| `/give @a stone $(n);` | commands you know when you write the program | all of it |
| `run_command(text)` | text the program puts together | as far as the text is known |
| `command::parse(text)` | text that only exists in game, such as something a player typed | by the game, without running it |

The [guide](../guide/minecraft.md) shows how to use them. This page is about how they work.

## Reading `/command`

The lexer turns a `/` into a command where a division is impossible: after `;`, `{`, `}`, `=`, `return` or an attribute, with a letter right behind it. The command goes on to the first `;` that is not in quotes or brackets. A quote after a letter is an apostrophe (`it's`). When quotes and brackets do not fit together, the command ends at the first `;` of the line.

The checker makes it the builtin `/`, whose arguments are the pieces: text and values in turn. Code generation writes them as one macro line, so `/give @a stone $(n);` costs one macro call:

```mcfunction
$give @a stone $(h0)
```

A command without values is written as it is. slab does not translate it between versions: what differs goes into `#[minecraft(..)]` blocks.

## Checking

`src/command_text.rs` reads the text like the game does. What can follow what is in `src/gamedata/commands.txt`, written from the command tree of each version by `tools/gamedata.py`. Ids and block states come from the [data for ids](ids.md).

* A `$( )` fits where its type does: an `int` where a number goes, an `Entity` where a selector goes, a `Command` after `run`. A `str` fits everywhere. Where an id goes, slab follows it back to the text, as for its own functions.
* In the text of `run_command`, a `str` can be several arguments (`f"tp @s {position}"`), so nothing after it is reported.

`tools/check_commands.py` keeps this honest. It writes every argument of every command in many ways, right and wrong, and compares slab with a real server of each version. On 106,905 commands slab found 99.3% of those the servers refuse, and refused none that they accept, except names that do not exist: `locate structure minecraft:nothing` only fails when it runs, and slab says so at once.

## In the editor

`src/command_text/complete.rs` goes through the same tree and says what can come next: words, ids of the right kind, block states, item components, slots, selectors and coordinates. `crates/slab-lsp/src/command.rs` asks it for a `/command`, for the text of `run_command`, and for ids in `summon("..")`, `setblock`, `effect::give`, `particle`, `in ".."` and `@e[type=..]`. It offers what the newest version of the project has; an id that not all versions have says so.

## Not checked

* What the values inside NBT, item components and text mean: `{Healht:20}` is fine.
* Options of particles, inline predicates, loot tables and number providers.
* Names of objectives, teams, tags, storages and functions.
* Commands of mods (`commands = ["somemod"]` in `Slab.toml`) and ids of mods (`uses`).
