# Plan: dependencies and build commands

Status: **build commands done** (`[build] command`, `inputs`, `include-pack`; see [Packs made by other programs](../guide/build-commands.md)), and **dependencies step 1 done** (see [Using another slab project](../guide/dependencies.md)).

Each step is its own pull request, tested on a real server of every version.

## Dependencies

```toml
[dependencies]
lua = { path = "../slab-lua" }                                                         # static linking (default)
computers = { git = "https://github.com/someone/computers", tag = "v0.1.0", link = "dynamic" }
```

* **Static linking** (the default): the dependency is compiled into your pack. Its names get the dependency's name in front, so they cannot clash with yours, nor with another pack that has a different version of the same library. Functions you never use are left out.
* **Dynamic linking** (`link = "dynamic"`): the dependency stays its own pack, which must be installed and enabled in the world. slab reads its public items (`pub` functions, types and constants, its namespace and version) from its source, to check your calls; none of its code goes into your pack. When the world loads, your pack checks that the dependency is there with a compatible version (the same major version), and if not, says so in the chat and stays off. `slab test` builds it from the same source and loads both packs.
* Sources: `path`, then `git` (with `tag`, `branch` or `rev`), downloaded once into a shared folder for all projects, later a registry. `Slab.lock` records the exact commits.
* A dependency must support every Minecraft version you build for.
* Scoreboard objectives that slab names after a module (an `objective[holder]`, today `<module>_<name>`) get the pack's namespace in front, so two packs with a module of the same name no longer share them.

Steps:

1. `path` dependencies with static linking, and the namespace in objective names. Done: [Using another slab project](../guide/dependencies.md).
2. `git` sources, `Slab.lock` and the shared download folder.
3. Dynamic linking.
4. A registry.

## Build commands

Status: **done**, except the build commands of dependencies (they need dependencies). It runs for each Minecraft version that is built; `slab bench` is to run it through `compile::build` too.

Like Cargo's `build.rs`: a program that runs before the build and makes files for the pack, such as slab-linux's turbo pack.

```toml
[build]
command = ["tools/make_fast.sh", "build/fast.zip"]   # run in the project folder, without a shell
inputs = ["images", "tools"]                          # run it again only when something here changed
include-pack = ["build/fast.zip"]                     # data packs (folders or zips) whose files go into this one
```

* Only `slab build`, `slab test` and `slab bench` run it, never `slab check` or the language server. `--no-build-command` skips it.
* It gets the Minecraft version being built and the paths in environment variables (`SLAB_MINECRAFT`, `SLAB_PROJECT`, `SLAB_OUT`).
* The files of an included pack are added to the output. Two files at the same path are an error, except function tags such as `load.json`, whose lists are joined.
* A dependency's build command runs too (from dependencies step 2). Like Cargo's build scripts, this means building a project runs code from it.
