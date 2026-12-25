//! slab: a programming language that compiles to a Minecraft Java data pack.
//!
//! The compiler frontend never builds command strings itself. It lowers to the
//! typed values in [`datapack`] and lets that module render, validate and write them.

pub mod build_command;
pub mod codegen;
pub mod command_text;
pub mod commands;
pub mod compile;
pub mod cost;
pub mod datapack;
pub mod diag;
pub mod ir;
pub mod expand;
pub mod flow;
pub mod fmt;
pub mod gamedata;
pub mod ids;
pub mod includes;
pub mod lint;
pub mod lower;
pub mod manifest;
pub mod mods;
pub mod optimize;
pub mod project;
pub mod sema;
pub mod testrun;
pub mod stdlib;
pub mod stdref;
pub mod syntax;
pub mod unzip;
pub mod versions;
