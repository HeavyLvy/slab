# Using another slab project

A project can use the code of another slab project, such as a library of yours or [slab-lua](https://github.com/HeavyLvy/slab-lua). List it under `[dependencies]` in `Slab.toml`:

```toml
[dependencies]
lib = { path = "../deps-lib" }
```

`lib` is the name your code uses for it, and `path` is its project folder (the one with its `Slab.toml`), starting at the folder of your `Slab.toml`. slab compiles it into your pack, so the world needs only your pack. [examples/projects/deps-app](https://github.com/HeavyLvy/slab/tree/main/examples/projects/deps-app) uses [examples/projects/deps-lib](https://github.com/HeavyLvy/slab/tree/main/examples/projects/deps-lib) this way.

## Importing it

```rust
import lib;                          // its main.slab: lib::add(10), lib::total
import lib::counter as lib_counter;  // its counter.slab
import lib::{add};                   // one item of its main.slab
```

* `import lib;` is the dependency's `main.slab`, and `import lib::counter;` its `counter.slab`. Only its `pub` items can be used.
* Inside the dependency nothing changes: its own `import counter;` still means its own `counter.slab`.
* A module of your project cannot have the name of a dependency: `src/lib.slab` next to a dependency `lib` is an error.

## What goes into the pack

* **Its code, under your namespace.** Its names start with its name, so they never meet yours: its function `add` is `<namespace>:lib__add`, its module `counter`'s function `bump` is `<namespace>:lib__counter__bump`. Your project and the dependency can both have a module `counter` and a global `total`.
* **Only what is used**, as for your own code, but its `#[load]`, `#[tick]` and `#[every]` functions always run. Its `#[load]` runs before yours, so your `#[load]` can use what it set up.
* **Its cleanup** is part of your pack's `_uninstall`.
* **Not its tests or scenarios.**

From the dependency's `Slab.toml`:

* `minecraft` must include every version your project is built for; otherwise building says which one is missing.
* Its tasks keep its `task-budget`, and the pack gets the larger of the two `command-limit`s.
* Its `namespace`, and its `[lint]` and `[test]` settings, are for its own builds only. Warnings about its code are shown when you build it on its own.
* A dependency with a [build command](build-commands.md) (`command` or `include-pack` under `[build]`) is an error for now: its command does not run yet, and its pack would be missing what the command makes.
* Its own `[dependencies]` are loaded too. Two dependencies that lead back to each other, or one folder listed under two names, are errors.

A raw command of the dependency that names its own storage (`lua:globals`) is an error once it is part of your pack, because that storage is not there: the variables are under your namespace now.

## Coming later

Dependencies from git with `Slab.lock`, and dependencies that stay a pack of their own in the world (`link = "dynamic"`), are the next steps of [the plan](../lang/plan-packages.md). Until then, clone a dependency next to your project and use `path`.
