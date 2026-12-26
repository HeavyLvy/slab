# Plan: faster packs (inlining, `slab bench`, profile-guided optimization)

Status: **step 1 done.**

Each step is its own pull request, tested on a real server of every version.

Packs should get faster without their author doing anything (inlining), authors should be able to measure real use (`slab bench`), and the slowest paths should be optimized with what the game really ran (profile-guided optimization, PGO). **Nothing here may change what a program does, only how fast it runs**: tests also run on the optimized build.

## Step 1: inlining and optimization levels

Done: [Inlining](codegen.md#inlining). The limit is 8 commands; a function the game can run by name is an entry point, a `pub` function without parameters, or one that a raw command of the pack or an included pack names.

A call to a small function costs about as much as several commands, and its arguments travel through storage. So the compiler copies a function's commands into the caller instead of calling it when:

* it is small (a few commands once compiled; the limit is set by measuring), or
* it is called from one place only, which never makes the pack bigger.

Never inlined: recursive functions, `task fn`, tests, and functions with a `return` before their end (in Minecraft `return` ends the whole function it is in, so a copy would end the caller too; these can be handled later).

A function that can be run from the game (`#[load]`, `#[tick]`, `#[every]`, and the functions a player can call with `/function`) keeps its own function file even where it is inlined.

* `#[inline]` forces it, and is an error with the reason when it cannot be done. `#[inline(never)]` forbids it.
* Levels: `optimize = "none" | "normal"` under `[build]` in `Slab.toml`, and `--optimize LEVEL` for `slab build` and `slab test`. Default `normal`. `none` gives the same output as before this step. Step 3 adds `pgo`, step 4 `max`.
* Measured on slab-lua and slab-linux: commands per generated function (`cargo run --example costs`) and time, before and after. slab-lua's tests pass.

## Step 2: `#[scenario]` and `slab bench`

Done: [Measuring real use](../guide/bench.md). The time is the game's own measurement of `tick sprint`; commands are not counted (the game counts none), so the profiling build of step 3 has to.

A scenario is real use of the pack, to measure instead of to pass or fail.

* `#[scenario] fn name()` is like `#[test]`: it is a task, it may `wait`, and assertions work (a scenario that silently does nothing would measure nothing). `slab test` does not run scenarios; `slab check` checks them.
* `slab bench [PATH] [FILTER] [--runs N] [--minecraft V | --all]` builds the pack with its scenarios, runs each on the test server a few times after a warm-up, and reports the time, the ticks and the commands, as far as they can be measured. It saves the results in `build/bench/` and shows the change since the last run, so a slowdown stands out.
* The runner is written so that step 3 can use it to collect a profile.

## Step 3: `slab profile` and `optimize = "pgo"`

* A profiling build counts how often each function and each branch runs. `slab profile` runs the scenarios and the tests with it. Scenarios count fully; tests only count for code no scenario reaches, because they often hammer rare error paths. It writes `Slab.profile` next to `Slab.toml`, to commit like a lock file, so others get the same build without running a server.
* `optimize = "pgo"` builds with it: the common case first in `if` chains and `match`, hot functions inlined with a larger limit, hot values kept on the scoreboard instead of in storage, no macro where the profile saw one value every time.
* Parts of the profile that no longer match the code are left out, with a warning to run `slab profile` again. A missing profile is a warning, never an error.

## Step 4: `optimize = "max"`

`slab build --optimize max` runs `slab profile` itself, then builds with PGO and the expensive optimizations (larger inlining limits; later `#[specialize]`). Slow to build, fastest to run.

## Later: `#[specialize]` for interpreters

On an interpreter's dispatch function (slab-linux's `step()`, slab-lua's VM loop): with a profile, slab writes a copy for each hot place in the interpreted program, with the decoding already done, each guarded by a check that the data it assumed is unchanged. It is the general form of slab-linux's `tools/translate.py`, for any interpreter written in slab.
