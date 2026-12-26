# Plan: bit operators and `u32`

Status: **planned, not started** (for slab 0.5). See the [roadmap](../roadmap.md).

Minecraft has no bit operations and no unsigned numbers. What it has: scores are 32-bit signed
numbers, `+ - *` wrap around on overflow, and `/` and `%` round down (toward minus infinity, not
toward zero), so `%` of a power of two is never negative. Almost everything below follows from
those three facts. slab-linux today writes AND, OR and XOR as one `/compute` formula of 165 to 173
parts (`src/bits.slab`, made by `tools/make_bits.py`), and fixes signs by hand where it needs
unsigned numbers.

## What it costs

Commands per operation, beyond the operation itself.

### `u32`

The same 32 bits as an `int`; only some operations read them differently.

| Operation | Cost | How |
|---|---|---|
| `+ - *`, `==`, `!=` | free | the same bits come out |
| `< <= > >=` | +2 | add -2^31 to both sides (flips the top bit), then compare signed; with a constant side, the constant is flipped when compiling |
| `/ %`, both under 2^31 | +2 checks | the signed operation is right |
| `/ %`, a side of 2^31 or more | about 10 to 15 | halve without the sign, divide, double, correct once; a divisor that large gives 0 or 1 |
| as text | a few | split in two halves to print, since a score shows it as negative |

Division by zero needs a rule slab picks: RISC-V says the result is all ones and the remainder is the
dividend.

### Bit operators

| Operation | Cost | How |
|---|---|---|
| `x << 5` | 1 | `*= 32`; wrapping keeps the right bits |
| `x >> 5` on `int` | 1 | `/= 32`; rounding down makes it the arithmetic shift |
| `x >> 5` on `u32` | about 3 | the arithmetic shift, then add the top bits back when `x` was negative |
| shift by a variable | about 3 to 5 | look up 2^n, then multiply or divide |
| `x & 0xFF` (mask of low bits) | 1 | `%= 256`, right for negatives too |
| `(x >> 7) & 31` (a field) | 2 | divide, then `%` |
| `!x` | 2 | `-x - 1` |
| `a \| b` where no bit is in both | 1 | `+` |
| `a & b`, `a \| b`, `a ^ b`, both variables | expensive | below |

Two variables have three ways, and `slab bench` picks per version:

1. **Bit by bit**: 32 rounds of `% 2` and `/ 2`, about 150 to 200 commands. Every version, 1.21.1 too.
2. **Tables**: cut both into 4-bit pieces, look each pair up in a 16 by 16 table, put them back
   together. An estimate of 40 to 60 commands, not measured.
3. **One `/compute`** with the formula of `make_bits.py` (square roots of 1 modulo 40 multiply the
   way XOR adds). One command, only on 26.3 and 26.4.

A CPU mostly needs the cheap forms: decoding instructions is fields and masks, and immediate shifts
are constants. Only register-to-register `AND`, `OR`, `XOR` and shifts by a register need the
expensive form.

## Language

* `&`, `|`, `^`, `<<`, `>>` and `!` on `int` and `u32`, with Rust's precedence. `>>` is arithmetic on
  `int` and logical on `u32`, as in Rust. Shift amounts are taken modulo 32, as RISC-V does.
* `u32` literals and `as` between `int` and `u32` (the same bits, no check).
* Constants fold: `0xFF & 0x0F` is `15` when compiling.

## Steps

1. **The cheap forms**: `<<`, `>>`, masks, fields and `!` with a constant side, and folding.
2. **Two variables**: the three ways above, each tested against the same table of inputs on every
   version, measured with `slab bench`; the fastest per version is used.
3. **`u32`**: the type, compares, division, text.
4. **slab-linux**: `src/bits.slab` and the hand-written sign fixes go; the game test runs before and
   after, and `slab bench` shows the speed.

## Open questions

* Whether `!` (as in Rust) or `~` (as in C) is bitwise not. slab already has `!` for `bool`; Rust uses
  the same sign for both.
* Whether `int` overflow should stay silent wrapping (it is today) or be checked in test builds.
