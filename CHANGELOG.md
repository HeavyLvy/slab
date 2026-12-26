# Changelog

All notable changes are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/) as described in [CONTRIBUTING.md](CONTRIBUTING.md#releases-and-versioning).

## [Unreleased]

## [0.4.0] - 2026-12-25

### Upgrading from 0.3

- **Objectives of modules other than `main` have the pack's namespace in front**: `objective points` in `maps/arena.slab` of the pack `my_game` was `maps__arena_points` and is now `my_game.maps__arena_points`, so two packs with a module of the same name no longer share it. slab's own code uses the new name; a raw command (`run_command` or a `/` line) that names the old one has to be changed, as does a tool outside slab that does. Objectives declared in `main.slab` keep their names.
- **A function that is copied into every caller no longer has a file of its own** ([inlining](docs/lang/codegen.md#inlining)), so `/function my_pack:name` from the chat, a command block or another pack stops working for it. Entry points, `pub` functions without parameters and functions that a raw command of the pack or a pack of `include-pack` names (`/execute .. run function my_pack:name`) keep their files. For any other function you call that way, mark it `pub` or `#[inline(never)]`, or build with `optimize = "none"`. Of the 0.3 examples, 42 functions of `e2e` (such as `branch_test`, which only `world_test` calls) went this way; slab-lua builds and passes its tests unchanged.

### Projects

- **Build commands**, like a `build.rs`: `command = ["tools/make.sh", "build/extra.zip"]` under `[build]` in `Slab.toml` runs a program in the project folder before `slab build` and `slab test` (never `slab check` or the editor). It gets `SLAB_MINECRAFT`, `SLAB_PROJECT` and `SLAB_OUT`. With `inputs = ["images"]` it runs again only when something there changed. `--no-build-command` skips it. See [Packs made by other programs](https://heavylvy.github.io/slab/guide/build-commands.html).
- **`include-pack = ["build/extra.zip"]`** puts the files of other data packs, folders or zips, into the pack, so a world needs only one. Function tags such as `load.json` are joined; any other file that two of them have is an error that names both.
- **`memory = 3`** under `[test]`, or `--memory 3`, gives the server of `slab test` and `slab bench` 3 gigabytes instead of 1, for big packs.
- Zips with more than 65,535 files: `--zip` writes them, and slab reads them (also for `slab mods`). Before, it stopped with a panic, or read only the first 65,535 files of a jar.

### Language and library

- **Inlining**: small functions and functions called from one place are copied into their callers, which saves the call and copying the arguments. `optimize = "none"` under `[build]`, or `--optimize none`, turns it off. `#[inline]` and `#[inline(never)]` decide for one function. Packs now leave out functions that nothing calls any more, apart from entry points and `pub` functions without parameters. See [Inlining](docs/lang/codegen.md#inlining).
- **Scenarios and `slab bench`**: a `#[scenario] fn` is real use of the pack, written like a test. `slab bench` measures each on a real Minecraft server, with the game's own clock, warm-up runs and the median of 10, saves the results and shows the change since the last run. See [Measuring real use](docs/guide/bench.md).
- **Dependencies**: `lib = { path = "../lib" }` under `[dependencies]` compiles another slab project into the pack: `import lib::counter;`, with its names kept apart from yours, its `#[load]` run first and its cleanup in `_uninstall`. See [Using another slab project](docs/guide/dependencies.md).
- **Files in the pack**: `global rom: list<int> = include_words!("data/kernel.bin");` puts a file of the project into the pack. `include_bytes!` gives one number per byte and `include_str!` text. Lists can have 4,194,304 numbers (16 MB); slab splits them over functions. See [Files in the pack](https://heavylvy.github.io/slab/guide/files.html).

### Fixed

- A command longer than the 2,000,000 characters the game reads is an error. Its function used to be missing in the game.
- Long lists in the code no longer make the compiler slow: 262,144 numbers on one line took 27 seconds to check, now 0.2.
- Nobody could join the server of `slab test --serve` or `--hold`: newer servers turn their white list on by default, and it was empty. It is off now.

## [0.3.0] - 2026-12-24

Commands are checked, one project can be for several Minecraft versions, and 1.21.1 is one of them.

### Upgrading from 0.2

Many projects build as they are. These are the changes that can stop one; `slab check` shows the errors with their lines. Only the first and the last change what a pack does without an error.

- **The default is now Minecraft 26.4.** `slab new` writes the version into `Slab.toml`, and such a project stays where it is. One that names no version was built for 26.3 and is now built for 26.4: add `minecraft = "26.3"` to `[project]` to stay there, or `minecraft = ["26.3", "26.4"]` for both.
- **No two names alike.** A variable can no longer have the name of another visible variable (shadowing), nor of a function, constant or other item of its file. The same goes for selectors, macros and their parameters. Rename one of them.
- **`command` is a module of `game`**, so with `import game::*;` a variable of that name has to be renamed.
- **Mistakes in ids and commands are errors now.** They used to fail in the game, often without a message.
- **Ids of mods and other packs have to be known or allowed**: run `slab mods path/to/mods --minecraft 1.21.1`, or put `uses = ["create"]` in `Slab.toml`. Commands of mods: `commands = ["somemod"]`.
- **`run_command` has to know which command it runs.** The text can come from anywhere in the program, but text that is only known while the game runs has to go through `command::parse` first.
- **`run_command` says `Err(())` more often**, see "Fixed".

### Commands and ids

- **Commands as in Minecraft**: `/give @a minecraft:diamond $(count);` is a statement, and `let hit = /damage @s 4;` gives its `Result`. Every word, argument, id, number and block state is checked for each version of the project. `commands = ["somemod"]` in `Slab.toml` allows a command of a mod.
- **Ids are checked**: `summon("minecraft:cwo", ..)` is an error with "did you mean `minecraft:cow`?", and an effect that is new in 26.4 is an error when building for 26.3. It covers blocks, effects, entity types and their tags, particles, dimensions and what objectives count, also when the id comes through a parameter, a constant or a list. `slab mods path/to/mods` reads the ids of your mods from their jars, so those are checked too.
- **The text of `run_command` is checked** the same way, as far as it is known. A command with a mistake used to stop its whole function from loading.
- **`command::parse(text)`** asks the game whether text is a command, without running it, and gives a `Command` for `run_command`. It works for text a player typed and for commands of mods.
- **The editor completes commands and ids**: words, items, block states, slots and more in `/commands` and `run_command`, and the ids in `summon("..")`, `setblock`, `effect::give`, `particle` and `@e[type=..]`. Commands have colors.

### Minecraft versions

- **Minecraft 1.21.1**, the version many modpacks use: `minecraft = ["1.21.1", "26.4"]`. The same code builds for both. What 1.21.1 cannot do (text with a line break outside `print`) is an error with the line.
- **Minecraft 26.4**, and it is now the version a project gets when `Slab.toml` names none. 26.1 and 26.2 are checked on real servers too, so building for them no longer warns.
- **Several versions from one project**: `minecraft = ["26.3", "26.4"]` in `Slab.toml`. `slab build` and `slab test` use the newest, `--minecraft 26.3` picks one, `--all` does every one, and `slab check` and the editor always look at all of them.
- **`#[minecraft(">=26.4")]`** keeps an item, a method or a statement only for those versions. Using something a version does not have is an error that says which versions have it.

### Language and library

- **Lists**: `xs.pop()` and `xs.remove(i)` take an element out and give it back as an `Option`, `xs.insert(i, x)` puts one in, `xs.extend(ys)` adds another list. All of them, and `push`, now also work on a list chosen by a variable index (`rows[i].push(1)`).
- **Strings**: slices, `s[0..1]`, `s[1..]`, `s[..-1]` (an index below 0 counts from the end; a range past the end stops there), and `s.parse_int()`.
- `random(1..=6)` in `std`.
- **`match`**: constants are patterns (`match code { STOP => .., codes::GO => .., _ => .. }`), and a misspelled one is an error instead of a new variable that matches everything. A `match` on an `int` jumps to its arm instead of trying them one by one.
- **`&&` and `||` stop early**, so function calls are allowed in them.
- Named selectors and statement macros, expanded at compile time (no extra commands): `selector near(r) = @e[distance=..$r];` used as `near(5)`, and `macro heal(who, n) { .. }` used as `heal!(@s, 4);`. `pub` ones can be imported by name. `as`, `at`, `be`, `in` and `rotated as` now accept a call as their target. See the guide "Selectors and macros of your own".

### Compiler

- **Less cleanup**: an `if` branch or `match` arm removes its own strings, lists and structs, so branches that did not run cost nothing. A large program (a Lua interpreter) runs 4 to 14% faster.
- `slab check` now reports everything `slab build` rejects.
- A warning for a `run_command` that reaches into the storage where slab keeps the pack's variables. `own-storage = "off"` under `[lint]` turns it off.

### Fixed

- `run_command` on an `execute` that ran for nobody, or on a function that returns nothing, could say `Ok`, with the result of an earlier command. It is `Err(())` now.
- On Windows, slab showed paths as `\\?\C:\pack` and gave them to Java like that. They are plain now, and `slab test` is tried on Windows for every change.

## [0.2.0] - 2026-11-03

- **`slab test` is new and has so far been checked on Linux only**; macOS and Windows reports are welcome.
- `slab test`: write `#[test]` functions in slab and run them on a real Minecraft server that slab sets up (a flat world, reset before every test). Tests can `wait` for ticks, use `assert`, `assert_eq` and `fail` from the new `testing` module, and fail when the server logs an error. Needs Java 25+; the server is downloaded once from Mojang after you accept the EULA. `[test]` in `Slab.toml`, a Testing guide, and typed `fill`, `forceload`, `stop`, `tick`, `random reset`, `time set` and `weather clear` commands.
- Failed commands: the game does not log commands that fail inside functions (checked on a real server), so `strict_commands` is how a test sees them, including run-time built commands the game rejected. `strict-commands = true` under `[test]` (or `--strict-commands`) makes every test strict, and `#[test(lenient)]` opts one out.
- `#[test(strict_commands)]` makes a test fail when a command whose result is ignored fails (Minecraft does not log those), with the file and line; `#[test(max_commands(N))]` limits the commands one tick may run during that test. Both are per test.
- A project file with the name of a library module (`std`, `game`, `testing`) is now an error, since it could never be imported.
- `slab test` is repeatable: a fixed seed (`--seed`, `[test] seed`), noon and clear weather, random sequences reset before each test, and game time that stands still and is stepped by slab (`--realtime` opts out). `--hold` keeps the server running after the tests and `--serve` starts it without tests, with a console (`!run`, `!reset`, `!step`) and an address to join from Minecraft.
- The VS Code extension is distributed only as `.vsix` files attached to each release; publishing to the VS Code Marketplace and Open VSX was dropped. The installation instructions explain installing a `.vsix`.

## [0.1.0] - 2026-10-25

The first public release.

- The compiler: `slab new`, `init`, `build` (with `--watch`, `--zip`), `check`, `fmt` and `parse`, for projects with a `Slab.toml` and code in `src/`. Targets Minecraft Java 26.3 (data pack format 121.0); 26.1 and 26.2 build with a warning.
- The language: `int`, `bool`, `str`, `list<T>`, structs, enums with `match` and `if let`, `Option` and `Result`, entities as values, `NearDouble` and `FarDouble` decimals, context blocks (`as`, `at`, `be`, `positioned`, `rotated`, ...), f-strings, modules, and entry points `#[load]`, `#[tick]` and `#[every(..)]`.
- `task fn` and `start` for loops that take many ticks, and warnings for code that would exceed the game's 65,536 commands per tick.
- Naming-convention warnings (`[lint] naming` in `Slab.toml`) and a formatter.
- A language server and a VS Code extension: diagnostics, hover, go to definition, completion, outline, semantic highlighting and formatting.
- Documentation as an mdBook: a guide, references and a generated standard library page.

[Unreleased]: https://github.com/HeavyLvy/slab/compare/v0.4.0...HEAD
[0.4.0]: https://github.com/HeavyLvy/slab/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/HeavyLvy/slab/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/HeavyLvy/slab/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/HeavyLvy/slab/releases/tag/v0.1.0
