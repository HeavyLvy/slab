//! What can be typed at the end of a command that is being written, for editors.
//!
//! It goes through the command tree like [`check`](super::check) does, and collects what fits where
//! the text ends. A mistake earlier in the command does not matter: the word is skipped.

use super::{Around, GAMEMODES, HOLE, Place, Reader, Text, choices, describe_a, next, place_of};
use crate::datapack::Target;
use crate::gamedata::{self, Argument, Node};
use crate::ids;

/// One way to go on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub text: String,
    /// What to find it by: `diamond` for `minecraft:diamond`.
    pub filter: String,
    pub detail: String,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A word of the command: `give`.
    Word,
    /// An id: `minecraft:stone`.
    Id,
    /// Anything else: a block state, a selector, a coordinate.
    Value,
}

/// What fits at the end of the text, and how many of its last characters it replaces.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Completion {
    pub replace: usize,
    pub items: Vec<Suggestion>,
}

/// Completes a command, without a `/` in front.
pub fn complete(text: &Text, around: &Around) -> Completion {
    let mut c = Completer { r: Reader { units: &text.units, pos: 0, around, names: Vec::new(), doubts: Vec::new() }, out: Completion::default() };
    c.command();
    let mut seen = std::collections::HashSet::new();
    c.out.items.retain(|i| seen.insert(i.text.clone()));
    c.out
}

/// The ids of a registry that go on from `typed`; with `tags`, also its tags after a `#`.
pub fn ids_like(registry: &str, tags: bool, typed: &str, around: &Around) -> Vec<Suggestion> {
    let (registry, mark, typed) = match typed.strip_prefix('#') {
        Some(rest) if tags => (format!("tags/{registry}"), "#", rest),
        _ => (registry.to_owned(), "", typed),
    };
    let mut out = Vec::new();
    // slots have no namespace, all other names do
    let plain = registry.starts_with("slot");
    let whole = typed.contains(':');
    for (name, versions) in gamedata::names(&registry) {
        if !versions.has(around.target) {
            continue;
        }
        let list = versions.list();
        let detail = if list.len() == crate::datapack::TARGETS.len() { String::new() } else { ids::when(&list).0 };
        let text = if plain { name.to_owned() } else { format!("{mark}minecraft:{name}") };
        let filter = if whole || plain { text.clone() } else { format!("{mark}{name}") };
        out.push(Suggestion { filter, text, detail, kind: Kind::Id });
    }
    if let Some(mods) = around.others.mods_for(around.target) {
        for (ns, name) in mods.names(&registry) {
            let text = format!("{mark}{ns}:{name}");
            // `cogw` and `create:cogw` both find it
            out.push(Suggestion { filter: if whole { text.clone() } else { format!("{mark}{name}") }, text, detail: String::new(), kind: Kind::Id });
        }
    }
    out.retain(|s| s.filter.trim_start_matches('#').contains(typed));
    // the best ones first, as there can be tens of thousands with mods
    out.sort_by_key(|s| !s.filter.trim_start_matches('#').starts_with(typed));
    out.truncate(MOST);
    out
}

/// How many suggestions there are at most; with this many, typing on can bring others.
pub const MOST: usize = 2000;

struct Completer<'a> {
    r: Reader<'a>,
    out: Completion,
}

impl Completer<'_> {
    fn target(&self) -> Target {
        self.r.around.target
    }

    /// The text from `at` to the end.
    fn rest(&self, at: usize) -> String {
        self.r.units[at.min(self.r.units.len())..].iter().map(|u| u.c).collect()
    }

    fn add(&mut self, from: usize, items: impl IntoIterator<Item = Suggestion>) {
        let replace = self.r.units.len() - from;
        let items: Vec<Suggestion> = items.into_iter().collect();
        if items.is_empty() {
            return;
        }
        // all ways to go on start at the same place, or the longer one counts
        if self.out.items.is_empty() || replace > self.out.replace {
            self.out = Completion { replace, items };
        } else if replace == self.out.replace {
            self.out.items.extend(items);
        }
    }

    fn command(&mut self) {
        self.nodes(gamedata::commands());
        if !self.rest(0).contains(' ') {
            let mods: Vec<Suggestion> = self.r.around.commands.iter().map(|c| word(c, "a command of a mod")).collect();
            self.add(0, mods);
        }
    }

    fn nodes(&mut self, nodes: &'static [Node]) {
        let target = self.target();
        let start = self.r.pos;
        let typed = self.r.word().text;
        let last = self.r.at_end();
        let here = || nodes.iter().filter(|n| n.versions.has(target));
        if !last && let Some(n) = here().find(|n| n.argument.is_none() && n.name == typed) {
            return self.after(n);
        }
        if last {
            let words: Vec<Suggestion> = here().filter(|n| n.argument.is_none() && n.name.starts_with(&typed)).map(|n| word(n.name, &next(n, target))).collect();
            self.add(start, words);
        }
        for n in here() {
            let Some(a) = &n.argument else { continue };
            self.r.pos = start;
            let read = self.r.argument(a, n.name);
            if read.is_err() && !self.unfinished(a, start) {
                // a mistake: go on after the word
                self.r.pos = start;
                self.r.word();
            }
            if (read.is_ok() || !self.unfinished(a, start)) && self.r.peek() == Some(' ') {
                self.after(n);
            } else {
                self.argument(a, n.name, start);
            }
        }
    }

    /// Whether the argument at `start` goes on to the end of the text: an open bracket, or
    /// coordinates that are missing.
    fn unfinished(&self, a: &Argument, start: usize) -> bool {
        let text = self.rest(start);
        let open = text.matches(['[', '{']).count() > text.matches([']', '}']).count();
        open || !text.contains(' ') || coordinates(a).is_some_and(|n| text.split(' ').count() <= n)
    }

    fn after(&mut self, n: &'static Node) {
        if !self.r.eat(' ') {
            return;
        }
        match n.goto {
            Some("") => self.nodes(gamedata::commands()),
            Some(name) => self.nodes(gamedata::command(name).map_or(&[], |c| &c.children)),
            None => self.nodes(&n.children),
        }
    }

    fn argument(&mut self, a: &Argument, name: &str, start: usize) {
        let typed = self.rest(start);
        let what = describe_a(a);
        if let Some(words) = choices(a.kind) {
            return self.add(start, words.iter().filter(|w| w.starts_with(&typed)).map(|w| value(w, &what)).collect::<Vec<_>>());
        }
        if let Some(count) = coordinates(a) {
            let given = typed.split(' ').count() - 1;
            if typed.is_empty() || typed.ends_with(' ') {
                let here = vec!["~"; count - given.min(count - 1)].join(" ");
                self.add(self.r.units.len(), [value(&here, "here"), value("~", "relative to here")]);
            }
            return;
        }
        match a.kind {
            "entity" | "score_holder" | "game_profile" if !typed.contains('[') => {
                let players = a.has("players_only") || a.kind == "game_profile";
                let all = [("@a", "all players"), ("@s", "who runs the command"), ("@p", "the nearest player"), ("@r", "a random player"), ("@e", "all entities"), ("@n", "the nearest entity")];
                let fits = all.iter().filter(|(s, _)| s.starts_with(&typed) && !(players && matches!(*s, "@e" | "@n")));
                self.add(start, fits.map(|(s, d)| value(s, d)).collect::<Vec<_>>());
            }
            "block_state" | "block_predicate" if typed.contains('[') => self.block_states(&typed),
            "item_stack" | "item_predicate" if typed.contains('[') => {
                let part = typed.rsplit(['[', ',', '|']).next().unwrap_or_default().trim_start_matches([' ', '!']);
                let inside = typed.matches(['[', '{']).count() == typed.matches([']', '}']).count() + 1;
                if inside && !part.contains('=') {
                    let from = self.r.units.len() - part.chars().count();
                    let items = ids_like("data_component_type", false, part, self.r.around);
                    self.add(from, items);
                }
            }
            _ => {
                let Some(Place { registry, tags, .. }) = place_of(a, name) else { return };
                if typed.contains([' ', '{', '[']) || typed.contains(HOLE) {
                    return;
                }
                let mut items = ids_like(&registry, tags, &typed, self.r.around);
                if matches!(a.kind, "item_slots" | "slot_source") {
                    items.extend(ids_like("slot_range", false, &typed, self.r.around));
                }
                self.add(start, items);
            }
        }
    }

    /// `oak_stairs[facing=` : the states of the block, or the values of one.
    fn block_states(&mut self, typed: &str) {
        let Some((block, inside)) = typed.split_once('[') else { return };
        if inside.contains([']', '{']) {
            return;
        }
        let states = gamedata::block_states(block.strip_prefix("minecraft:").unwrap_or(block), self.target());
        let part = inside.rsplit(',').next().unwrap_or_default().trim_start();
        match part.split_once('=') {
            Some((key, typed)) => {
                let typed = typed.trim_start();
                let from = self.r.units.len() - typed.chars().count();
                let values = states.iter().find(|(k, _)| *k == key.trim()).map(|(_, v)| v.as_slice()).unwrap_or_default();
                self.add(from, values.iter().filter(|v| v.starts_with(typed)).map(|v| value(v, &format!("{key}={v}"))).collect::<Vec<_>>());
            }
            None => {
                let from = self.r.units.len() - part.chars().count();
                let given: Vec<&str> = inside.split(',').filter_map(|p| p.split_once('=')).map(|(k, _)| k.trim()).collect();
                let left = states.iter().filter(|(k, _)| k.starts_with(part) && !given.contains(k));
                self.add(from, left.map(|(k, v)| Suggestion { text: format!("{k}="), filter: (*k).to_owned(), detail: v.join(", "), kind: Kind::Value }).collect::<Vec<_>>());
            }
        }
    }
}

/// How many numbers a position has.
fn coordinates(a: &Argument) -> Option<usize> {
    match a.kind {
        "block_pos" | "vec3" => Some(3),
        "column_pos" | "vec2" | "rotation" => Some(2),
        "angle" => Some(1),
        _ => None,
    }
}

fn word(name: &str, detail: &str) -> Suggestion {
    let detail = if detail.is_empty() { String::new() } else { format!("then {detail}") };
    Suggestion { text: name.to_owned(), filter: name.to_owned(), detail, kind: Kind::Word }
}

fn value(text: &str, detail: &str) -> Suggestion {
    Suggestion { text: text.to_owned(), filter: text.to_owned(), detail: detail.to_owned(), kind: Kind::Value }
}

/// The game modes, for the option of a selector.
pub fn gamemodes() -> &'static [&'static str] {
    GAMEMODES
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> (usize, Vec<String>) {
        at_version("26.4", text)
    }

    fn at_version(version: &str, text: &str) -> (usize, Vec<String>) {
        let around = Around { target: Target::parse(version).unwrap(), others: crate::mods::Others::default(), commands: &["somemod".to_owned()] };
        let mut t = Text::default();
        t.push(text, 0);
        let c = complete(&t, &around);
        (c.replace, c.items.into_iter().map(|i| i.text).collect())
    }

    fn has(text: &str, replace: usize, want: &[&str]) {
        let (n, items) = at(text);
        assert_eq!(n, replace, "{text}: {items:?}");
        for w in want {
            assert!(items.iter().any(|i| i == w), "{text}: {w} is not in {:?}", &items[..items.len().min(30)]);
        }
    }

    #[test]
    fn words_of_commands() {
        has("gi", 2, &["give"]);
        has("", 0, &["give", "execute", "somemod"]);
        has("effect ", 0, &["give", "clear"]);
        has("execute as @a at @s if en", 2, &["entity"]);
        has("execute as @a run effect g", 1, &["give"]);
        assert_eq!(at("effect g").1, ["give"]);
        assert!(!at("s").1.contains(&"stop".to_owned()), "a function cannot stop the server");
    }

    #[test]
    fn ids_of_the_right_kind() {
        has("give @a dia", 3, &["minecraft:diamond", "minecraft:diamond_sword"]);
        has("give @a minecraft:dia", 13, &["minecraft:diamond"]);
        has("effect give @s ", 0, &["minecraft:speed", "minecraft:freezing"]);
        has("attribute @s max_h", 5, &["minecraft:max_health"]);
        has("summon cre", 3, &["minecraft:creeper"]);
        has("execute if block ~ ~ ~ #lo", 3, &["#minecraft:logs"]);
        has("item replace entity @s armor.", 6, &["armor.head"]);
        assert!(!at_version("26.3", "effect give @s ").1.contains(&"minecraft:freezing".to_owned()));
        assert!(!at("give @a zombie_h").1.contains(&"minecraft:zombie".to_owned()));
    }

    #[test]
    fn inside_of_arguments() {
        has("setblock ~ ~ ~ oak_stairs[", 0, &["facing=", "half="]);
        has("setblock ~ ~ ~ minecraft:oak_stairs[facing=north,ha", 2, &["half="]);
        has("setblock ~ ~ ~ oak_stairs[facing=n", 1, &["north"]);
        assert!(!at("setblock ~ ~ ~ oak_stairs[facing=north,").1.contains(&"facing=".to_owned()));
        has("give @a diamond_sword[dam", 3, &["minecraft:damage"]);
        has("tp @s ", 0, &["~ ~ ~", "@a"]);
        has("setblock ~ ", 0, &["~ ~", "~"]);
        has("give ", 0, &["@a", "@s"]);
        assert!(!at("give ").1.contains(&"@e".to_owned()), "only players can be given something");
        has("gamemode cr", 2, &["creative"]);
    }

    #[test]
    fn a_mistake_before_does_not_matter() {
        has("give @a minecraft:dimond ", 0, &[]);
        has("effect give @e[typ=cow] spee", 4, &["minecraft:speed"]);
        has("execute as @x run gi", 2, &["give"]);
    }
}
