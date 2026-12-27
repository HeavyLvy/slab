# Roadmap

What slab is to get, in the order it is worked on. There are no dates: a release ships when its
items are done and tested on a real server of every version. Each item links to its plan; an item
without one gets a plan when work on it starts. When an item ships it moves to the
[changelog](https://github.com/HeavyLvy/slab/blob/main/CHANGELOG.md) and leaves this page.

The order after **Now** is a proposal and can change.

## Now: 0.5, tools in Rust and bit operators

| Item | What it gives | Plan |
|---|---|---|
| `slab-datapack` | Commands, the checker and the pack writer as a crate, without slab the language | [crates](lang/plan-crates.md) |
| `slab-build` | Build commands in Rust that read the project and know its names | [crates](lang/plan-crates.md) |
| `slab inspect names` | Where each global, objective and function lives in the pack | [crates](lang/plan-crates.md) |
| Writing `.slab` from Rust | Build the syntax tree, print it, save it; checked before it is saved | [crates](lang/plan-crates.md) |
| Bit operators | `&`, `\|`, `^`, `<<`, `>>`, `!` on `int`; one or two commands when a side is a constant | [bits and u32](lang/plan-bits-u32.md) |
| `u32` | Unsigned 32-bit numbers; free except compare and divide | [bits and u32](lang/plan-bits-u32.md) |

slab-linux is the first user: its translator, `make_bits.py`, `make_tests.py` and `emulator.c` move
to Rust one at a time, and `src/bits.slab` goes away.

## Next: text, dialogs and strings

| Item | What it gives | Plan |
|---|---|---|
| Text as values | A `Text` type for `tellraw`, titles, books, signs and item names | [run_command, step 6](lang/plan-run-command.md#step-6-text-and-dialogs) |
| Entity and block data as values | Typed reads and writes instead of raw `/data` | to write |
| Dialogs in the standard library | Menus whose buttons call slab functions (26.1+) | [run_command, step 6](lang/plan-run-command.md#step-6-text-and-dialogs) |
| String helpers | `repeat`, and the width of a string in the default font | to write |
| Strings with quotes | A `"` or `\` in a string no longer breaks the command | [run_command, step 4](lang/plan-run-command.md#step-4-strings-with-quotes) |
| `float` | `(a + 2.5) * 3.0` as one command, `sqrt`, `sin`, ... | [run_command, step 3](lang/plan-run-command.md#step-3-float) |
| `map<K, V>` | Maps with string keys | [run_command, step 5](lang/plan-run-command.md#step-5-mapk-v) |

## Then: speed

| Item | What it gives | Plan |
|---|---|---|
| Faster `if` and `match` | Picking 1 of 48 cases: 22 µs today, about 2 µs | [versions, step 4](lang/plan-versions.md#step-4-faster-if-and-match) |
| `slab profile`, `optimize = "pgo"` | Builds that put the common case first, from real runs | [optimize, step 3](lang/plan-optimize.md) |
| `optimize = "max"` | Profile and build in one step; slowest to build, fastest to run | [optimize, step 4](lang/plan-optimize.md) |

## Later

| Item | What it gives | Plan |
|---|---|---|
| Functions that can pause | A `task fn` can call another and wait for it, recursion included | [run_command, step 7](lang/plan-run-command.md) |
| `git` dependencies and `Slab.lock` | Projects from a repository, pinned | [packages, step 2](lang/plan-packages.md) |
| Build commands of dependencies | A dependency can have its own `[build]` | [packages](lang/plan-packages.md) |
| Dynamic linking, a registry | Shared libraries between packs; publishing projects | [packages, steps 3 and 4](lang/plan-packages.md) |
| Struct-like enum variants | `Move { x: int, y: int }` | [enums, step 9](lang/plan-enums-results.md) |

## Not planned

* **Ahead-of-time compiling inside slab** (`#[specialize]`). A program that needs it, like
  slab-linux's turbo pack, is a build command written with `slab-build` instead.
