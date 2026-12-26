# HIR -> IR translation (`src/codegen.rs`)

After checking, `codegen::generate` turns the typed HIR into the IR (`docs/lang/ir.md`), which `lower.rs` turns into commands. Everything here has already been type checked; it only chooses how constructs map onto the runtime model. Errors from this phase are *backend limits* (valid slab the backend cannot express yet), reported with source positions.

## Runtime representation

| slab | IR kind | lives in |
|---|---|---|
| `int`, `bool` | `Int`, `Bool` | scoreboard (objective = namespace) |
| `str`, `list<T>`, structs | `Data` | command storage `<ns>:vars` / `<ns>:globals` |
| `objective[holder]` | `PlayerScore` / `SetScore` | a real scoreboard objective |

An `int` stored *inside* a list or struct is an int tag, so values are converted at every storage boundary (`ToData` when storing, `ToInt` when reading). A struct is a compound keyed by field name; `p.x` is the path `p.x`.

## Translations

* **Names**: `[a-z0-9_]` only; module `maps::arena` + function `start` -> `maps__arena__start`; locals keep their name, shadowed or colliding ones get `_2`, `_3` (`docs/lang/modules.md`).
* **`break` / `continue`**: the IR has neither. A loop that uses them gets flag variables (`brk`, `cont`). `break` sets `brk` and every statement after one that may jump, in its block, is wrapped in `if brk == 0 && cont == 0`. `continue`'s flag is cleared at the top of each iteration, and a `for` counter's increment sits outside the guard so `continue` still advances.
* **`while`**: `while c { body }`. If `c` needs statements (a temporary), `c` is recomputed into a flag at the end of each iteration; if the loop also uses `break`, the condition is evaluated *inside* the body so a call in it is not re-run after a break. `loop` is `while true`.
* **`for i in a..b`**: `let i = a; let end = b; while i < end { body; i += 1 }` (`b` is evaluated once; `..=` uses `<=`).
* **`for x in list`**: a copy of the list is consumed from the front (`x = tmp[0]; remove tmp[0]`), because indexing with a variable would need macros.
* **List/struct literals**: constant ones become one NBT literal; otherwise a temporary is built with `Append`/`SetField` before the statement that uses it.
* **Lists from files** (`Nbt::Ints`): up to 1,024 numbers are a literal `[..]` where they are used. A longer one gets functions of its own, `_data/<n>_<piece>` with 65,536 numbers each, once per file: each sets `<ns>:macro ints` to an int array, and the user appends `ints[]` to the list. The int array halves the size of the loaded pack compared with a list literal; appending its elements gives an ordinary list of ints. A global gets a function `_data/<global>` that does this, called by `_init` when the global is unset.
* **Context blocks**: `as @a at @s { .. }` -> `execute as @a at @s run function <block>`; the body is its own function. `return`, `break` and `continue` cannot cross it (checked earlier).
* **`#[every(N)]`**: a counter global `<fn>__every` plus a tick function `<fn>__every_tick` that increments it and calls the function when it reaches `N`, then resets it. `#[every(1)]` is just `#[tick]`.
* **Builtins** become typed `datapack::Command`s: `say`, `kill`, `tag::*`, `effect::give` (ticks are rounded up to whole seconds), `effect::clear`, `tp`, `setblock`, `summon`. `print` is `tellraw @a`. `exists(sel)` / `tag::has` become `execute if entity`.
* **Cleanup** (`docs/lang/memory.md`): `summon` tags the entity `<ns>.owned`, `tag::add` names are remembered, and both feed `_uninstall`.
* **Globals** are initialised once (`_init` only sets one that is unset), so `/reload` keeps their value.

## Variables inside commands: macros

A command argument that is only known at run time cannot be written into the command text. Minecraft's mechanism is the **macro function**: a function with `$` lines, called with `function <f> with storage <id>`, which substitutes `$(key)` from that storage. slab uses it implicitly, so the programmer never writes `$`:

| slab | becomes |
|---|---|
| `tp(@s, x, 64, z)`, `setblock(x, y, z, ..)`, `summon(id, x, y, z)` | a coordinate that is not a literal is a `Hole` in the typed command |
| `effect::give(@s, "speed", secs * 20, level)` | duration (ticks, rounded up to seconds) and amplifier may be holes |
| `positioned x 64 z { .. }`, `facing`, `rotated` | the whole `execute` command is the macro line |
| `xs[i]`, `xs[i] = v`, `xs[i] += 1`, `ps[j].a += 10` | `ReadAt` / `WriteAt` with a hole in the NBT path (`xs[$(h0)]`); `xs[-1]` works too |

Mechanism (`codegen.rs` collects `Holes`, `lower.rs::call_macro` emits):

1. each hole gets a key `h0`, `h1`, ... and the expression that supplies it (bound to a temporary unless it is a literal or variable, since a compound assignment reads and writes the same index);
2. the command, containing `$(h0)` etc., becomes the only line of a helper function `<fn>/m<N>` (rendered with the `$` prefix because the text contains a placeholder);
3. all argument expressions are evaluated **first** (they may call functions that use the scratch storage themselves), then stored in `<ns>:macro` (`execute store result storage <ns>:macro h0 int 1 run scoreboard players get ..`);
4. `function <ns>:<fn>/m<N> with storage <ns>:macro`;
5. the keys are removed again, so nothing is left in `<ns>:macro`.

Constant arguments never use this: `tp(@s, 1, 64, 2)` is the plain command `teleport @s 1 64 2`. A macro call costs about `2n + 3` commands for `n` variables. Values are int tags, which substitute as plain decimals (including negatives). A hole's range can only be checked at run time: an out-of-range duration or a bad index makes that one command fail silently.

## Equality of stored values

`a == b` on `str`, `list`, structs (anything stored in command storage) relies on `data modify <path> set from <other>` **failing when it changes nothing**: the left value is copied to a scratch temporary, then `execute store success score X run data modify <scratch> set from <b>` (or `set value <literal>`) leaves `X = 1` exactly when the two differ; `==` tests `unless X matches 1`, `!=` tests `if`. Three commands plus the temporary's removal, and an owned temporary on the left is used up instead of copied. Two literals are compared by the compiler. **A stored string against a literal** is a single test with no scratch copy: `execute if data storage <ns>:vars {boot:{v_a:"x"}}` (`unless` for `!=`). A string in a compound pattern must match exactly; a list would match as a *subset*, so lists and structs always use the copy method, and so does a string whose place has a list index (`names[1]`) or is an owned temporary. Compound key order does not matter, list order does, and tags of different types differ (int `1` and byte `1b`), all verified on 26.3 (`docs/mc/05-verified-by-slab.md`). `Entity` against a selector goes through `ToEntity` (`_ensure_id`) and an ordinary score comparison.

## Selector variables

A selector with `$name` / `${expr}` options (`docs/lang/semantics.md`, "Selectors") carries its expressions in the HIR (`ExprKind::Selector(sel, holes)`; `Hole(k)` of the selector is `holes[k]`). Wherever codegen turns a selector into part of a command (`target`, `holder`, the `ToEntity` handle), `fill_selector` allocates real holes in that command (a string through `hole_str`, an int through `hole_ir`) and renumbers the selector's own holes with `Selector::remap_holes`. The typed values are `SelectorArg::Dynamic { key, negated, value: Vec<ArgPart> }` (literal text and holes; `name` is rendered quoted) and `SelectorArg::DynScores`. The command becomes an ordinary macro call: `$execute as @e[tag=$(h0),distance=..$(h1)] run function ...`. A selector without variables is unchanged. `Expr::EntityOf` carries the hole arguments too, so `let e: Entity = @e[tag=$t, limit=1]` works.

## String values

`str` values can be used where a command takes text. Which arguments take a run-time string: `say`, `tag::add`/`tag::remove` (tag name), `effect::give` (effect id), `setblock` (block id), `summon` (entity type). A literal (or a join of literals, folded by the checker) is validated at compile time and rendered into the command as before; anything else becomes a macro hole (`Arg::Hole`, `$(hN)`) whose value is the string stored in `<ns>:macro`. Not yet: selector parts (`tag=` in `@e[..]`), `tag::has`, score-holder names, `pts["name"]`: those still need compile-time text.

`a + b` and `s += x` on strings, and f-strings used as values, become `ir::Expr::Concat(parts)`. The lowering builds the string with one macro: `$data modify storage <ns>:vars <tmp> set value "lit$(h0)lit$(h1)"` (`ModifySource::Template`). A literal part is escaped (`"`, `\`, `$`, control characters); an `int`/`bool`/`entity` part is substituted as its number (`true` is `1`, an entity is its id); a `list` or `struct` part is a compile error. Adjacent literals are merged, nested joins flattened, and an all-literal join is a plain string literal.

**Injection caveat:** macro values are pasted into the command text. A *string value* containing `"` or `\` breaks the one `Concat` command it is joined in (the line fails to parse and, being a macro, fails silently, leaving the target unchanged), and a run-time id or tag that is not valid for its place makes that one command fail (the builtin returns `false`). Nothing outside that command is affected. `print(f"...")` keeps using `tellraw` components, which have no such restriction. Tags added with a run-time name are not recorded for `_uninstall`.

## Entity handles

An `entity` is an `int` in the IR. A single-entity selector becomes `Expr::EntityOf(selector)` (runs `_ensure_id` as that entity and reads `#new_id`), `summon(..)` as a value becomes `Expr::NewEntity` (`execute [positioned ..] summon <type> run function <ns>:_new_entity`), and a handle used as a target becomes `Selector::entity_id(<ns>_id, hole)` with its value as a macro hole (`@e[scores={<ns>_id=$(h0)},limit=1]`), so any command, `execute` clause or score holder can address it. Details and lifetime: `docs/lang/entities.md`.

## Command results

A world-acting builtin used as a value becomes `ir::Expr::CommandSuccess`: `set tmp 0; execute store success score tmp run <command>` (cleared first because `store` writes nothing if the chain ends early). With run-time values the macro helper is `$return run <command>` so the command's own success flows out of the function call, and the call is wrapped in the same `execute store success`. As a statement the result is not computed: the command is emitted unchanged.

## F-strings

`print(f"{name} has {n} points")` is one `tellraw @a {text:"",extra:[...]}`: literal text, a `{score:{name,objective}}` component for each number and an `{nbt,storage}` component for each string, list or struct. Components are read when the message is sent, so there is no escaping problem and no macro. Booleans print as 0/1. All temporaries stay alive until the `tellraw` is emitted.

### Lists, slices, numbers

`push`, `insert` and `extend` are one `data modify`, `pop` and `remove` one `data remove`; a variable index makes it a macro. When the element taken out is used, it is first copied into the payload of a `None`, and only if that worked does the value become `Some` and the element go.

`data modify .. set string <from> <start> <end>` fails when the range does not fit in the text, and also when the result is the empty string. So a slice starts as `""`, the command runs as written, and when it failed the range is made to fit and the command runs again. That second part is left out where a failure can only mean "nothing there": `s[a..]`, `s[a..a + 1]` and `s[a..-b]` with constants. `parse_int` lets the game read the text as the value of a score (`scoreboard players set #slab.parse <ns> $(h0)`), which accepts nothing but a 32-bit number. `random` is `random value a..b`; the game refuses a range of one number, which is why a computed range has a fallback.

## Backend limits (reported as errors)

| Limit | Why |
|---|---|
| a score holder must be a selector or string literal (`pts[name]` with a variable `name`) | strings are not substituted into commands |
| selector parts other than the options listed in "Selector variables", score-holder names chosen at run time | commands need those at compile time (or a bigger macro design) |
| a loop runs at most ~21,000 iterations per tick, and far fewer when the body is more than a few commands (a body that calls library functions can cost hundreds) | `max_command_sequence_length` = 65536 commands; the game stops the whole call chain without any message (docs/mc/05-verified-by-slab.md) |
| no floats | `/compute` is not used yet |

### Raising the limit

`[build] command-limit = N` (or `--command-limit N`) makes codegen add `_limit_setup`, first in the load tag: it remembers the current value of `max_command_sequence_length` once (`execute store result ... run gamerule ...`) and sets N. Every `#[load]` function then runs as its own entry of the load tag after it (`ir::Program::load_in_own_chains`), because the game reads the limit when a chain starts (verified: a rule changed in the middle of a chain does not apply to that chain, `docs/mc/05-verified-by-slab.md`). `_uninstall` calls `_limit_restore`, a macro function that sets the rule back to the remembered value. The static warning uses N as its limit.

### Warning before the limit is hit

`cargo`-style `slab build` estimates every entry point statically (`src/cost.rs`) and warns when it surely runs more than 65,536 commands in one tick: ``warning: `load` runs about 133,217 commands in one tick ...`` with a hint naming the heaviest loop, its length and the cost of one trip. It reads the finished data pack: every line counts one, a line that calls a function adds that function's cost, and a loop (a function that calls itself) multiplies one trip by its length. The front end knows the length for `for i in A..B` with numbers at both ends, and for `while i < N { ..; i += k; }` where `i` is set to a number just before and changed only by that one statement, `N` is a number or a global that no statement assigns, and the body has no `break`, `continue` or `return` (`codegen.rs`, `while_trips`); a loop it cannot measure counts as one trip. Calls under an `if`/`unless` are left out of the number, because which branch runs is unknown; so the number is an estimate of what always runs, and code whose work is all inside branches can go unnoticed (`cost::Estimate::high` has the other bound; with exclusive branches of an `if`/`else` and of early-return chains counted once). A function that returns early still has its later lines counted, which made the estimate about a third too high for one ring example (360 against 273 commands per trip, measured), so the warning only fires above 125% of the limit. Tests: `src/compile.rs` (`an_entry_point_that_surely_runs_too_many_commands_is_warned_about`).

### Telling when the limit was hit

Because the game stops silently, every user entry point (`#[load]`, `#[tick]`, `#[every]`) is generated as a wrapper: `scoreboard players set #g.<fn>__cut <ns> 1`, the real body (copied in place by [inlining](#inlining), or `function <ns>:<fn>__run` when it cannot be), then `... 0`. A body that ran into the limit never reaches the last line, so its flag stays 1. A generated tick function `_watchdog` checks the flags (one command per entry point per tick); when one is still 1 it clears it, adds one to `_cutoffs`, and tells the players ``slab: `fn` was cut off ...``. The cost is about four commands per entry point per run. A pack with no entry points has no watchdog. Tests: `src/compile.rs` and the e2e function `overrun`, which loops 100,000 times once on purpose.

## Inlining

Calling a function costs more than its `function` command: the game sets up a new frame for it, and the arguments are copied into the callee's score holders or storage first. So the compiler copies a function's body into its callers instead (`src/optimize.rs`, a pass over the IR between code generation and lowering) when:

* the function is **small**: at most 8 commands, counting its branches and macro functions, or
* it is **called from one place**, which never makes the pack bigger.

`optimize = "none"` under `[build]` in `Slab.toml`, or `--optimize none`, turns it off. The output is then the same as before inlining existed.

How a copy works:

* The copy is a block that the lowering writes in place, so its stored locals are removed at its end, as they were when the function returned.
* The copied locals get new names (`#<caller>.v_<function>__<name>`), so two copies never share a variable.
* A parameter whose argument is a number or a variable of the caller, and that the function never assigns, is replaced by that argument: nothing is copied for it, and `add(1, 2)` becomes the number `3`.

Never copied:

* a function that calls itself, directly or through others: its copy would hold the call again;
* a `task fn` and a `#[test]`, which run over several ticks;
* a function with a `return` before its end, or an `unwrap()` that can fail there. In the game `return` ends the whole function it is in, so the copy would end the caller too.

A function whose every call was copied is left out of the pack, unless the game runs it by name: an entry point (`#[load]`, `#[tick]`, `#[every]`), a `pub` function without parameters, which a player can run with `/function`, or a function that a raw command of the pack, or a pack of `include-pack`, names (`/execute as @e run function my_pack:open`, `/schedule function ..`, a function tag), because the game runs those by name too.

`#[inline]` copies a function into every caller whatever its size. On a function that cannot be copied it is an error that says why. `#[inline(never)]` keeps every call a call.

The limit of 8 commands was chosen by measuring slab-lua and slab-linux with `cargo run --example costs`. It gives most of the gain on their hot functions: slab-linux's `cpu::step` costs at most 343 commands instead of 362, where a limit of 16 gives 339. It keeps the packs about the same size: slab-linux's has 5,235 commands instead of 5,254, slab-lua's 8,354 instead of 7,755, where a limit of 16 gives 9,384. Larger limits are for `optimize = "max"` ([plan](plan-optimize.md)).

## Missed optimisations (known, correct but not minimal)

* storing an int into a field takes two commands (convert to a temporary tag, then copy) instead of one `execute store result storage <field>`;
* every `if` branch is a separate function, even for a single command;
* arguments of recursive calls are copied through temporaries.
