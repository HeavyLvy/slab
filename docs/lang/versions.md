# Several Minecraft versions from one project

A project can be built for more than one Minecraft version. Each version gets its own data pack.

```toml
[project]
name = "my_game"
minecraft = ["26.3", "26.4"]
```

| Command | Versions |
|---|---|
| `slab build`, `slab test` | the newest one in the list |
| `slab build --minecraft 26.3`, `slab test --minecraft 26.3` | that one, listed or not |
| `slab build --all`, `slab test --all` | every one in the list |
| `slab check`, the editor | always every one in the list |

A project that lists several versions gets a folder for each: `build/26.3/my_game` and `build/26.4/my_game`. With one version, or none, the pack stays in `build/my_game`. A project that names no version is built for the newest one slab knows.

## Code for some versions only

`#[minecraft(..)]` keeps an item or a statement only when building for the versions it names:

```slab
import game::*;

#[minecraft(">=26.4")]
fn chill(who: Entity) { effect::give(who, "minecraft:freezing", 5s, 0); }

#[minecraft("<26.4")]
fn chill(who: Entity) { effect::give(who, "minecraft:slowness", 5s, 0); }

#[load]
fn boot() {
    let pig = summon("minecraft:pig", 0, 100, 0);
    chill(pig);
    #[minecraft(">=26.4")] {
        say("Welcome to Deep Freeze");
    }
}
```

* Write a version with `<`, `<=`, `>=` or `>` in front, or alone for exactly that one. With several, all must hold: `#[minecraft(">=26.1", "<26.4")]`.
* It goes on every kind of item (functions, constants, globals, structs, enums, `impl` blocks and single methods, objectives, selectors, macros, imports) and on any statement. On a `let`, the variable is there for the code after it, as usual.
* A patch release reads the same packs as its family, so `>=26.4.1` is an error that says to write `>=26.4`.
* A requirement that no version slab builds for can meet is an error, because it is always a typo.

Using something a version does not have is an error that says so:

```text
error: `chill` is not there in Minecraft 26.3: it is declared for `>=26.4`
  = hint: declare a `chill` for the other versions too, or put the use in a block for the versions that have it: `#[minecraft(">=26.4")] { .. }`
```

A problem that only some of the versions have names them: `.. (when building for Minecraft 26.3)`.

## Minecraft 1.21.1

The oldest version slab builds for. The language is the same there; slab writes the commands the way that version reads them. Two things it cannot do:

* **Text with a line break** (`"a\nb"`) can only be printed directly: `print("a\nb")`. Storing it, comparing it or passing it on is an error, because a stored string has no way to write one. Use a block for the newer versions, or several `print`s.
* **Text with `$(`** is an error in a command that is put together while the game runs, such as `f"$({price})"` in a variable, because the game would read it as a placeholder.

`Entity::set_rotation` and `Entity::face` use `tp` there, as `/rotate` does not exist: a player who rides something may get off.

What you write in `run_command` is not translated: 1.21.1 has other game rule names (`doDaylightCycle`), JSON text in `tellraw` and in NBT names (`CustomName`), and fewer commands and ids. The same goes for NBT you write yourself.

**Ids** such as `minecraft:freezing` are [checked for each version](ids.md). **Commands in `run_command` are not checked yet**: the server refuses the function that has a wrong one, so `slab test --all` finds it when the text is fixed. Checking them in the compiler is the next part of the [plan](plan-versions.md).

## How it works

`src/versions.rs` takes the parsed modules and one version, and removes what is not for it. This happens before macros are expanded and anything is checked, so the checker and code generation do not know about versions. How the commands are written depends on the version only in `src/datapack/dialect.rs`. A module that only removed code imports is left out as well. What was removed is remembered, and a "not found" error about one of those names is rewritten to the message above.

`slab check` and the language server do this once for each version and merge the results. Hover and completion in the editor use the newest version.

The versions are listed in `src/datapack/target.rs`. `tools/verify_all.sh` runs every test pack on a real server of each.
