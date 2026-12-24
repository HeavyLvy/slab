//! How commands are written for a version. The typed values are the same for every version;
//! what differs is only how some of them look as text (`docs/mc/05-verified-by-slab.md`):
//!
//! | | before 26.1 (1.21.1) | since |
//! |---|---|---|
//! | text components | JSON, `clickEvent` | SNBT, `click_event` |
//! | strings in SNBT | only `\"` and `\\` can be escaped | also `\n`, `\u0024`, .. |
//! | game rules | `maxCommandChainLength` | `minecraft:max_command_sequence_length` |
//!
//! `Display` has no place for a version, so the one being written is set around it:
//! [`write_for`] holds until its guard is dropped. [`DataPack::files`](super::DataPack::files)
//! does this with the pack's own target. Without it, text is written for the newest version.

use std::cell::Cell;
use std::marker::PhantomData;

use super::names::ResourceLocation;
use super::target::Target;

thread_local! {
    static WRITING: Cell<Target> = const { Cell::new(Target::LATEST) };
}

/// Puts the version before it back when dropped. Stays on its thread.
#[must_use = "the version only holds while the guard lives"]
pub struct WriteFor {
    before: Target,
    _thread: PhantomData<*const ()>,
}

/// Commands turned into text while the guard lives are written for `target`.
pub fn write_for(target: Target) -> WriteFor {
    WriteFor { before: WRITING.replace(target), _thread: PhantomData }
}

impl Drop for WriteFor {
    fn drop(&mut self) {
        WRITING.set(self.before);
    }
}

pub(super) fn current() -> Target {
    WRITING.get()
}

/// The game rules slab's own commands use, by their id and by the name they had before 1.21.11.
const GAME_RULES: &[(&str, &str)] = &[
    ("advance_time", "doDaylightCycle"),
    ("advance_weather", "doWeatherCycle"),
    ("max_command_sequence_length", "maxCommandChainLength"),
    ("random_tick_speed", "randomTickSpeed"),
    ("spawn_mobs", "doMobSpawning"),
];

/// The name of a game rule before they had ids; `None` for one that is not in the table.
pub(super) fn old_game_rule(rule: &ResourceLocation) -> Option<&'static str> {
    GAME_RULES.iter().find(|(id, _)| rule.namespace() == "minecraft" && rule.path() == *id).map(|(_, old)| *old)
}
