# Plan: stop needing `run_command`

Status: **steps 1 and 2 are done** (slab-lua went from 97 calls to 54, and runs 4 to 14% faster). The other steps are not started.

Since then slab has [`/command`](commands.md), and slab-lua writes 51 of its 54 commands that way: 3 `run_command` calls are left. But 49 of those `/commands` still name slab's own storage (`lua:globals state__x.s`), and renaming a variable still breaks them. Those are what this plan counts now: they go away with decimals, maps and strings with quotes.

slab-lua (https://github.com/HeavyLvy/slab-lua) is the largest slab program so far, and it calls `run_command` 97 times. Most of those calls do ordinary things (remove the last item of a list, cut a string, add two decimals) by reaching into slab's own storage by name, such as `lua:globals state__stk[-1]`. The compiler cannot check them, and renaming a variable breaks them silently.

## Goal

`run_command` is for Minecraft commands slab does not model yet, never for slab's own variables. slab-lua is the measure: 97 calls now, 6 at the end.

| Group | Calls | Fixed by |
|---|---|---|
| Lists: remove, insert, extend, push into a nested list | 30 | step 1 |
| Strings: slices, text to int | 8 | step 1 |
| Random numbers | 2 | step 1 |
| Decimals | 22 | step 3 |
| Lookups by key or field | 19 | step 5 |
| Clickable text, title, dialog | 7 | step 6 |
| slab can already do it (`push`, `tag::add`, `tag::remove`) | 3 | porting slab-lua |
| Rightly raw: the player's own command, and tests that imitate outside input | 6 | stays |

Steps 2, 4 and 7 remove no calls. They fix the other problems the interpreter ran into.

## Step 1: lists, strings, random (done)

```slab
let top = stack.pop();              // Option<T>
stack.pop();                        // result unused: one plain `data remove`
queue.remove(0);
args.insert(0, value);
all.extend(more);
protos[i].caps.push(slot);          // was an error when `i` is a variable

let first = text[0..1];
let rest = text[1..];
let n = "42".parse_int();           // Option<int>
let roll = random(1..=6);
```

* An index known at build time needs no macro. A variable index does, as `xs[i]` does today.
* A slice past the end is cut short. The raw command fails there and leaves the old value, which caused bugs in slab-lua.
* **New warning:** a `run_command` that names the pack's own storage. It shows what is still missing.

## Step 2: `match` and `&&` / `||` (done)

* **Constants work as patterns.** Today `OP_ADD => ..` declares a new variable that matches everything, and it builds with only warnings.
* **Large matches on `int` jump** in groups of 8 instead of trying the arms one by one. Halving was the first idea; measured, it was no faster than a plain row of 48 tests, because entering a function costs more than a few failed tests.
* **Branches clean up after themselves.** Not planned: the measurements showed that every function removed the temporaries of all its branches, also the ones that did not run. This gave the whole speedup.
* **`&&` and `||` stop early**, so calls are allowed in them.
* **`slab check` reports what `slab build` rejects.** Today a call inside `&&`, or a `push` to `xs[i].ys`, passes `check` and fails `build`.

## Step 3: `float`

Already decided in `CLAUDE.md`, "Planned features". `(a + 2.5) * 3.0` becomes one `compute` command; that nesting was checked on a real server for this plan. Adds `floor`, `ceil`, `sqrt`, `sin`, `cos`, `parse_float` and comparisons.

`compute` into an unchanged target counts as failed, so the target must be cleared first when the result is checked.

## Step 4: strings with quotes

A `"` or `\` inside a string breaks the command it is joined into, silently. **The solution is not known yet**, so this starts with an experiment. Candidates: escape in the standard library (what slab-lua does, slow), or track which strings may contain quotes and escape only those. It comes before maps and text because both put strings into commands.

## Step 5: `map<K, V>`

```slab
let mut points: map<str, int> = {};
points["steve"] = 5;
let p = points.get("steve");        // Option<int>
for name, score in points { .. }
```

Two ways to store it, to be measured before choosing:

| | Compound `{steve:5}` | List `[{k:"steve",v:5}]` |
|---|---|---|
| Keys | text only | any type |
| Looping over keys | needs a second list | works, in order of adding |
| Tested | on a server, for this plan | in slab-lua |

Three of the 19 lookups search a list by a field and want the *last* match (the innermost Lua variable). A map does not do that, so lists also get a search, for example `vars.find_last(n: name)`.

## Step 6: text and dialogs

```slab
tell(@s, text("[stop]").color("red").on_click(stop));
actionbar(@s, "Saved");
```

`on_click` takes a slab function, so the compiler checks that it exists. Dialogs (text box, buttons) follow the same style and need their own design.

## Step 7: functions that can pause

Let a `task fn` call another `task fn` and wait for it, recursion included. The parser of slab-lua had to be written as a stack of 40 states without this. It also needs a budget that counts the work actually done: today every loop trip is charged for its most expensive path.

This is the largest step and changes how tasks compile, so it gets its own design document and an experiment first.

## How each step is finished

1. Checks in `examples/projects/e2e`, passing on a real 26.3 server, plus the docs.
2. slab-lua ported to the new feature, with its 27 tests still passing.
3. The number of `run_command` calls and the interpreter's speed, before and after.

Each step is one pull request. Steps 1 and 2 together would make a good 0.3 release.
