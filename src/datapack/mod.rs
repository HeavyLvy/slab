//! Data pack generation for Minecraft Java ([`TARGETS`] lists the versions).
//!
//! This module is the only place that turns program structure into game syntax. The compiler
//! lowers to the typed values here ([`Command`], [`Function`], [`DataPack`]) and never
//! formats command text itself. Reference docs: docs/mc/.

mod args;
mod command;
mod dialect;
mod error;
mod function;
mod include;
mod json;
mod names;
mod nbt;
mod pack;
mod target;
mod text;
mod zip;

pub use args::*;
pub use command::*;
pub use dialect::{WriteFor, write_for};
pub use error::{Check, Error, Result};
pub use function::{Function, Line};
pub use include::IncludedPack;
pub use json::Json;
pub use names::{HolderName, Hole, IdOrTag, Objective, ResourceLocation, Word, holder, rl, word};
pub use nbt::{Compound, Nbt, NbtPath, PathNode};
pub use target::{TARGETS, Target, Version, names as target_names};
pub use pack::{BuildError, DataPack, Diagnostic, PACK_FORMAT, Tag, TagEntry};
pub use text::{ClickEvent, Color, Content, HoverEvent, Style, Text};
#[cfg(test)]
pub(crate) use zip::write_zip as zip_bytes;
