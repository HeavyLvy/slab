//! Completion for commands and ids: in `/give @a dia`, in the text of `run_command`, and where one
//! of slab's functions takes an id (`summon("minecraft:cr`). What fits comes from the compiler
//! (`slab::command_text::complete`); this file finds where the cursor is.

use slab::command_text::complete::{Kind, Suggestion, complete, ids_like};
use slab::command_text::{Around, Hole, Text};
use slab::commands::Outside;
use slab::datapack::Target;
use slab::diag::Span;
use slab::syntax::token::{CPart, Tok, Token};

use crate::resolve::Item;
use crate::state::ProjectState;

/// Where the cursor is.
#[derive(Debug, PartialEq)]
pub enum Place {
    /// In a `/command`: the pieces of it up to the cursor.
    Command(Vec<CPart>),
    /// In the text of a `run_command`.
    Text(String),
    /// In an id: the registry, whether tags fit too, and what is typed so far.
    Id { registry: &'static str, tags: bool, typed: String },
}

/// What is being typed at `offset`, when it is a command or an id.
pub fn place(text: &str, offset: usize) -> Option<Place> {
    let before = text.get(..offset)?;
    // a `;` ends the command where the cursor is, and a quote the text
    let tokens = lex(&format!("{before};"));
    if let [.., Token { tok: Tok::Command(parts), span }, Token { tok: Tok::Semi, .. }] = tokens.as_slice()
        && span.end as usize == before.len()
    {
        return Some(Place::Command(parts.clone()));
    }
    if let Some(typed) = selector_type(before) {
        return Some(Place::Id { registry: "entity_type", tags: true, typed });
    }
    let closed = lex(&format!("{before}\""));
    let (last, rest) = closed.split_last()?;
    let Tok::Str(typed) = &last.tok else { return None };
    if last.span.end as usize != before.len() + 1 || text[last.span.start as usize..].starts_with('f') {
        return None;
    }
    let id = |registry, tags| Some(Place::Id { registry, tags, typed: typed.clone() });
    match rest.last().map(|t| &t.tok) {
        Some(Tok::Ident(w)) if w == "in" => return id("dimension", false),
        Some(Tok::Kw(k)) if k.as_str() == "in" => return id("dimension", false),
        _ => {}
    }
    let (function, argument) = call(rest)?;
    match (function, argument) {
        ("run_command", 0) => Some(Place::Text(typed.clone())),
        ("summon", 0) => id("entity_type", false),
        ("setblock", 3) => id("block", false),
        ("particle", 0) => id("particle_type", false),
        ("give", 1) => id("mob_effect", false),
        _ => None,
    }
}

/// The tokens without the end of the file.
fn lex(text: &str) -> Vec<Token> {
    let (mut tokens, _) = slab::syntax::lexer::lex_tolerant(text);
    tokens.pop();
    tokens
}

/// The function whose arguments the end of `tokens` is in, and which argument it is.
fn call(tokens: &[Token]) -> Option<(&str, usize)> {
    let (mut depth, mut argument) = (0, 0);
    for (i, t) in tokens.iter().enumerate().rev() {
        match t.tok {
            Tok::RParen | Tok::RBracket | Tok::RBrace => depth += 1,
            Tok::LParen if depth == 0 => {
                return match &tokens.get(i.checked_sub(1)?)?.tok {
                    Tok::Ident(name) => Some((name, argument)),
                    _ => None,
                };
            }
            Tok::LParen | Tok::LBracket | Tok::LBrace => depth -= 1,
            Tok::Comma if depth == 0 => argument += 1,
            Tok::Semi => return None,
            _ => {}
        }
        if depth < 0 {
            return None;
        }
    }
    None
}

/// `@e[type=!zom`: what is typed of the entity type.
fn selector_type(before: &str) -> Option<String> {
    match crate::selector::context(before, before.len())? {
        crate::selector::Ctx::Value { key } if key == "type" => {
            let value = before.rsplit('=').next()?.trim_start_matches([' ', '!']);
            (!value.contains([' ', '"', '$'])).then(|| value.to_owned())
        }
        _ => None,
    }
}

/// The items for the cursor; `None` when it is in neither a command nor an id.
pub fn items(state: &ProjectState, text: &str, offset: usize) -> Option<Vec<Item>> {
    let place = place(text, offset)?;
    // the newest version of the project, as for hover
    let target = slab::compile::targets_for(&state.root).last().copied().unwrap_or_default();
    Some(items_for(place, target, &slab::compile::outside_for(&state.root), text, offset))
}

fn items_for(place: Place, target: Target, outside: &Outside, text: &str, offset: usize) -> Vec<Item> {
    let around = Around { target, others: outside.others(), commands: &outside.commands };
    let command = |t: &Text| {
        let c = complete(t, &around);
        (c.replace, c.items)
    };
    let (replace, found) = match place {
        Place::Command(parts) => {
            let mut t = Text::default();
            for p in parts {
                match p {
                    CPart::Text { text, start } => t.push(&text, start as u32),
                    CPart::Value { start, .. } => t.push_hole(Hole::Text, 0, Span::new(start, start)),
                }
            }
            command(&t)
        }
        Place::Text(typed) => {
            let mut t = Text::default();
            t.push(&typed, 0);
            command(&t)
        }
        Place::Id { registry, tags, typed } => (typed.chars().count(), ids_like(registry, tags, &typed, &around)),
    };
    // the characters before the cursor that the item replaces, in bytes
    let from = text[..offset].char_indices().rev().take(replace).last().map_or(offset, |(i, _)| i);
    found.into_iter().map(|s| item(s, (from, offset))).collect()
}

fn item(s: Suggestion, replace: (usize, usize)) -> Item {
    let kind = match s.kind {
        Kind::Word => 14,
        Kind::Id => 21,
        Kind::Value => 12,
    };
    Item { label: s.text, kind, detail: Some(s.detail).filter(|d| !d.is_empty()), docs: None, insert: None, replace: Some((replace, s.filter)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(before: &str) -> Option<Place> {
        // what is behind the cursor does not matter
        place(&format!("{before}\n    let x = 1;\n}}\n"), before.len())
    }

    fn id(registry: &'static str, tags: bool, typed: &str) -> Option<Place> {
        Some(Place::Id { registry, tags, typed: typed.into() })
    }

    #[test]
    fn finds_commands() {
        let text = |t: &str, start: usize| Some(Place::Command(vec![CPart::Text { text: t.into(), start }]));
        assert_eq!(at("fn f() {\n    /give @a dia"), text("give @a dia", 14));
        assert_eq!(at("fn f() { let r = /da"), text("da", 18));
        assert_eq!(at("fn f() { /setblock ~ ~ ~ oak_stairs[fac"), text("setblock ~ ~ ~ oak_stairs[fac", 10));
        assert!(matches!(at("fn f() { /give $(who) sto"), Some(Place::Command(p)) if p.len() == 3));
        assert!(matches!(at("fn f() {\n    /give @a dia\n    say(\"x\n    /kill @"), Some(Place::Command(_))), "after unfinished lines");
        assert_eq!(at("fn f() { /say hi; let a = b"), None);
        assert_eq!(at("fn f() { let a = b /c"), None, "a division");
        assert_eq!(at("fn f() { /give @a stone $(cou"), None, "an expression");
        assert_eq!(at("fn f() { run_command(\"give @a dia"), Some(Place::Text("give @a dia".into())));
    }

    #[test]
    fn finds_ids() {
        assert_eq!(at("fn f() { summon(\"minecraft:cr"), id("entity_type", false, "minecraft:cr"));
        assert_eq!(at("fn f() { setblock(~, ~ + (1), ~, \"sto"), id("block", false, "sto"));
        assert_eq!(at("fn f() { effect::give(@a[tag=x], \""), id("mob_effect", false, ""));
        assert_eq!(at("fn f() { in \"the_"), id("dimension", false, "the_"));
        assert_eq!(at("fn f() { kill(@e[type=zom"), id("entity_type", true, "zom"));
        assert_eq!(at("fn f() { kill(@e[tag=a, type=!#und"), id("entity_type", true, "#und"));
        assert_eq!(at("fn f() { say(\"mine"), None);
        assert_eq!(at("fn f() { setblock(\"sto"), None);
        assert_eq!(at("fn f() { kill(@e[tag=zom"), None);
    }

    #[test]
    fn an_item_replaces_what_is_typed() {
        let src = "fn f() { summon(\"cre";
        let found = items_for(at(src).unwrap(), Target::LATEST, &Outside::default(), src, src.len());
        let creeper = found.iter().find(|i| i.label == "minecraft:creeper").unwrap();
        assert_eq!(creeper.replace, Some(((src.len() - 3, src.len()), "creeper".into())));
    }
}
