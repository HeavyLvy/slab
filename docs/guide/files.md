# Files in the pack

`include_words!`, `include_bytes!` and `include_str!` put a file from your computer into the pack: a map, a
picture, a song, a table of numbers, a program for a machine you build. The file is read **while the pack is
built**, so the finished pack has everything in it and nobody else needs the file.

```text
global rom: list<int>    = include_words!("data/kernel.bin");
global pixels: list<int> = include_bytes!("data/picture.raw");
const HELP: str          = include_str!("data/help.txt");
```

| | becomes | each number is |
|---|---|---|
| `include_words!("file")` | `list<int>` | 4 bytes, the lowest first (little endian), from -2147483648 to 2147483647 |
| `include_bytes!("file")` | `list<int>` | one byte, 0 to 255 |
| `include_str!("file")` | `str` | (text in UTF-8) |

What you get is an ordinary value: `rom[i]`, `rom.len()`, `rom[3] = 0`, `for b in pixels`.

## Where the file is

The path starts at the **project folder** (the one with `Slab.toml`), whichever file of the code it is written
in, and uses `/` on every system:

```text
my_pack/
  Slab.toml
  data/kernel.bin        <- include_words!("data/kernel.bin")
  src/main.slab
```

It has to be written out in quotes, not put together from variables. A file outside the project cannot be
included, also not through a link: copy it in. So a project builds the same on every computer, and building
somebody's project cannot put your own files into a pack.

`slab build --watch` builds again when an included file changes.

## Reading it in the game

A global gets the contents of the file once, the first time the pack loads. After that it is a variable: what
the program changes stays changed, also after `/reload`, and **a new version of the file does not replace it**
in a world that has already loaded the pack. Assign it to start again from the file:

```text
fn reset() {
    rom = include_words!("data/kernel.bin");
}
```

Each file is in the pack only once, however often you use it.

## Size and speed

A long list is split over several functions of 65,536 numbers, which slab does for you. Measured on Minecraft
26.4: a program of 0.9 MB takes 2 MB in the pack and is copied to the world's storage in 5 milliseconds; for 16 MB
of random numbers it is 46 MB and 64 milliseconds. Reading `rom[i]` takes the same time however long the list is.

* **A list can have 4,194,304 numbers**: 16 MB of words.
* **Text can have 65,535 bytes.** Minecraft saves longer text as an empty string, so slab refuses it.
* **The world saves what is in a global.** With 16 MB that was measured to hold the game for 13 seconds or more
  when the world is closed; with 1 MB it was under a second.
* In a function, `include_words!` copies the whole list each time it runs. Use a `global` for anything that is read often.

## What the compiler checks

* `include_words!` needs a file whose size is a multiple of 4, and `include_str!` needs valid UTF-8.
* Windows line ends (`\r\n`) in text become `\n`, so the pack is the same on every system.
* Minecraft 1.21.1 cannot have a line break in text outside `print`, which includes text from a file.
* A list from a file can be the whole value of a `global` or stand anywhere in a function. It cannot be a `const`, because
  every use of a constant would copy it.
