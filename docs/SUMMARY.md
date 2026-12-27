# Summary

[Introduction](introduction.md)

# Guide

- [Getting started](guide/getting-started.md)
- [The language](guide/language.md)
- [Structs, enums and match](guide/data.md)
- [Talking to Minecraft](guide/minecraft.md)
- [Selectors and macros of your own](guide/reuse.md)
- [Files in the pack](guide/files.md)
- [Packs made by other programs](guide/build-commands.md)
- [Using another slab project](guide/dependencies.md)
- [Testing in a real server](guide/testing.md)
- [Measuring real use](guide/bench.md)
- [Going deeper]()
  - [Projects and modules](lang/modules.md)
  - [Enums, Option and Result](lang/enums.md)
  - [Entities in depth](lang/entities.md)
  - [Numbers with decimals](lang/doubles.md)
  - [Tasks: loops that take many ticks](lang/tasks.md)
  - [The standard library](lang/stdlib.md)
  - [Several Minecraft versions](lang/versions.md)
  - [Ids are checked](lang/ids.md)
  - [Commands in slab](lang/commands.md)

# Reference

- [The command line](reference/cli.md)
- [Slab.toml](reference/slab-toml.md)
- [Style and naming](reference/style.md)
- [Standard library reference](reference/std.md)
- [Grammar](lang/syntax.md)
- [Rules of the language](lang/semantics.md)

# Compiler internals

- [What code compiles to](lang/compiled-output.md)
- [Code generation](lang/codegen.md)
- [The intermediate representation](lang/ir.md)
- [Memory and cleanup](lang/memory.md)
- [Roadmap](roadmap.md)
- [Plan: versions, checked commands, faster branches](lang/plan-versions.md)
- [Plan: faster packs (inlining, slab bench, PGO)](lang/plan-optimize.md)
- [Plan: dependencies and build commands](lang/plan-packages.md)
- [Plan: Rust crates for tools that make packs](lang/plan-crates.md)
- [Plan: bit operators and u32](lang/plan-bits-u32.md)

# Minecraft notes

- [About these notes](mc/README.md)
- [What changed since 1.21.4](mc/00-version-deltas-1.21.4-to-26.3.md)
- [Data pack structure](mc/01-datapack-structure.md)
- [Core commands](mc/02-commands-core.md)
- [World and entity commands](mc/03-commands-world-entity.md)
- [Data formats](mc/04-data-formats.md)
- [Verified by running slab](mc/05-verified-by-slab.md)
