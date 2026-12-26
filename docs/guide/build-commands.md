# Packs made by other programs

Some files of a pack are best made by another program: a picture turned into blocks, a table worked out in
Python, or a whole pack, such as slab-linux's turbo pack, which translates Linux into Minecraft functions.
`[build]` in `Slab.toml` runs such a program before each build and puts the pack it made into yours. It is like
a `build.rs` in Rust.

```toml
[build]
command = ["tools/make_fast.sh", "build/fast.zip"]   # run in the project folder, without a shell
inputs = ["images", "tools"]                          # run it again only when something here changed
include-pack = ["build/fast.zip"]                     # data packs whose files go into this one
```

## The command

`command` is the program and its arguments, each one in quotes of its own. It runs in the project folder,
**without a shell**, so `*`, `$HOME`, `>` and `|` are passed on as they are. For those, run a shell yourself:
`["sh", "-c", "tools/a.sh | tools/b.sh"]`. A program with a `/` in its name starts at the project folder; one
without is looked for on `PATH`, as in a shell: `["python3", "tools/make.py"]`. Windows does not run a `.sh`
file by itself, so a project meant for Windows too should run its tools through an interpreter such as
`python`.

It runs before slab reads the code, so it can also make the files of `include_words!` and the other
[files in the pack](files.md).

It gets three environment variables:

| Variable | Holds |
|---|---|
| `SLAB_MINECRAFT` | the version being built, such as `26.4` |
| `SLAB_PROJECT` | the project folder, the whole path |
| `SLAB_OUT` | the build folder of that version: `<project>/build`, or `<project>/build/26.4` in a project for several versions. It is there when the command starts. |

What the command prints is shown while it runs. When it ends with an exit code other than 0, the build stops
with an error.

`slab build`, `slab test` and `slab bench` run it. `slab check` and the editor never do, so opening a project does not run
its programs. `--no-build-command` skips it for one build or test run; the packs of `include-pack` still go into
the pack, so they have to be there.

**A build command is code from the project.** Building a project runs it, as `cargo build` runs a `build.rs`.
Look at `[build]` of a project you did not write before you build it.

## When it runs

Without `inputs` it runs on every build. With `inputs` it runs only when one of these is true:

* a file under one of the `inputs` was changed, added or removed since its last run,
* a pack of `include-pack` is missing, or is not what the last run left there,
* `command` or the Minecraft version is not the same as in its last run,
* it never ran, or its last run failed.

`inputs = []` runs it once, and then only for the last three reasons.

slab notes what it saw in `build-command.stamp` in the build folder. Remove that file to run the command again.
Files are compared by their size and the time they were changed, not by their contents. The note is taken
after the command finished, so a command that writes into its own inputs does not run again on every build.
The project's `build` folder is never looked at, so `inputs = ["."]` means "anything in the project".

In a project for [several versions](../lang/versions.md), the command runs for each version that is built,
with that version in `SLAB_MINECRAFT`, because what it makes may depend on it. When it writes the same file
for every version, such as `build/fast.zip` above, `slab build --all` runs it once for each version every time:
each version finds what the other one made there.

## Packs in your pack

`include-pack` lists data packs, folders or zip files, whose files go into the pack slab builds. The world then
needs only one pack. The paths start at the project folder and have to stay in it.

* Only the pack's `data/` folder is taken. Its `pack.mcmeta` is ignored, because yours describes the merged
  pack, and so are `pack.png` and the other files at its top. A `pack.mcmeta` with `overlays`, `features` or
  `filter` is an error: leaving those out would change what the pack does.
* Two files at the same path are an error that names both, also when one of them is from your program.
* Function tags (`data/<namespace>/tags/function/*.json`, such as `load.json` and `tick.json`) are joined
  instead. The functions of your program come first, then those of the included packs in the order of
  `include-pack`, and a function that two of them list is listed once. When one of the tags has
  `"replace": true`, the joined one has it too.
* A zip can be stored or compressed, as the game reads it, and have more than 65,535 files.
* The included packs can run functions of your program (`function my_pack:step` in their functions or tags).
  Those keep their files, also when [inlining](../lang/codegen.md#inlining) copies them into every slab
  caller. A name with a macro in it (`function my_pack:$(name)`) is not known before the game runs it: mark
  such functions `pub` (without parameters) or `#[inline(never)]`.

`slab build` says how many files each pack added:

```text
built `linux` for Minecraft 26.4: 1650 functions + 68453 files from build/fast.zip -> build/26.4/linux
```
