//! Reads the text of a command the way the game does, and says what is wrong with it.
//!
//! What follows what comes from the game's own command tree ([`gamedata::commands`]), ids and block
//! states from its registries. This file knows how each type of argument is written: coordinates,
//! selectors, NBT, items and so on. Values that are filled in while the game runs are [`Hole`]s:
//! they fit where their type does.
//!
//! `tools/check_commands.py` compares the verdicts with real servers.

pub mod complete;

use std::fmt::Write;

use crate::datapack::Target;
use crate::diag::Span;
use crate::gamedata::{self, Argument, Node};
use crate::ids;
use crate::mods::Others;

/// What a value in a command can be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hole {
    /// A whole number.
    Int,
    /// Text that is one argument, or a part of one.
    Text,
    /// The selector of one entity.
    Entity,
    /// A whole command (`Command`).
    Command,
    /// Text that can be anything, also several arguments: nothing after it is certain.
    Anything,
}

/// One character of the command, or a hole, and where it is in the source.
#[derive(Clone, Copy, Debug)]
struct Unit {
    c: char,
    span: Span,
    hole: Option<(Hole, usize)>,
}

/// Stands for a hole among the characters; it is in no command.
const HOLE: char = '\u{FFFC}';

/// The text of a command with its holes.
#[derive(Clone, Debug, Default)]
pub struct Text {
    units: Vec<Unit>,
}

impl Text {
    /// Adds text whose first byte is at `start` in the source; every character is written as it is.
    pub fn push(&mut self, text: &str, start: u32) {
        for (i, c) in text.char_indices() {
            let at = start as usize + i;
            self.units.push(Unit { c, span: Span::new(at, at + c.len_utf8()), hole: None });
        }
    }

    /// Adds text that is written differently in the source: problems point to all of `span`.
    pub fn push_at(&mut self, text: &str, span: Span) {
        self.units.extend(text.chars().map(|c| Unit { c, span, hole: None }));
    }

    /// Adds a hole; `id` says which one in [`Verdict::names`].
    pub fn push_hole(&mut self, hole: Hole, id: usize, span: Span) {
        self.units.push(Unit { c: HOLE, span, hole: Some((hole, id)) });
    }
}

/// What there is to know besides the text.
pub struct Around<'a> {
    pub target: Target,
    /// Ids of mods and other packs.
    pub others: Others<'a>,
    /// Commands of mods, by their first word: `commands` of `Slab.toml`.
    pub commands: &'a [String],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub span: Span,
    pub message: String,
    pub hint: Option<String>,
}

/// A hole that has to be an id: which one, of which registry, and what to call it.
#[derive(Clone, Debug, PartialEq)]
pub struct Name {
    pub hole: usize,
    pub registry: String,
    pub noun: String,
}

#[derive(Debug, Default)]
pub struct Verdict {
    pub problem: Option<Problem>,
    /// Ids that are not in the files of a mod, which may have them anyway.
    pub doubts: Vec<Problem>,
    pub names: Vec<Name>,
}

/// Reads a command, without a `/` in front.
pub fn check(text: &Text, around: &Around) -> Verdict {
    let mut r = Reader { units: &text.units, pos: 0, around, names: Vec::new(), doubts: Vec::new() };
    let Err(fail) = r.command() else {
        let doubts = r.doubts.into_iter().map(|(at, to, message, hint)| Problem { span: text.units[at].span.to(text.units[to.max(at + 1) - 1].span), message, hint }).collect();
        return Verdict { problem: None, doubts, names: r.names };
    };
    // what comes after text that can be anything is not certain
    let unsure = text.units.iter().take(fail.to.max(fail.at + 1)).any(|u| matches!(u.hole, Some((Hole::Anything, _))));
    if unsure {
        return Verdict::default();
    }
    let last = text.units.last().map_or(Span::default(), |u| u.span);
    let first = text.units.get(fail.at).map_or(Span { start: last.end, end: last.end }, |u| u.span);
    let end = text.units[..fail.to.min(text.units.len())].last().filter(|_| fail.to > fail.at).map_or(first, |u| u.span);
    // the end of the text has no character of its own: point to the last one
    let span = if fail.at >= text.units.len() { last } else { first.to(end) };
    Verdict { problem: Some(Problem { span, message: fail.message, hint: fail.hint }), ..Verdict::default() }
}

/// Why reading stopped, and where: the units `at..to`.
#[derive(Clone, Debug)]
struct Fail {
    at: usize,
    to: usize,
    message: String,
    hint: Option<String>,
    /// Text after a command that could have ended: another way to read it is more likely wrong.
    extra: bool,
}

type R<T = ()> = Result<T, Fail>;

struct Reader<'a> {
    units: &'a [Unit],
    pos: usize,
    around: &'a Around<'a>,
    names: Vec<Name>,
    /// Where, the message and the hint of [`Verdict::doubts`].
    doubts: Vec<(usize, usize, String, Option<String>)>,
}

/// A piece of the text. `text` has [`HOLE`] for each hole in it.
struct Piece {
    text: String,
    at: usize,
}

impl Piece {
    fn has_hole(&self) -> bool {
        self.text.contains(HOLE)
    }
}

const COLORS: &[&str] = &["black", "dark_blue", "dark_green", "dark_aqua", "dark_red", "dark_purple", "gold", "gray", "dark_gray", "blue", "green", "aqua", "red", "light_purple", "yellow", "white"];
const GAMEMODES: &[&str] = &["survival", "creative", "adventure", "spectator"];

/// The words an argument can be, for the types that are one of a few.
fn choices(kind: &str) -> Option<Vec<String>> {
    let words: &[&str] = match kind {
        "bool" => &["true", "false"],
        "operation" => &["=", "+=", "-=", "*=", "/=", "%=", "<", ">", "><"],
        "scoreboard_slot" => return Some(["list", "sidebar", "below_name"].iter().map(|s| (*s).to_owned()).chain(COLORS.iter().map(|c| format!("sidebar.team.{c}"))).collect()),
        "color" | "team_color" => return Some(COLORS.iter().chain(&["reset"]).map(|c| (*c).to_owned()).collect()),
        "gamemode" => GAMEMODES,
        "entity_anchor" => &["eyes", "feet"],
        "heightmap" => &["world_surface", "motion_blocking", "motion_blocking_no_leaves", "ocean_floor"],
        "template_mirror" => &["none", "front_back", "left_right"],
        "template_rotation" => &["none", "clockwise_90", "180", "counterclockwise_90"],
        _ => return None,
    };
    Some(words.iter().map(|w| (*w).to_owned()).collect())
}

/// Where the ids of an argument are.
struct Place {
    registry: String,
    noun: String,
    /// Whether a `#tag` can be there too.
    tags: bool,
    /// Whether the thing itself can be written out as NBT.
    inline: bool,
}

/// The registry of an argument that is an id; `name` is what the command calls it.
fn place_of(a: &Argument, name: &str) -> Option<Place> {
    let place = |registry: &str, noun: &str, tags: bool, inline: bool| Some(Place { registry: registry.to_owned(), noun: noun.to_owned(), tags, inline });
    let of_setting = |tags: bool| a.setting("registry").and_then(|r| place(r, &noun(r), tags, false));
    match a.kind {
        "resource" | "resource_key" => of_setting(false),
        "resource_or_tag" | "resource_or_tag_key" => of_setting(true),
        "dimension" => place("dimension", "dimension", false, false),
        "particle" => place("particle_type", "particle", false, false),
        "block_state" => place("block", "block", false, false),
        "block_predicate" => place("block", "block", true, false),
        "item_stack" => place("item", "item", false, false),
        "item_predicate" => place("item", "item", true, false),
        "item_slot" | "item_slots" | "slot_source" => place("slot", "slot", false, false),
        "resource_location" => match name {
            "sound" => place("sound_event", "sound", false, false),
            "recipe" => place("recipe", "recipe", false, false),
            "advancement" => place("advancement", "advancement", false, false),
            _ => None,
        },
        "loot_table" => place("loot_table", "loot table", false, true),
        "loot_predicate" => place("predicate", "predicate", false, true),
        "loot_modifier" => place("item_modifier", "item modifier", false, true),
        "context_int_provider" => place("context_int_provider", "number provider", false, true),
        "context_float_provider" => place("context_float_provider", "number provider", false, true),
        "dialog" => place("dialog", "dialog", false, true),
        "feature" => place("worldgen/feature", "feature", false, true),
        _ => None,
    }
}

impl Reader<'_> {
    // ------------------------------------------------------------------ characters

    fn peek(&self) -> Option<char> {
        self.units.get(self.pos).map(|u| u.c)
    }

    fn eat(&mut self, c: char) -> bool {
        let yes = self.peek() == Some(c);
        self.pos += usize::from(yes);
        yes
    }

    fn hole(&self) -> Option<Hole> {
        self.units.get(self.pos).and_then(|u| u.hole).map(|(h, _)| h)
    }

    fn at_end(&self) -> bool {
        self.pos >= self.units.len()
    }

    /// Whether an argument can end here.
    fn at_break(&self) -> bool {
        matches!(self.peek(), None | Some(' '))
    }

    fn spaces(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.pos += 1;
        }
    }

    fn take(&mut self, ok: impl Fn(char) -> bool) -> Piece {
        let at = self.pos;
        while self.peek().is_some_and(|c| c == HOLE || ok(c)) {
            self.pos += 1;
        }
        Piece { text: self.units[at..self.pos].iter().map(|u| u.c).collect(), at }
    }

    fn word(&mut self) -> Piece {
        self.take(|c| c != ' ')
    }

    /// The end of the word at `at`, for pointing at all of it.
    fn word_end(&self, at: usize) -> usize {
        let len = self.units[at.min(self.units.len())..].iter().position(|u| matches!(u.c, ' ' | ',' | ']' | '}' | '[' | '{' | '='));
        len.map_or(self.units.len(), |n| at + n.max(1))
    }

    fn fail<T>(&self, at: usize, message: impl Into<String>) -> R<T> {
        Err(Fail { at, to: self.word_end(at), message: message.into(), hint: None, extra: false })
    }

    fn fail_hint<T>(&self, at: usize, message: impl Into<String>, hint: Option<String>) -> R<T> {
        self.fail(at, message).map_err(|f| Fail { hint, ..f })
    }

    // ------------------------------------------------------------------ the command tree

    fn command(&mut self) -> R {
        if self.hole() == Some(Hole::Command) {
            self.pos += 1;
            return if self.at_end() { Ok(()) } else { self.fail(self.pos, "nothing can come after a `Command`: it is a whole command") };
        }
        let start = self.pos;
        let name = self.word();
        if self.around.commands.contains(&name.text) {
            self.pos = self.units.len();
            return Ok(());
        }
        self.pos = start;
        if self.peek() == Some('/') {
            return self.fail(start, "a command has no `/` in front here");
        }
        if name.text.is_empty() {
            return self.fail(start, "expected a command");
        }
        self.nodes(gamedata::commands(), None)
    }

    /// Reads one of `nodes` and what follows it. `before` is the word or argument before them.
    fn nodes(&mut self, nodes: &'static [Node], before: Option<&Node>) -> R {
        let target = self.around.target;
        let here = |n: &&Node| n.versions.has(target);
        let start = self.pos;
        let word = self.word();
        self.pos = start;
        let is_word = |n: &&Node| n.argument.is_none() && n.name == word.text;
        // a word that fits is that word, never an argument
        if let Some(n) = nodes.iter().filter(here).find(is_word) {
            self.pos = start + word.text.chars().count();
            return self.after(n);
        }
        let mut best: Option<Fail> = None;
        for n in nodes.iter().filter(here) {
            let Some(argument) = &n.argument else { continue };
            self.pos = start;
            let (names, doubts) = (self.names.len(), self.doubts.len());
            let read = self.argument(argument, n.name).and_then(|()| if self.at_break() { self.after(n) } else { self.fail(self.pos, format!("unexpected text after the {}", describe(argument))) });
            let Err(fail) = read else { return Ok(()) };
            self.names.truncate(names);
            self.doubts.truncate(doubts);
            // the way that got furthest is most likely the one that was meant
            let far = |f: &Fail| (f.to, !f.extra, f.at);
            if best.as_ref().is_none_or(|b| far(&fail) > far(b)) {
                best = Some(fail);
            }
        }
        let words: Vec<&str> = nodes.iter().filter(here).filter(|n| n.argument.is_none()).map(|n| n.name).collect();
        let near = gamedata::nearest_of(words.iter().copied(), &word.text);
        if let Some(fail) = best
            && (fail.at > start || near.is_none())
        {
            return Err(fail);
        }
        self.pos = start;
        if let Some(n) = nodes.iter().find(is_word) {
            let (when, needs) = ids::when(&n.versions.list());
            let what = before.map_or_else(|| format!("the command `{}`", n.name), |b| format!("`{}` after `{}`", n.name, b.name));
            return self.fail_hint(start, format!("{what} is only there {when}"), Some(format!("put the command in a block for the versions that have it: `#[minecraft({needs})] {{ .. }}`")));
        }
        if word.has_hole() && before.is_none() {
            return self.fail(start, "the name of a command cannot be a value");
        }
        let hint = near.map(|n| format!("did you mean `{n}`?"));
        match before {
            None => {
                let hint = hint.or_else(|| Some(format!("if a mod has it, say so in Slab.toml under `[project]`: `commands = [\"{}\"]`", word.text)));
                self.fail_hint(start, format!("there is no command `{}` that a function can use", word.text), hint)
            }
            Some(b) if words.is_empty() => self.fail(start, format!("nothing can come after `{}` here", b.name)),
            Some(_) => self.fail_hint(start, format!("expected {}", list(&words)), hint),
        }
    }

    fn after(&mut self, n: &'static Node) -> R {
        if self.at_end() {
            return if n.end { Ok(()) } else { self.fail(self.pos, format!("the command is not complete: expected {}", next(n, self.around.target))) };
        }
        let space = self.pos;
        self.pos += 1;
        if self.at_end() && n.end {
            // a space at the end does no harm
            return Ok(());
        }
        if self.at_break() {
            return if self.at_end() { self.fail(space, format!("the command is not complete: expected {}", next(n, self.around.target))) } else { self.fail(self.pos, "one space too many: the game wants exactly one") };
        }
        match n.goto {
            Some("") => self.command(),
            Some(name) => self.nodes(gamedata::command(name).map_or(&[], |c| &c.children), Some(n)),
            None if n.children.is_empty() => {
                let to = self.units.len();
                self.fail(self.pos, "the command is already complete before this").map_err(|f| Fail { to, extra: true, ..f })
            }
            None => self.nodes(&n.children, Some(n)),
        }
    }

    // ------------------------------------------------------------------ arguments

    fn argument(&mut self, a: &Argument, name: &str) -> R {
        // a selector or a text can be any argument that is one word; the type of the value has
        // been checked, and what it says is only known in game
        match self.hole() {
            Some(Hole::Command) => return self.fail(self.pos, "a `Command` can only be where a command starts, as after `run`"),
            Some(Hole::Entity) if !matches!(a.kind, "entity" | "score_holder" | "game_profile" | "message" | "greedy_string") => {
                return self.fail(self.pos, format!("expected {}, found an entity", describe_a(a)));
            }
            _ => {}
        }
        if matches!(a.kind, "color" | "team_color") && self.around.target.format.0 < 107 {
            // 1.21.1 and 26.1 do not mind capitals
            let start = self.pos;
            if COLORS.contains(&self.word().text.to_ascii_lowercase().as_str()) {
                return Ok(());
            }
            self.pos = start;
        }
        if let Some(words) = choices(a.kind) {
            return self.one_of(&words.iter().map(String::as_str).collect::<Vec<_>>(), &describe_a(a));
        }
        match a.kind {
            "integer" => self.integer(a),
            "double" | "float" => self.decimal(a),
            "time" => self.time(a),
            "word" | "objective" | "team" => {
                let p = self.take(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-'));
                if p.text.is_empty() { self.fail(p.at, format!("expected {}", describe_a(a))) } else { Ok(()) }
            }
            "quoted_string" => match self.peek() {
                Some('"' | '\'') => self.quoted(),
                _ => {
                    let p = self.take(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-'));
                    if p.text.is_empty() { self.fail(p.at, "expected text") } else { Ok(()) }
                }
            },
            "message" | "greedy_string" => {
                self.pos = self.units.len();
                Ok(())
            }
            "entity" => self.entity(a.has("players_only"), a.has("single_result")),
            "game_profile" => self.entity(true, false),
            "score_holder" => match self.peek() {
                Some('@') => self.entity(false, !a.has("multiple")),
                Some('*') if self.units.get(self.pos + 1).is_none_or(|u| u.c == ' ') => {
                    self.pos += 1;
                    Ok(())
                }
                _ => {
                    self.word();
                    Ok(())
                }
            },
            "block_pos" => self.coordinates(3, true, true),
            // `^` is new there in 26.4
            "column_pos" => self.coordinates(2, true, self.around.target.format.0 >= 129),
            "vec3" => self.coordinates(3, false, true),
            "vec2" => self.coordinates(2, false, true),
            "rotation" => self.coordinates(2, false, false),
            "angle" => self.coordinates(1, false, false),
            "block_state" => self.block(false),
            "block_predicate" => self.block(true),
            "item_stack" => self.item(),
            "item_predicate" => self.item_predicate(),
            "item_slot" => self.slot(false),
            "item_slots" => self.slot(true),
            "component" => self.component(),
            "style" => if self.has_snbt_text() { self.compound() } else { self.json() },
            "nbt_tag" => self.nbt(),
            "nbt_compound_tag" => self.compound(),
            "nbt_path" => self.nbt_path(),
            "int_range" => self.range(false),
            "float_range" => self.range(true),
            "particle" => self.particle(),
            "function" => {
                let tag = self.eat('#');
                self.any_id(if tag { "function tag" } else { "function" })
            }
            // a slot, several, or a source of a data pack
            "slot_source" => match self.peek() {
                Some('{' | '[') => self.nbt(),
                _ if self.word_at(self.pos).contains(':') => self.id("slot_source", "slot source"),
                _ => self.slot(true),
            },
            "objective_criteria" => {
                let p = self.word();
                match ids::check_criteria(&p.text, self.around.target, self.around.others) {
                    Err((message, hint)) if !p.has_hole() => self.fail_hint(p.at, message, hint),
                    _ => Ok(()),
                }
            }
            "swizzle" => {
                let p = self.word();
                let twice = p.text.chars().enumerate().any(|(i, c)| p.text.chars().take(i).any(|d| d == c));
                if p.has_hole() || !twice && p.text.chars().all(|c| matches!(c, 'x' | 'y' | 'z')) { Ok(()) } else { self.fail(p.at, format!("expected axes such as `xz`, found `{}`", p.text)) }
            }
            "hex_color" => {
                let p = self.word();
                let hex = p.text.chars().all(|c| c.is_ascii_hexdigit()) && matches!(p.text.len(), 3 | 6);
                if hex || p.has_hole() { Ok(()) } else { self.fail(p.at, format!("expected a color such as `ff8800`, found `{}`", p.text)) }
            }
            "uuid" => {
                let p = self.word();
                let parts: Vec<&str> = p.text.split('-').collect();
                let fine = parts.len() == 5 && parts.iter().all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_hexdigit()));
                if fine || p.has_hole() { Ok(()) } else { self.fail(p.at, format!("expected a UUID, found `{}`", p.text)) }
            }
            "resource_location" if place_of(a, name).is_none() => self.any_id("id"),
            _ if place_of(a, name).is_some() => {
                let Some(place) = place_of(a, name) else { return Ok(()) };
                if place.tags && self.eat('#') {
                    self.id(&format!("tags/{}", place.registry), &format!("{} tag", place.noun))
                } else if place.inline {
                    self.id_or_inline(&place.registry, &place.noun)
                } else {
                    self.id(&place.registry, &place.noun)
                }
            }
            // a type this file does not know: one word, or something in brackets
            _ => match self.peek() {
                Some('{' | '[' | '"' | '\'') => self.nbt(),
                _ => {
                    self.word();
                    Ok(())
                }
            },
        }
    }

    fn one_of(&mut self, words: &[&str], what: &str) -> R {
        let p = self.word();
        if p.has_hole() || words.contains(&p.text.as_str()) {
            return Ok(());
        }
        let hint = gamedata::nearest_of(words.iter().copied(), &p.text).map(|n| format!("did you mean `{n}`?"));
        self.fail_hint(p.at, format!("expected {what}, found `{}`", p.text), hint)
    }

    /// The characters of a number. A hole is any number.
    fn number(&mut self) -> Piece {
        self.take(|c| c.is_ascii_digit() || matches!(c, '-' | '.'))
    }

    fn integer(&mut self, a: &Argument) -> R {
        let p = self.number();
        if p.has_hole() {
            return Ok(());
        }
        match p.text.parse::<i32>() {
            Ok(n) => self.within(a, f64::from(n), &p),
            Err(_) => self.fail(p.at, format!("expected a whole number, found `{}`", self.word_at(p.at))),
        }
    }

    fn decimal(&mut self, a: &Argument) -> R {
        let p = self.number();
        if p.has_hole() {
            return Ok(());
        }
        match p.text.parse::<f64>() {
            Ok(n) => self.within(a, n, &p),
            Err(_) => self.fail(p.at, format!("expected a number, found `{}`", self.word_at(p.at))),
        }
    }

    fn within(&self, a: &Argument, n: f64, p: &Piece) -> R {
        let limit = |key: &str| a.setting(key).and_then(|v| v.parse::<f64>().ok());
        match (limit("min"), limit("max")) {
            (Some(min), Some(max)) if n < min || n > max => self.fail(p.at, format!("the number has to be from {min} to {max}, found `{}`", p.text)),
            (Some(min), None) if n < min => self.fail(p.at, format!("the number has to be {min} or more, found `{}`", p.text)),
            (None, Some(max)) if n > max => self.fail(p.at, format!("the number can be {max} at most, found `{}`", p.text)),
            _ => Ok(()),
        }
    }

    fn word_at(&self, at: usize) -> String {
        self.units[at..self.word_end(at).max(at)].iter().map(|u| u.c).collect()
    }

    fn time(&mut self, a: &Argument) -> R {
        let p = self.number();
        let unit = self.take(|c| c.is_ascii_alphabetic());
        if p.has_hole() || unit.has_hole() {
            return Ok(());
        }
        let ticks = match unit.text.as_str() {
            "" | "t" => 1.0,
            "s" => 20.0,
            "d" => 24000.0,
            _ => return self.fail(p.at, format!("expected a time such as `10s`, `5t` or `1d`, found `{}{}`", p.text, unit.text)),
        };
        match p.text.parse::<f64>() {
            Ok(n) => self.within(a, (n * ticks).round(), &p),
            Err(_) => self.fail(p.at, format!("expected a time such as `10s`, `5t` or `1d`, found `{}`", self.word_at(p.at))),
        }
    }

    fn coordinates(&mut self, count: usize, whole: bool, local: bool) -> R {
        let start = self.pos;
        let mut carets = 0;
        for i in 0..count {
            if i > 0 && (self.at_end() || !self.eat(' ') || self.at_break()) {
                return self.fail(start, format!("expected {count} coordinates")).map_err(|f| Fail { to: self.pos.max(f.at + 1), ..f });
            }
            let at = self.pos;
            let relative = match self.peek() {
                Some('^') if local => {
                    carets += 1;
                    self.pos += 1;
                    true
                }
                _ => self.eat('~'),
            };
            if relative && self.at_break() {
                continue;
            }
            let p = self.number();
            if p.has_hole() {
                continue;
            }
            let fine = if whole && !relative { p.text.parse::<i32>().is_ok() } else { p.text.parse::<f64>().is_ok() };
            if !fine {
                let what = if count == 1 { "an angle" } else { "a coordinate" };
                let hint = (whole && p.text.contains('.')).then(|| "the position of a block has no decimals".to_owned());
                return self.fail_hint(at, format!("expected {what}, found `{}`", self.word_at(at)), hint);
            }
        }
        if carets != 0 && carets != count {
            return self.fail(start, "`^` cannot be mixed with other coordinates: use it for all of them or for none").map_err(|f| Fail { to: self.pos, ..f });
        }
        Ok(())
    }

    // ------------------------------------------------------------------ ids

    fn id_text(&mut self) -> Piece {
        self.take(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '/' | ':'))
    }

    /// An id that has to be in a registry.
    fn id(&mut self, registry: &str, noun: &str) -> R {
        let p = self.id_text();
        if p.has_hole() {
            if p.text.chars().count() == 1 && self.units[p.at].hole.is_some_and(|(h, _)| h == Hole::Int) {
                return self.fail(p.at, format!("expected {} {noun}, found a number", article(noun)));
            }
            if p.text.chars().count() == 1
                && let Some((_, hole)) = self.units[p.at].hole
            {
                self.names.push(Name { hole, registry: registry.to_owned(), noun: noun.to_owned() });
            }
            return Ok(());
        }
        if p.text.is_empty() {
            return self.fail(p.at, format!("expected {} {noun}, found `{}`", article(noun), self.word_at(p.at)));
        }
        match ids::check_name(registry, noun, &p.text, self.around.target, self.around.others) {
            Ok(()) => Ok(()),
            Err((message, hint)) if message.starts_with(ids::DOUBT) => {
                self.doubts.push((p.at, self.pos, message, hint));
                Ok(())
            }
            Err((message, hint)) => Err(Fail { at: p.at, to: self.pos, message, hint, extra: false }),
        }
    }

    /// An id that can be anything.
    fn any_id(&mut self, noun: &str) -> R {
        let p = self.id_text();
        if p.has_hole() {
            return Ok(());
        }
        match crate::datapack::ResourceLocation::parse(&p.text) {
            Ok(_) => Ok(()),
            Err(e) => self.fail(p.at, format!("expected {} {noun}: {}", article(noun), e.message())),
        }
    }

    /// An id, or the thing itself written out (since 26.1).
    fn id_or_inline(&mut self, registry: &str, noun: &str) -> R {
        match self.peek() {
            Some('{' | '[' | '"' | '\'') => self.nbt(),
            Some(c) if c.is_ascii_digit() || c == '-' => self.nbt(),
            _ => self.id(registry, noun),
        }
    }

    fn particle(&mut self) -> R {
        let at = self.pos;
        self.id("particle_type", "particle")?;
        let name: String = self.units[at..self.pos].iter().map(|u| u.c).collect();
        if self.peek() == Some('{') {
            return self.compound();
        }
        let path = name.strip_prefix("minecraft:").unwrap_or(&name);
        if gamedata::versions("particle_with_options", path).is_some_and(|v| v.has(self.around.target)) {
            return self.fail_hint(at, format!("the particle `{name}` needs options"), Some(format!("they go right after the name: `{name}{{..}}`; https://minecraft.wiki/w/Particle_format lists them")));
        }
        Ok(())
    }

    // ------------------------------------------------------------------ blocks and items

    fn block(&mut self, predicate: bool) -> R {
        let tag = predicate && self.eat('#');
        let at = self.pos;
        if tag { self.id("tags/block", "block tag")? } else { self.id("block", "block")? }
        let name: String = self.units[at..self.pos].iter().map(|u| u.c).collect();
        let known = !tag && !name.contains(HOLE) && !name.contains(':') || name.starts_with("minecraft:") && !tag;
        let states = gamedata::block_states(name.strip_prefix("minecraft:").unwrap_or(&name), self.around.target);
        if self.eat('[') {
            self.spaces();
            let mut seen: Vec<String> = Vec::new();
            while !self.eat(']') {
                let key = self.take(|c| c.is_ascii_alphanumeric() || c == '_');
                self.spaces();
                if !self.eat('=') {
                    return self.fail(key.at, "expected a block state such as `facing=north`");
                }
                self.spaces();
                let value = self.take(|c| c.is_ascii_alphanumeric() || c == '_');
                if known && !key.has_hole() {
                    let Some((_, values)) = states.iter().find(|(k, _)| *k == key.text) else {
                        let hint = match gamedata::nearest_of(states.iter().map(|(k, _)| *k), &key.text) {
                            Some(n) => format!("did you mean `{n}`?"),
                            None if states.is_empty() => "it has none".to_owned(),
                            None => format!("it has {}", list(&states.iter().map(|(k, _)| *k).collect::<Vec<_>>())),
                        };
                        return self.fail_hint(key.at, format!("the block `{name}` has no state `{}`", key.text), Some(hint));
                    };
                    if !value.has_hole() && !values.contains(&value.text.as_str()) {
                        let hint = gamedata::nearest_of(values.iter().copied(), &value.text).map(|n| format!("did you mean `{n}`?"));
                        return self.fail_hint(value.at, format!("`{}` of `{name}` is {}, not `{}`", key.text, either(values), value.text), hint);
                    }
                }
                if value.text.is_empty() {
                    return self.fail(value.at.min(self.units.len().saturating_sub(1)), format!("expected a value for `{}`", key.text));
                }
                if !key.has_hole() && seen.contains(&key.text) {
                    return self.fail(key.at, format!("`{}` is given twice", key.text));
                }
                seen.push(key.text);
                self.spaces();
                if !self.eat(',') && self.peek() != Some(']') {
                    return self.fail(self.pos, "expected `,` or `]` in the block states");
                }
                self.spaces();
            }
        }
        if self.peek() == Some('{') { self.compound() } else { Ok(()) }
    }

    fn item(&mut self) -> R {
        self.id("item", "item")?;
        if !self.eat('[') {
            return Ok(());
        }
        self.spaces();
        let mut seen: Vec<String> = Vec::new();
        while !self.eat(']') {
            let without = self.eat('!');
            let at = self.pos;
            self.id("data_component_type", "item component")?;
            let name: String = self.units[at..self.pos].iter().map(|u| u.c).collect();
            let name = name.strip_prefix("minecraft:").unwrap_or(&name).to_owned();
            if seen.contains(&name) && !name.contains(HOLE) {
                return self.fail(at, format!("the item component `{name}` is given twice"));
            }
            seen.push(name);
            self.spaces();
            if !without {
                if !self.eat('=') {
                    return self.fail(self.pos, "expected `=` and the value of the item component");
                }
                self.spaces();
                self.nbt()?;
                self.spaces();
            }
            if !self.eat(',') && self.peek() != Some(']') {
                return self.fail(self.pos, "expected `,` or `]` after an item component");
            }
            self.spaces();
        }
        Ok(())
    }

    fn item_predicate(&mut self) -> R {
        if !self.eat('*') {
            if self.eat('#') { self.id("tags/item", "item tag")? } else { self.id("item", "item")? }
        }
        if !self.eat('[') {
            return Ok(());
        }
        self.spaces();
        while !self.eat(']') {
            self.eat('!');
            self.spaces();
            let p = self.id_text();
            let path = p.text.strip_prefix("minecraft:").unwrap_or(&p.text).to_owned();
            self.spaces();
            let test = self.eat('~');
            let registry = if test { "data_component_predicate_type" } else { "data_component_type" };
            // before 26.1 the tests had another registry; `count` is in none
            let known = [registry, "item_sub_predicate_type"].iter().any(|r| gamedata::versions(r, &path).is_some_and(|v| v.has(self.around.target)));
            if !known && !p.has_hole() && path != "count" && !path.contains(':') {
                let hint = gamedata::nearest(registry, &path).map(|n| format!("did you mean `{n}`?"));
                return self.fail_hint(p.at, format!("there is no item component `{}`", p.text), hint);
            }
            if test || self.eat('=') {
                self.spaces();
                self.nbt()?;
                self.spaces();
            }
            if !self.eat(',') && !self.eat('|') && self.peek() != Some(']') {
                return self.fail(self.pos, "expected `,`, `|` or `]` after a test of the item");
            }
            self.spaces();
        }
        Ok(())
    }

    fn slot(&mut self, several: bool) -> R {
        let p = self.word();
        let has = |registry: &str| gamedata::versions(registry, &p.text).is_some_and(|v| v.has(self.around.target));
        if p.has_hole() || has("slot") || several && has("slot_range") {
            return Ok(());
        }
        let hint = gamedata::nearest("slot", &p.text).map(|n| format!("did you mean `{n}`?"));
        self.fail_hint(p.at, format!("there is no slot `{}`", p.text), hint)
    }

    // ------------------------------------------------------------------ selectors

    fn entity(&mut self, players: bool, single: bool) -> R {
        if self.hole() == Some(Hole::Entity) {
            self.pos += 1;
            return Ok(());
        }
        let start = self.pos;
        if self.peek() != Some('@') {
            // the name of a player or a UUID
            self.string()?;
            return if self.pos == start { self.fail(start, "expected a selector such as `@a`, or the name of a player") } else { Ok(()) };
        }
        self.pos += 1;
        let var = self.peek().filter(|c| matches!(c, 'a' | 'e' | 'n' | 'p' | 'r' | 's'));
        let Some(var) = var else {
            return self.fail(start, format!("there is no selector `{}`: use @a, @e, @n, @p, @r or @s", self.word_at(start)));
        };
        self.pos += 1;
        let mut one = !matches!(var, 'a' | 'e');
        let mut only_players = matches!(var, 'a' | 'p' | 'r' | 's');
        // the options so far, and whether each had a `!`
        let mut seen: Vec<(String, bool)> = Vec::new();
        if self.eat('[') {
            self.spaces();
            while !self.eat(']') {
                let key = self.take(|c| c.is_ascii_alphanumeric() || c == '_');
                self.spaces();
                if !self.eat('=') {
                    return self.fail(key.at, format!("expected an option such as `distance=..5`, found `{}`", self.word_at(key.at)));
                }
                self.spaces();
                let not = self.peek() == Some('!');
                let tag = self.units[self.pos..].iter().map(|u| u.c).find(|c| !matches!(c, '!' | ' ')) == Some('#');
                let again = seen.iter().any(|(k, n)| *k == key.text && !(not && *n));
                if again && !matches!(key.text.as_str(), "tag" | "nbt" | "predicate") && !key.has_hole() {
                    return self.fail(key.at, format!("`{}` can only be given once{}", key.text, if matches!(key.text.as_str(), "name" | "type" | "team" | "gamemode") { ", or several times with `!`" } else { "" }));
                }
                if !(tag && key.text == "type") {
                    seen.push((key.text.clone(), not));
                }
                self.option(&key, var, &mut one, &mut only_players)?;
                self.spaces();
                if !self.eat(',') && self.peek() != Some(']') {
                    return self.fail(self.pos, "expected `,` or `]` in the selector");
                }
                self.spaces();
            }
        }
        let whole = |f: Fail| Fail { to: self.pos, ..f };
        if single && !one {
            return self.fail_hint(start, "only one entity is allowed here", Some("add `limit=1` to the selector".to_owned())).map_err(whole);
        }
        if players && !only_players {
            return self.fail_hint(start, "only players are allowed here", Some("use `@a`, or add `type=player` to the selector".to_owned())).map_err(whole);
        }
        Ok(())
    }

    fn option(&mut self, key: &Piece, var: char, one: &mut bool, only_players: &mut bool) -> R {
        const KEYS: &[&str] = &["advancements", "distance", "dx", "dy", "dz", "gamemode", "level", "limit", "name", "nbt", "predicate", "scores", "sort", "tag", "team", "type", "x", "x_rotation", "y", "y_rotation", "z"];
        let not = |this: &mut Self| {
            let not = this.eat('!');
            this.spaces();
            not
        };
        match key.text.as_str() {
            "x" | "y" | "z" | "dx" | "dy" | "dz" => {
                let p = self.number();
                if p.has_hole() || p.text.parse::<f64>().is_ok() { Ok(()) } else { self.fail(p.at, format!("`{}` takes a number", key.text)) }
            }
            "x_rotation" | "y_rotation" => self.range(true),
            "distance" | "level" => {
                let at = self.pos;
                self.range(key.text == "distance")?;
                let text: String = self.units[at..self.pos].iter().map(|u| u.c).collect();
                if text.starts_with('-') || text.contains("..-") { self.fail(at, format!("`{}` cannot be negative", key.text)) } else { Ok(()) }
            }
            "limit" => {
                let p = self.number();
                let n = p.text.parse::<i32>().unwrap_or(0);
                *one = n == 1;
                if var == 's' {
                    return self.fail(key.at, "`limit` does nothing for `@s`, and the game refuses it");
                }
                if p.has_hole() || n > 0 { Ok(()) } else { self.fail(p.at, "`limit` takes a number from 1") }
            }
            "sort" => {
                if var == 's' {
                    return self.fail(key.at, "`sort` does nothing for `@s`, and the game refuses it");
                }
                self.choice(&["nearest", "furthest", "random", "arbitrary"], "`nearest`, `furthest`, `random` or `arbitrary`")
            }
            "gamemode" => {
                not(self);
                self.choice(GAMEMODES, "a game mode")
            }
            "name" => {
                not(self);
                self.string()
            }
            "tag" | "team" => {
                not(self);
                self.take(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-'));
                Ok(())
            }
            "type" => {
                if matches!(var, 'a' | 'p' | 'r') && self.around.target.format.0 < 107 {
                    return self.fail_hint(key.at, format!("`@{var}` only finds players in Minecraft {}, so it takes no `type`", self.around.target), Some("use `@e[type=..]`, with `sort=nearest,limit=1` for the nearest".to_owned()));
                }
                let not = not(self);
                let at = self.pos;
                if self.eat('#') {
                    return self.id("tags/entity_type", "entity type tag");
                }
                self.id("entity_type", "entity type")?;
                let name: String = self.units[at..self.pos].iter().map(|u| u.c).collect();
                *only_players |= !not && matches!(name.as_str(), "player" | "minecraft:player");
                Ok(())
            }
            "nbt" => {
                not(self);
                self.compound()
            }
            "predicate" => {
                not(self);
                self.any_id("predicate")
            }
            "scores" => self.map(|this, _| this.range(false)),
            "advancements" => self.map(|this, _| if this.peek() == Some('{') { this.map(|this, _| this.choice(&["true", "false"], "`true` or `false`")) } else { this.choice(&["true", "false"], "`true` or `false`") }),
            other if other.contains(HOLE) => Ok(()),
            other => {
                let hint = gamedata::nearest_of(KEYS.iter().copied(), other).map(|n| format!("did you mean `{n}`?"));
                self.fail_hint(key.at, format!("a selector has no option `{other}`"), hint)
            }
        }
    }

    /// `{key=value,..}` inside a selector.
    fn map(&mut self, value: impl Fn(&mut Self, &Piece) -> R) -> R {
        if !self.eat('{') {
            return self.fail(self.pos, "expected `{`");
        }
        self.spaces();
        while !self.eat('}') {
            let key = self.take(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-' | ':' | '/'));
            self.spaces();
            if key.text.is_empty() || !self.eat('=') {
                return self.fail(key.at, "expected `name=value`");
            }
            self.spaces();
            value(self, &key)?;
            self.spaces();
            if !self.eat(',') && self.peek() != Some('}') {
                return self.fail(self.pos, "expected `,` or `}`");
            }
            self.spaces();
        }
        Ok(())
    }

    /// One of some words inside brackets.
    fn choice(&mut self, words: &[&str], what: &str) -> R {
        let p = self.take(|c| c.is_ascii_alphanumeric() || c == '_');
        if p.has_hole() || words.contains(&p.text.as_str()) {
            return Ok(());
        }
        let hint = gamedata::nearest_of(words.iter().copied(), &p.text).map(|n| format!("did you mean `{n}`?"));
        self.fail_hint(p.at, format!("expected {what}, found `{}`", p.text), hint)
    }

    /// `5`, `1..5`, `..5` or `5..`.
    fn range(&mut self, decimals: bool) -> R {
        let p = self.take(|c| c.is_ascii_digit() || matches!(c, '-' | '.'));
        if p.has_hole() {
            return Ok(());
        }
        let read = |s: &str| if decimals { s.parse::<f64>().ok() } else { s.parse::<i32>().ok().map(f64::from) };
        let what = if decimals { "a range such as `1.5..3`" } else { "a range such as `1..5`" };
        let bad = |this: &Self| this.fail(p.at, format!("expected {what}, found `{}`", this.word_at(p.at)));
        match p.text.split_once("..") {
            None => if read(&p.text).is_some() { Ok(()) } else { bad(self) },
            Some(("", "")) => bad(self),
            Some((a, b)) => {
                let (low, high) = (read(a), read(b));
                if low.is_none() && !a.is_empty() || high.is_none() && !b.is_empty() {
                    return bad(self);
                }
                if low.zip(high).is_some_and(|(a, b)| a > b) { self.fail(p.at, format!("the range `{}` is the wrong way round", p.text)) } else { Ok(()) }
            }
        }
    }

    // ------------------------------------------------------------------ NBT and text

    fn has_snbt_text(&self) -> bool {
        self.around.target.has_snbt_text()
    }

    /// `"text"`, `'text'` or a bare word.
    fn string(&mut self) -> R {
        if matches!(self.peek(), Some('"' | '\'')) {
            return self.quoted();
        }
        self.take(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-'));
        Ok(())
    }

    fn quoted(&mut self) -> R {
        let at = self.pos;
        let quote = self.peek();
        self.pos += 1;
        loop {
            let c = self.peek();
            self.pos += 1;
            match c {
                None => {
                    self.pos = self.units.len();
                    return self.fail(at, "the text in quotes has no end").map_err(|f| Fail { to: self.units.len(), ..f });
                }
                Some('\\') => {
                    let escaped = self.peek();
                    self.pos += 1;
                    let fine = match escaped {
                        Some('\\') => true,
                        Some(c) if Some(c) == quote => true,
                        Some(c) => self.has_snbt_text() && (matches!(c, 'b' | 's' | 't' | 'n' | 'f' | 'r' | 'x' | 'u' | 'U' | 'N' | '"' | '\'') || c == HOLE),
                        None => false,
                    };
                    if !fine {
                        return self.fail(self.pos - 2, format!("`\\{}` means nothing here: write `\\\\` for a backslash", escaped.unwrap_or(' ')));
                    }
                }
                c if c == quote => return Ok(()),
                Some(_) => {}
            }
        }
    }

    fn nbt(&mut self) -> R {
        self.spaces();
        match self.peek() {
            Some('{') => self.compound(),
            Some('[') => self.nbt_list(),
            Some('"' | '\'') => self.quoted(),
            _ => {
                let p = self.take(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-'));
                if p.text.is_empty() {
                    return self.fail(p.at, "expected a value");
                }
                // `bool(..)` and `uuid(..)`
                if self.has_snbt_text() && self.eat('(') {
                    self.nbt()?;
                    self.spaces();
                    return if self.eat(')') { Ok(()) } else { self.fail(self.pos, "expected `)`") };
                }
                if self.has_snbt_text() && !p.has_hole() && p.text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.')) && !is_nbt_number(&p.text) {
                    return self.fail_hint(p.at, format!("`{}` is not a number", p.text), Some("text that starts with a digit or a sign needs quotes".to_owned()));
                }
                Ok(())
            }
        }
    }

    fn compound(&mut self) -> R {
        let open = self.pos;
        if self.hole() == Some(Hole::Text) || self.hole() == Some(Hole::Anything) {
            self.pos += 1;
            return Ok(());
        }
        if !self.eat('{') {
            return self.fail(open, format!("expected `{{`, found `{}`", self.word_at(open)));
        }
        loop {
            self.spaces();
            if self.eat('}') {
                return Ok(());
            }
            let at = self.pos;
            match self.peek() {
                None => return self.fail(open, "this `{` has no `}`").map_err(|f| Fail { to: open + 1, ..f }),
                Some('"' | '\'') => self.quoted()?,
                _ => {
                    if self.take(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-')).text.is_empty() {
                        return self.fail(at, "expected a name and a value, such as `Health:20`");
                    }
                }
            }
            self.spaces();
            if !self.eat(':') {
                return self.fail(at, format!("expected `:` after `{}`", self.word_at(at)));
            }
            self.nbt()?;
            self.spaces();
            if !self.eat(',') && self.peek() != Some('}') {
                return if self.at_end() { self.fail(open, "this `{` has no `}`").map_err(|f| Fail { to: open + 1, ..f }) } else { self.fail(self.pos, "expected `,` or `}`") };
            }
        }
    }

    fn nbt_list(&mut self) -> R {
        let open = self.pos;
        self.pos += 1;
        self.spaces();
        // `[I;1,2]`
        let whole_numbers = matches!(self.peek(), Some('B' | 'I' | 'L')) && self.units.get(self.pos + 1).is_some_and(|u| u.c == ';');
        if whole_numbers {
            self.pos += 2;
        }
        let mut kinds: Option<char> = None;
        loop {
            self.spaces();
            if self.eat(']') {
                return Ok(());
            }
            if self.at_end() {
                return self.fail(open, "this `[` has no `]`").map_err(|f| Fail { to: open + 1, ..f });
            }
            let at = self.pos;
            self.nbt()?;
            if !self.has_snbt_text() && !whole_numbers {
                let kind = self.nbt_kind(at);
                if kinds.is_some_and(|k| k != kind) {
                    return self.fail(at, format!("in Minecraft {} all values of a list have one type", self.around.target));
                }
                kinds = Some(kind);
            }
            if whole_numbers && self.units[at..self.pos].iter().any(|u| matches!(u.c, '.' | '"' | '\'' | '{' | '[')) {
                return self.fail(at, "an array such as `[I;1,2]` only holds whole numbers");
            }
            self.spaces();
            if !self.eat(',') && self.peek() != Some(']') {
                return if self.at_end() { self.fail(open, "this `[` has no `]`").map_err(|f| Fail { to: open + 1, ..f }) } else { self.fail(self.pos, "expected `,` or `]`") };
            }
        }
    }

    /// The type of the value from `at` to here: `{`, `[`, `"` for text, or the letter of a number.
    fn nbt_kind(&self, at: usize) -> char {
        let text: String = self.units[at..self.pos].iter().map(|u| u.c).filter(|c| *c != ' ').collect();
        let number = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let letter = text[number.len()..].to_ascii_lowercase();
        match text.chars().next() {
            Some(c @ ('{' | '[')) => c,
            _ if text == "true" || text == "false" => 'b',
            _ if number.parse::<f64>().is_err() || letter.len() > 1 => '"',
            _ if letter.is_empty() => if number.contains('.') { 'd' } else { 'i' },
            _ => letter.chars().next().unwrap_or('"'),
        }
    }

    /// A text component: NBT, or JSON in 1.21.1.
    fn component(&mut self) -> R {
        if self.has_snbt_text() {
            return self.nbt();
        }
        let at = self.pos;
        self.json().map_err(|f| Fail { hint: f.hint.or_else(|| Some(format!("text is JSON in Minecraft {}: `{{\"text\":\"hi\",\"color\":\"red\"}}`", self.around.target))), at: f.at.max(at), ..f })
    }

    fn json(&mut self) -> R {
        self.spaces();
        let open = self.pos;
        match self.peek() {
            Some('{') => {
                self.pos += 1;
                self.spaces();
                if self.eat('}') {
                    return Ok(());
                }
                loop {
                    self.spaces();
                    self.json_string("expected a name in double quotes")?;
                    self.spaces();
                    if !self.eat(':') {
                        return self.fail(self.pos, "expected `:`");
                    }
                    self.json()?;
                    self.spaces();
                    if self.eat('}') {
                        return Ok(());
                    }
                    if !self.eat(',') {
                        return self.fail(self.pos, "expected `,` or `}`");
                    }
                }
            }
            Some('[') => {
                self.pos += 1;
                self.spaces();
                if self.eat(']') {
                    return Ok(());
                }
                loop {
                    self.json()?;
                    self.spaces();
                    if self.eat(']') {
                        return Ok(());
                    }
                    if !self.eat(',') {
                        return self.fail(self.pos, "expected `,` or `]`");
                    }
                }
            }
            Some('"') => self.json_string("expected text"),
            _ => {
                let p = self.take(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'));
                let fine = p.has_hole() || matches!(p.text.as_str(), "true" | "false" | "null") || p.text.parse::<f64>().is_ok();
                if fine { Ok(()) } else { self.fail(open, format!("expected a JSON value, found `{}`", self.word_at(open))) }
            }
        }
    }

    fn json_string(&mut self, what: &str) -> R {
        let at = self.pos;
        if self.hole().is_some() {
            self.pos += 1;
            return Ok(());
        }
        if !self.eat('"') {
            return self.fail(at, format!("{what}, found `{}`", self.word_at(at)));
        }
        loop {
            match self.peek() {
                None => return self.fail(at, "the text in quotes has no end"),
                Some('\\') => self.pos += 2,
                Some('"') => {
                    self.pos += 1;
                    return Ok(());
                }
                Some(_) => self.pos += 1,
            }
        }
    }

    fn nbt_path(&mut self) -> R {
        let start = self.pos;
        let mut first = true;
        loop {
            match self.peek() {
                Some('{') if first => self.compound()?,
                Some('"' | '\'') => self.quoted()?,
                Some('[') if first => {}
                _ => {
                    let p = self.take(|c| !matches!(c, ' ' | '"' | '\'' | '[' | ']' | '.' | '{' | '}'));
                    if p.text.is_empty() {
                        return self.fail(p.at.min(self.units.len().saturating_sub(1)).max(start), "expected the name of a value in the NBT, such as `Pos[0]`");
                    }
                }
            }
            first = false;
            if self.peek() == Some('{') {
                self.compound()?;
            }
            while self.eat('[') {
                match self.peek() {
                    Some(']') => {}
                    Some('{') => self.compound()?,
                    _ => {
                        let p = self.take(|c| c.is_ascii_digit() || c == '-');
                        if !p.has_hole() && p.text.parse::<i32>().is_err() {
                            return self.fail(p.at, format!("expected a position in the list, found `{}`", self.word_at(p.at)));
                        }
                    }
                }
                if !self.eat(']') {
                    return self.fail(self.pos, "expected `]`");
                }
            }
            if !self.eat('.') || self.at_break() {
                return Ok(());
            }
        }
    }
}

/// `5`, `-1.5f`, `0x1F`, `1_000`, `3b`, `5ub`, `1e3d`.
fn is_nbt_number(text: &str) -> bool {
    let t = text.trim_start_matches(['+', '-']).to_ascii_lowercase();
    if let Some(hex) = t.strip_prefix("0x") {
        return !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit() || matches!(c, '_' | 's' | 'u' | 'l' | 'i'));
    }
    if let Some(bits) = t.strip_prefix("0b").filter(|b| !b.is_empty()) {
        return bits.starts_with(['0', '1']);
    }
    let whole = t.trim_end_matches(['b', 's', 'i', 'l', 'f', 'd', 'u']);
    if t.len() - whole.len() > 2 || whole.is_empty() {
        return false;
    }
    let plain = whole.replace('_', "");
    // a number does not start with a zero, except `0` and `0.5`
    let zero = plain.len() > 1 && plain.starts_with('0') && plain.chars().nth(1).is_some_and(|c| c.is_ascii_digit());
    !zero && plain.parse::<f64>().is_ok()
}

fn article(noun: &str) -> &'static str {
    if noun.starts_with(['a', 'e', 'i', 'o', 'u']) { "an" } else { "a" }
}

/// `worldgen/structure` is a structure, `mob_effect` an effect.
fn noun(registry: &str) -> String {
    match registry {
        "mob_effect" => "effect".to_owned(),
        other => other.rsplit('/').next().unwrap_or(other).replace('_', " "),
    }
}

/// An argument in a few words: `whole number`.
fn describe(a: &Argument) -> String {
    match a.kind {
        "bool" => "`true` or `false`",
        "integer" => "whole number",
        "double" | "float" => "number",
        "entity" if a.has("players_only") => "player",
        "entity" => "selector",
        "score_holder" => "score holder",
        "block_pos" | "vec3" => "position",
        "column_pos" | "vec2" => "position (x and z)",
        "rotation" => "rotation (yaw and pitch)",
        "block_state" => "block",
        "block_predicate" => "block",
        "item_stack" => "item",
        "item_predicate" => "item",
        "item_slot" | "item_slots" => "slot",
        "component" => "text component",
        "nbt_tag" => "NBT value",
        "nbt_compound_tag" => "NBT compound",
        "nbt_path" => "NBT path",
        "int_range" | "float_range" => "range",
        "resource_location" => "id",
        "word" | "quoted_string" | "greedy_string" => "text",
        "operation" => "operation such as `+=`",
        "color" | "team_color" => "color such as `red`",
        "gamemode" => "game mode",
        "entity_anchor" => "`eyes` or `feet`",
        "scoreboard_slot" => "place to show scores, such as `sidebar`",
        "heightmap" => "height map such as `world_surface`",
        "game_profile" => "player",
        "resource" | "resource_key" | "resource_or_tag" | "resource_or_tag_key" => return noun(a.setting("registry").unwrap_or("id")),
        other => return other.replace('_', " "),
    }
    .to_owned()
}

fn describe_a(a: &Argument) -> String {
    let d = describe(a);
    if d.starts_with('`') { d } else { format!("{} {d}", article(&d)) }
}

/// What can come after a node: `an entity type`, `` `give` or `clear` ``.
fn next(n: &Node, target: Target) -> String {
    let after: &[Node] = match n.goto {
        Some("") => return "a command".to_owned(),
        Some(name) => gamedata::command(name).map_or(&[], |c| &c.children),
        None => &n.children,
    };
    let here: Vec<&Node> = after.iter().filter(|c| c.versions.has(target)).collect();
    let words: Vec<&str> = here.iter().filter(|c| c.argument.is_none()).map(|c| c.name).collect();
    let mut out: Vec<String> = here.iter().filter_map(|c| c.argument.as_ref()).map(describe_a).collect();
    out.dedup();
    if !words.is_empty() {
        out.push(list(&words));
    }
    out.join(", or ")
}

/// `` `a`, `b` or `c` ``; long lists end in `..`.
fn list(words: &[&str]) -> String {
    let mut out = String::new();
    for (i, w) in words.iter().take(12).enumerate() {
        let sep = if i == 0 { "" } else if i + 1 == words.len() { " or " } else { ", " };
        let _ = write!(out, "{sep}`{w}`");
    }
    if words.len() > 12 { out + ", .." } else { out }
}

fn either(values: &[&str]) -> String {
    if values.len() > 4 && values.iter().all(|v| v.parse::<u32>().is_ok()) { format!("{} to {}", values[0], values[values.len() - 1]) } else { list(values) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verdict(version: &str, text: &str) -> Option<(String, String)> {
        let around = Around { target: Target::parse(version).unwrap(), others: Others { uses: &["create".to_owned()], mods: &[] }, commands: &["somemod".to_owned()] };
        let mut t = Text::default();
        t.push(text, 0);
        let p = check(&t, &around).problem?;
        Some((p.message + &p.hint.map(|h| format!(" [{h}]")).unwrap_or_default(), text[p.span.start as usize..p.span.end as usize].to_owned()))
    }

    #[test]
    fn commands_that_are_right() {
        for good in [
            "say hi",
            "list",
            "give @a minecraft:diamond_sword 5",
            "give @p diamond_sword[enchantments={sharpness:2},damage=5]",
            "effect give @e[type=!player,distance=..5] speed infinite 1 true",
            "execute as @a[scores={x=1..}] at @s positioned ~ ~1 ~ if block ~ ~-1 ~ #minecraft:logs run setblock ^ ^ ^1 oak_stairs[facing=north,half=top]",
            "execute store result score #x o run data get entity @s Pos[0] 100",
            "attribute @s minecraft:max_health base set 40",
            "damage @s 4 minecraft:freeze",
            "data modify storage a:b list[{id:3}].x set value {a:[I;1,2],b:\"c d\",e:1b}",
            "scoreboard players operation #a o += @s o",
            "tp @s ~ ~ ~ facing entity @p eyes",
            "summon pig ~ ~ ~ {NoAI:1b,Tags:[\"a\"]}",
            "somemod anything goes here {",
            "setblock 0 0 0 create:cogwheel",
            "item replace entity @s armor.head with minecraft:stone",
            "schedule function a:b 10s append",
            "return run say hi",
            "particle minecraft:dust{color:[1.0,0.0,0.0],scale:1.0} ~ ~ ~",
        ] {
            assert_eq!(verdict("26.4", good), None, "{good}");
        }
    }

    #[test]
    fn mistakes_and_where_they_are() {
        for (bad, message, at) in [
            ("sumon pig", "there is no command `sumon` that a function can use [did you mean `summon`?]", "sumon"),
            ("stop", "there is no command `stop` that a function can use", "stop"),
            ("give @a minecraft:dimond", "there is no item `minecraft:dimond` in Minecraft [did you mean `minecraft:diamond`?]", "minecraft:dimond"),
            ("give @a stone 0", "the number has to be 1 or more, found `0`", "0"),
            ("give @a", "the command is not complete: expected an item", "a"),
            ("give @a stone 5 6", "the command is already complete before this", "6"),
            ("give @e stone", "only players are allowed here [use `@a`, or add `type=player` to the selector]", "@e"),
            ("setblock 0 0 0 oak_stairs[facing=nort]", "`facing` of `oak_stairs` is `north`, `south`, `west` or `east`, not `nort` [did you mean `north`?]", "nort"),
            ("setblock 0 0 0 stone[facing=north]", "the block `stone` has no state `facing` [it has none]", "facing"),
            ("setblock 0.5 0 0 stone", "expected a coordinate, found `0.5` [the position of a block has no decimals]", "0.5"),
            ("tp @s ~ ^ ~", "`^` cannot be mixed with other coordinates", "~ ^ ~"),
            ("tp @s ~ ~", "", ""),
            ("effect giv @s speed", "expected `clear` or `give` [did you mean `give`?]", "giv"),
            ("attribute @s minecraft:max_helth get", "there is no attribute `minecraft:max_helth` in Minecraft [did you mean `minecraft:max_health`?]", "minecraft:max_helth"),
            ("kill @e[typ=pig]", "a selector has no option `typ` [did you mean `type`?]", "typ"),
            ("data get entity @e Pos", "only one entity is allowed here [add `limit=1` to the selector]", "@e"),
            ("summon pig ~ ~ ~ {NoAI:1b", "this `{` has no `}`", "{"),
            ("execute as @a", "the command is not complete", "a"),
            ("say  hi", "", ""),
            ("give  @a stone", "one space too many", ""),
            ("gamerule minecraft:advance_time maybe", "expected `true` or `false`, found `maybe`", "maybe"),
        ] {
            let found = verdict("26.4", bad);
            if message.is_empty() {
                continue;
            }
            let (m, span) = found.unwrap_or_else(|| panic!("{bad} is fine"));
            assert!(m.starts_with(message), "{bad}: {m}");
            if !at.is_empty() {
                assert_eq!(span, at, "{bad}: {m}");
            }
        }
    }

    #[test]
    fn versions_differ() {
        assert!(verdict("1.21.1", "rotate @s 0 0").unwrap().0.starts_with("the command `rotate` is only there since Minecraft 26.1"));
        assert_eq!(verdict("26.1", "rotate @s 0 0"), None);
        assert!(verdict("26.3", "effect give @s freezing").unwrap().0.contains("only there since Minecraft 26.4"));
        assert_eq!(verdict("1.21.1", "tellraw @a {\"text\":\"hi\"}"), None);
        assert!(verdict("1.21.1", "tellraw @a {text:\"hi\"}").unwrap().0.contains("text is JSON in Minecraft 1.21.1"));
        assert_eq!(verdict("26.1", "tellraw @a {text:\"hi\"}"), None);
        assert_eq!(verdict("1.21.1", "gamerule doDaylightCycle false"), None);
        assert!(verdict("26.1", "gamerule doDaylightCycle false").is_some());
    }

    #[test]
    fn holes_fit_where_their_type_does() {
        let around = Around { target: Target::LATEST, others: Others::default(), commands: &[] };
        let run = |parts: &[(&str, Option<Hole>)]| {
            let mut t = Text::default();
            for (i, (text, hole)) in parts.iter().enumerate() {
                t.push(text, 0);
                if let Some(h) = hole {
                    t.push_hole(*h, i, Span::default());
                }
            }
            check(&t, &around)
        };
        let fine = |parts: &[(&str, Option<Hole>)]| run(parts).problem.is_none();
        assert!(fine(&[("give @a stone ", Some(Hole::Int))]));
        assert!(fine(&[("tp @s ", Some(Hole::Int)), (" ~", Some(Hole::Int)), (" ~", None)]));
        assert!(fine(&[("kill ", Some(Hole::Entity))]) && fine(&[("damage ", Some(Hole::Entity)), (" 5", None)]));
        assert!(!fine(&[("give @a ", Some(Hole::Entity))]));
        assert!(fine(&[("execute as @a run ", Some(Hole::Command))]) && !fine(&[("say ", Some(Hole::Command))]));
        assert!(!fine(&[("give ", Some(Hole::Command))]));
        assert!(!fine(&[("", Some(Hole::Text)), (" hi", None)]));
        // one argument each: something is missing
        assert!(!fine(&[("tp @s ", Some(Hole::Text)), (" 5", None)]));
        assert!(fine(&[("tp @s ", Some(Hole::Anything))]) && !fine(&[("tpp @s ", Some(Hole::Anything))]));
        assert_eq!(run(&[("give @a ", Some(Hole::Text))]).names, [Name { hole: 0, registry: "item".into(), noun: "item".into() }]);
    }
}
