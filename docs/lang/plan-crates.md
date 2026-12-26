# Plan: Rust crates for tools that make packs

Status: **planned, not started** (for slab 0.5). Each step is its own pull request.

A pack often needs code that a program writes: slab-linux translates the code Linux runs into 68,000
functions. Today that program is Python and C (`tools/translate.py`, `tools/emulator.c`), it writes
commands as text, and it copies the names slab gives the program's variables
(`#g.machine__pc` on objective `linux`). When slab 0.4 renamed objectives, the copied names went
stale, the turbo pack ran on the wrong scores, and nothing said so.

The answer is two crates, so such a program is written in Rust with the same parts slab uses:

| Crate | For | Knows slab the language? |
|---|---|---|
| `slab-datapack` | anyone who builds commands and data packs from Rust | no |
| `slab-build` | build commands of slab projects (`[build] command`) | yes: reads and checks the project |

`slab-lang` (the compiler and the `slab` binary) uses `slab-datapack` too, so there is one command
model, one checker and one pack writer.

## slab-datapack

What `src/datapack/` is today (about 5,900 lines, which use nothing else of the compiler), plus the
command checker:

* **Commands as values, written with a builder**, the one slab's backend uses:
  `Command::execute().clause(Clause::As(sel)).store(StoreKind::Result, score).run(..)`, `Command::call(id)`. The plan adds
  short paths for the common families, so that a generator reads like the command:

  ```rust
  let mut f = pack.function("linux_fast:p1/run");
  f.scoreboard().players().set(fake("#pc"), &reg, 4096);
  f.scoreboard().players().operation(fake("#a"), &reg, Op::Add, fake("#b"), &reg);
  f.execute().if_score(fake("#a"), &reg, Matches(0..=7)).run(Command::call(next));
  ```

  A command built this way is valid by construction for the version the pack is for, or the
  builder returns an error that names the version (`random value` is 1.20.2+).
* **The checker**, for the commands that are still text (`f.raw("particle ...")`): the same check
  `slab build` runs on raw `/` lines, with the commands, blocks and item ids of every version slab
  supports (`src/command_text*`, `src/gamedata*`, `src/ids.rs`). On by default (feature `check`);
  off, the crate is smaller and text is taken as it is.
* NBT, text components, resource locations, the Minecraft versions (`Target`) with their pack
  formats and dialects.
* `DataPack`: functions, tags and other files; `write_dir`, `write_zip` (over 65,535 files),
  reading packs (`IncludedPack`).

## slab-build

For the program a slab project runs as its build command:

* **It reads and checks the project** (the parser and checker of `slab-lang`), so it knows the
  modules, functions, globals and their types, not only names.
* **The names**: where each global, objective, storage path and function of the program lives in
  the pack, from the same code that generates it.

  ```rust
  let project = slab_build::Project::from_env()?;    // the project and version slab is building
  let pc = project.global("machine::pc")?;            // Score { holder: "#g.machine__pc", objective: "linux" }
  let reg = project.objective("machine::reg")?;       // "linux.machine_reg"
  let one = project.function("fast::one")?;           // linux:fast__one, and it keeps its file
  ```

  A name that does not exist is an error with the closest match, at build time. A function a tool
  asks for keeps its file when slab inlines (as #35 does for packs of `include-pack`).
* **Writing `.slab` code** through the syntax tree, not as text: a tool builds the code with the
  `ast` module (the same tree slab's parser makes), and `slab-build` turns it into source text and
  saves it.

  ```rust
  use slab_build::ast::{self, Item};
  let mut file = ast::File::new();
  for (i, op) in OPS.iter().enumerate() {
      file.push(Item::function(format!("op_{i}"))
          .param("a", ast::Ty::Int)
          .returns(ast::Ty::Int)
          .body([ast::ret(ast::call(op.name, [ast::var("a")]))]));
  }
  let text = slab_build::print(&file)?;                // source text, in `slab fmt` layout
  slab_build::write(project.dir().join("src/ops.slab"), &text)?;  // only when it changed
  ```

  Printing is checked: the text is parsed again and must give the same tree, and `write` runs the
  checker on it, so a tool cannot save code slab rejects; the error points into the generated
  text. Today `slab fmt` works on text, not on the tree, so the printer (tree to text) is new code;
  its result then goes through `slab fmt` for the layout. `write` leaves the file alone when the
  text is the same, so the build command's `inputs` stamp does not run it again for nothing.
  slab-linux's `make_bits.py` (writes `src/bits.slab`) and `make_tests.py` are the first users.
* **A cache**: what it read is kept in the build folder, keyed by the files' contents and the slab
  version, so a build command that runs again does not read the project again.
* **The same slab**: `slab` passes `SLAB_VERSION` to its build command. When it is not the version
  `slab-build` was made with, the tool stops with a message that says which to update, so names
  never come from a different compiler.
* The build command's other inputs, typed: the version (`SLAB_MINECRAFT`), the build folder, and
  where to write the pack that `include-pack` takes.

## slab inspect

The names on the command line, for people and for tools in other languages, from the same code:

```text
slab inspect names                 # a table: name, kind, where it lives
slab inspect names --json          # the same as JSON
slab inspect names machine::pc     # one
```

`inspect` is a group: later `slab inspect functions` (files, sizes, costs) and others.

## Language features slab-linux needed

The crates take the generated code out of Python and C. These features are the other half: what
slab-linux had to write as raw `/` commands, or work around, because slab could not say it. Ranked
by how much they would have helped, most first:

1. **Bit operators** (`&`, `|`, `^`, `<<`, `>>`, `!` on `int`). A RISC-V CPU is mostly bit work; today
   each is a loop of halvings or a lookup made by `tools/make_bits.py`. slab can lower them to the
   fastest scoreboard form per operator and constant (a shift by a constant is one multiply or
   divide), so the program says what it means and the generated tables go away.
2. **`u32`**: unsigned 32-bit numbers with wrapping `+ - *`, unsigned `/ %` and `<`. Registers and
   addresses are unsigned; slab-linux does the sign fix-ups by hand at every compare and divide.
3. **Text components and entity data as values**: a `Text` type (`text("pc ").bold() + score(pc)`)
   that `tellraw`, `title`, item names, books and signs take, and typed reads and writes of entity
   and block data. Most of slab-linux's raw `/tellraw` and `/data` lines are these.
4. **Dialogs in the standard library** (26.1+): the keys window and the boot menu as slab values with
   buttons that call slab functions, instead of raw `/dialog` with hand-written JSON.
5. **String helpers**: `repeat` (the screen's padding rows) and the default font's width of a
   string, so text can be lined up without counting characters by hand.
6. **The names in the built pack**: done by `slab inspect names` and `slab-build` above.
7. Already in 0.4: `include_words!`, build commands, `slab bench`.

Each is its own pull request with its own short plan (`plan-bits.md`, `plan-u32.md`, ...) written
when it starts. After each, the slab-linux code that worked around it moves to the feature, and the
game test runs before and after.

## Steps

1. **Move `src/datapack/` into `crates/slab-datapack`**, re-exported by `slab-lang`. Nothing else
   changes: every pack of the examples, slab-lua and slab-linux is byte-for-byte what it was.
2. **Move the checker in** (feature `check`), and add the builder's short paths, with their tests;
   slab's backend moves to them where they are shorter.
3. **The names**: one table made by code generation, used by `slab inspect names` and kept as JSON
   in the build folder.
4. **`crates/slab-build`**: `Project`, the cache, `SLAB_VERSION`, the build command's inputs.
5. **Writing code**: the `ast` builders, the printer (tree to text, checked by parsing it again over
   every example and test program of the repo), `write`.
   Both crates are published with slab 0.5 (the release workflow publishes `slab-datapack`, then
   `slab-lang`, then `slab-build`).
6. **slab-linux**: one tool at a time, the translator first, as a Rust crate in `tools/`. Each port
   makes the same files as the program it replaces, then passes the game test before and after; the
   last port removes Python and the C compiler from what slab-linux needs.
7. **The language features** above, in that order; bit operators and `u32` can start beside
   steps 1 to 6, since they touch the compiler and not the crates.

## Found while planning

* `slab check` on slab-linux takes 26 s, `slab build` 2.5 s. `slab-build` reads the project the way
  `check` does, so this is looked at in step 3 first.

## Open questions

* Builder style: methods on a function (`f.scoreboard().players().set(..)`, above) or free values
  added to it (`f.push(scoreboard::set(..))`)? The first reads like the command; the second is
  easier to build lists with.
