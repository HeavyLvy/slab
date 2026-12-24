# Selectors and macros of your own

Selectors and macros let you give a name to something you write often. They are **pasted in when your
program is compiled**, so using them costs no commands at all: the result is exactly what you would have
written by hand.

## Named selectors

```slab
import std::*;
import game::*;

selector guards = @e[tag=guard];
selector close_guards(radius) = @e[tag=guard, distance=..$radius];

#[load]
fn muster() {
    as guards { tag::add(@s, "mustered"); }          // as @e[tag=guard]
    kill(close_guards(10));                           // kill @e[tag=guard, distance=..10]
    for g in close_guards(3 * 2) {                    // the argument may be any int expression
        print("a guard is near");
    }
}
```

A `selector` is written like a variable that holds a selector, and it works everywhere a selector does:
`as`/`at`/`be`, `for`, the target of `kill`, `tp`, `tag::add`, `exists`, and so on. A selector can take
parameters, which you write in its options as `$name` (or `${expression}`), just as you can write `$name` in
a selector anywhere else. They are filled in with the arguments of the use.

* A **number or a plain word** as an argument (`close_guards(10)`, `with_tag("boss")`) is written straight into
  the selector. Any other expression (`close_guards(n * 2)`) is worked out when the command runs, like a
  selector variable always was.
* **No two names alike.** A selector or a macro has its own name: a variable, a function, a constant or anything else
  in the same module may not be called the same, and neither may the parameters of a selector or macro or the
  variables inside a macro's body. The compiler says so, rather than quietly choosing one.
* A selector item is one selector: to combine two, write them out.

## Macros

A macro is a piece of code with holes. `name!(arguments);` pastes the body in, with the arguments in place of
the parameters:

```slab
import std::*;
import game::*;

macro bless(who, seconds) {
    effect::give(who, "minecraft:speed", seconds);
    tag::add(who, "blessed");
}

#[load]
fn boot() {
    bless!(@p, 10);          // effect::give(@p, "minecraft:speed", 10); tag::add(@p, "blessed");
}
```

The rules are simple, and a little different from a function:

* **An argument is pasted, not evaluated once.** If a parameter is used twice in the body, the argument is
  written twice. Put an expensive expression in a variable first.
* **The parameters have no types.** They can be anything: a selector (`@s`), a number, a name of a variable
  that the macro assigns, a string. The pasted code is checked as if you had written it there, so a mistake
  is reported **on the line of the call**.
* **The body is a block of its own.** A `let` inside it does not exist after the call. Since no two names may be
  alike, a variable in the body that has the name of a variable you can already see at the call is an error at
  the call: give the macro's variables unusual names.
* **A macro is statements**, not a value. It cannot be used inside an expression. (`include_words!("file")` and its
  relatives look alike and are values; they are [part of the language](files.md).)
* A macro may use other macros and selectors (but not itself: a macro that calls itself is an error).

Macros are good for repeating *shapes*: the same three commands for different targets, a loop over a selector,
an update of a variable. For anything that needs a value back, or that is long, use a `fn`.

## Sharing them between files

Mark them `pub` and import them by name, like functions:

```slab
// util.slab
import std::*;
import game::*;

pub selector near(radius) = @e[distance=..$radius];

macro log_it(what) {
    print(f"-> {what}");
}

pub macro heal(target, amount) {
    effect::give(target, "minecraft:regeneration", amount);
    log_it!(amount);                // log_it is private to util, and still works from heal
}
```

```text
// main.slab
import util::{near, heal};          // or: import util::*;
```

A macro pasted into another file still finds the macros and selectors it was written with, so a `pub` macro
can use private helpers. Names of anything else (variables, functions) in the body mean what they mean where
the macro is **used**.

## What the compiler says

Everything pasted in is reported at the use. If `heal!(@s)` gives too few arguments, the error is on that
line (`macro heal! takes 2 arguments, but 1 was given`), and a mistake inside the macro's body (a wrong type,
a command the checker rejects) is shown on the line of the call that pasted it.
