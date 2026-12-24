//! Checks that the ids a program uses exist in the version being built ([`gamedata`]).
//!
//! It runs on the checked program, so constants are already text. An id is looked at where a
//! command takes it (`summon(kind, ..)`), and followed back to where it was written (`flow.rs`):
//! through parameters, `let`s, lists and results of functions. Two kinds of values are left alone,
//! because they may be something else: a variable that is assigned later, and one the code
//! compares (`if kind == ""`).
//! Text made while the game runs cannot be checked.
//!
//! A server refuses to load a function that names an id it does not have, so these are errors.

use crate::datapack::{ArgPart, DynKey, Hole, IdOrTag, ResourceLocation, SelectorArg, TARGETS, Target};
use crate::diag::{Diagnostic, Span};
use crate::flow::{Assigned, Flow, Place};
use crate::gamedata;
use crate::mods::{self, Others};
use crate::sema::hir::{CtxClause, Expr, ExprKind, Hir};

/// What an id has to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Block,
    Dimension,
    Effect,
    Entity,
    EntityTag,
    Item,
    /// An entity that `summon` can make.
    Summoned,
    Particle,
    Statistic,
}

impl Kind {
    /// The registry it is in, and what to call it.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Kind::Block => ("block", "block"),
            Kind::Dimension => ("dimension", "dimension"),
            Kind::Effect => ("mob_effect", "effect"),
            Kind::Entity | Kind::Summoned => ("entity_type", "entity type"),
            Kind::EntityTag => ("tags/entity_type", "entity type tag"),
            Kind::Item => ("item", "item"),
            Kind::Particle => ("particle_type", "particle"),
            Kind::Statistic => ("custom_stat", "statistic"),
        }
    }
}

/// A problem without its place.
pub(crate) type Problem = (String, Option<String>);

/// In front of the message of a problem that may be none: it becomes a warning ([`diagnostic`]).
pub(crate) const DOUBT: &str = "\0";

/// The problem as an error, or as a warning when it is a [`DOUBT`].
pub(crate) fn diagnostic(message: &str, hint: Option<String>, span: Span) -> Diagnostic {
    let mut d = match message.strip_prefix(DOUBT) {
        Some(m) => Diagnostic::warning(m, span),
        None => Diagnostic::new(message, span),
    };
    d.hint = hint;
    d
}

/// Checks one id. `others` is what the program uses besides Minecraft.
fn check_id(kind: Kind, text: &str, target: Target, others: Others) -> Result<(), Problem> {
    let (registry, noun) = kind.names();
    check_name(registry, noun, text, target, others)?;
    let id = ResourceLocation::parse(text).map_err(|e| (format!("invalid id: {}", e.message()), None))?;
    if id.namespace() == "minecraft" && kind == Kind::Summoned && gamedata::versions("not_summonable", id.path()).is_some_and(|v| v.has(target)) {
        return Err((format!("Minecraft cannot summon a `{id}`"), None));
    }
    Ok(())
}

/// Checks an id of any registry; `noun` is what to call it.
pub(crate) fn check_name(registry: &str, noun: &str, text: &str, target: Target, others: Others) -> Result<(), Problem> {
    let id = ResourceLocation::parse(text).map_err(|e| (format!("invalid id: {}", e.message()), None))?;
    let mark = if registry.starts_with("tags/") { "#" } else { "" };
    if id.namespace() != "minecraft" {
        return check_other(registry, noun, &format!("{mark}{id}"), &id, target, others);
    }
    let Some(have) = gamedata::versions(registry, id.path()) else {
        let only_packs = matches!(registry, "item_modifier" | "predicate" | "slot_source");
        if !gamedata::has_registry(registry, target) && mark.is_empty() && !only_packs {
            // nothing is known about it: a kind of thing only packs and worlds have
            return Ok(());
        }
        let hint = gamedata::nearest(registry, id.path()).map(|n| format!("did you mean `{mark}minecraft:{n}`?"));
        return Err((format!("there is no {noun} `{mark}{id}` in Minecraft"), hint));
    };
    if !have.has(target) {
        let (when, needs) = when(&have.list());
        return Err((format!("the {noun} `{mark}{id}` is only there {when}"), Some(format!("put the use in a block for the versions that have it: `#[minecraft({needs})] {{ .. }}`"))));
    }
    Ok(())
}

/// An id of a mod or of another pack. `shown` is how to write it.
fn check_other(registry: &str, noun: &str, shown: &str, id: &ResourceLocation, target: Target, others: Others) -> Result<(), Problem> {
    let ns = id.namespace();
    if others.uses.iter().any(|u| u == ns) {
        return Ok(());
    }
    let Some(known) = others.mods_for(target).filter(|m| m.has_namespace(ns)) else {
        let elsewhere: Vec<Target> = others.mods.iter().filter(|(_, m)| m.has_namespace(ns)).map(|(t, _)| *t).collect();
        if let Some(first) = elsewhere.first() {
            let hint = format!("put the use in a block for that version: `#[minecraft(\"{first}\")] {{ .. }}`, or run `slab mods` with the mods for {target}");
            return Err((format!("`{shown}` is from a mod that is only known for Minecraft {first}"), Some(hint)));
        }
        return Err((format!("`{shown}` is not from Minecraft, so slab cannot check that it exists"), Some(format!("if it is from a mod, `slab mods FOLDER` reads the ids of your mods; or allow it unchecked in Slab.toml, under `[project]`: `uses = [\"{ns}\"]`"))));
    };
    let found = known.find(registry, ns, id.path());
    if !matches!(found, mods::Found::No | mods::Found::Unlikely) {
        return Ok(());
    }
    let near = gamedata::nearest_of(known.names(registry).filter(|(n, _)| *n == ns).map(|(_, name)| name), id.path());
    let hint = match near {
        Some(n) => format!("did you mean `{}{ns}:{n}`? If not, `uses = [\"{ns}\"]` in Slab.toml allows it", if shown.starts_with('#') { "#" } else { "" }),
        None => format!("run `slab mods` again if the mods have changed; if it is there but slab does not find it, `uses = [\"{ns}\"]` in Slab.toml allows it"),
    };
    if found == mods::Found::Unlikely {
        return Err((format!("{DOUBT}there is no {noun} `{shown}` in the files of your mods"), Some(hint)));
    }
    Err((format!("there is no {noun} `{shown}` in your mods"), Some(hint)))
}

/// `("since Minecraft 26.4", "\">=26.4\"")`: the versions in words, and as a requirement.
pub(crate) fn when(list: &[Target]) -> (String, String) {
    let all = TARGETS;
    let (first, last) = (list[0], list[list.len() - 1]);
    let unbroken = all.iter().filter(|t| t.version() >= first.version() && t.version() <= last.version()).count() == list.len();
    let (from_start, to_end) = (first == all[0], last == all[all.len() - 1]);
    match (unbroken, from_start, to_end) {
        (true, false, true) => (format!("since Minecraft {first}"), format!("\">={first}\"")),
        (true, true, false) => (format!("up to Minecraft {last}"), format!("\"<={last}\"")),
        (true, false, false) if list.len() > 1 => (format!("from Minecraft {first} to {last}"), format!("\">={first}\", \"<={last}\"")),
        _ => (format!("in Minecraft {}", list.iter().map(|t| t.name).collect::<Vec<_>>().join(", ")), format!("\"{first}\"")),
    }
}

/// What a scoreboard objective counts: `deathCount`, `teamkill.red`, `minecraft.mined:minecraft.stone`.
pub(crate) fn check_criteria(text: &str, target: Target, others: Others) -> Result<(), Problem> {
    const SIMPLE: [&str; 11] = ["dummy", "trigger", "deathCount", "playerKillCount", "totalKillCount", "health", "food", "air", "armor", "xp", "level"];
    const COLORS: [&str; 16] = ["black", "dark_blue", "dark_green", "dark_aqua", "dark_red", "dark_purple", "gold", "gray", "dark_gray", "blue", "green", "aqua", "red", "light_purple", "yellow", "white"];
    let unknown = |hint: Option<&str>| Err((format!("there is nothing called `{text}` for an objective to count"), hint.map(|h| format!("did you mean `{h}`?"))));
    if SIMPLE.contains(&text) {
        return Ok(());
    }
    if let Some((what, color)) = text.split_once('.')
        && matches!(what, "teamkill" | "killedByTeam")
    {
        return if COLORS.contains(&color) { Ok(()) } else { Err((format!("there is no team color `{color}`"), gamedata::nearest_of(COLORS.into_iter(), color).map(|c| format!("did you mean `{what}.{c}`?")))) };
    }
    // a statistic: both ids have a `.` where ids usually have a `:`, and `minecraft.` can be left out
    let Some((stat, value)) = text.split_once(':') else { return unknown(gamedata::nearest_of(SIMPLE.into_iter(), text)) };
    let kind = match stat.strip_prefix("minecraft.").unwrap_or(stat) {
        "mined" => Kind::Block,
        "crafted" | "used" | "broken" | "picked_up" | "dropped" => Kind::Item,
        "killed" | "killed_by" => Kind::Entity,
        "custom" => Kind::Statistic,
        _ => return unknown(None),
    };
    check_id(kind, &value.replacen('.', ":", 1), target, others)
}

/// Every id in the program that is not there in `target`. `others` is what the program uses besides it.
pub fn check(hir: &Hir, target: Target, others: Others) -> Vec<Diagnostic> {
    let mut found = Found::default();
    let mut dimensions: Vec<(usize, Span, &str)> = Vec::new();
    let flow = Flow::read(hir, &mut |p| found.look(p), &mut |func, clause| {
        if let CtxClause::In(id, span) = clause {
            dimensions.push((func, *span, id));
        }
    });
    let mut out: Vec<Diagnostic> = Vec::new();
    let mut report = |module: usize, span: Span, result: Result<(), Problem>| {
        if let Err((message, hint)) = result {
            let d = diagnostic(&message, hint, span).in_file(hir.files.get(module).copied().unwrap_or(0));
            if !out.contains(&d) {
                out.push(d);
            }
        }
    };
    for o in &hir.objectives {
        report(o.module, o.span, check_criteria(&o.criteria, target, others));
    }
    for (func, span, id) in dimensions {
        report(hir.fns[func].module, span, check_id(Kind::Dimension, id, target, others));
    }
    for (func, span, kind, id) in &found.fixed {
        report(hir.fns[*func].module, *span, check_id(*kind, id, target, others));
    }
    for (place, kind) in &found.uses {
        for origin in flow.trace(hir, *place, Assigned::Stop) {
            if let ExprKind::Str(id) = &origin.expr.kind {
                report(hir.fns[origin.func].module, origin.expr.span, check_id(*kind, id, target, others));
            }
        }
    }
    for p in &found.bare_particles {
        report(hir.fns[p.func].module, p.expr.span, check_bare_particle(p.expr, target));
    }
    out
}

/// `particle("minecraft:dust", ..)`: some cannot be shown without saying how.
fn check_bare_particle(name: &Expr, target: Target) -> Result<(), Problem> {
    let ExprKind::Str(text) = &name.kind else { return Ok(()) };
    let Ok(id) = ResourceLocation::parse(text) else { return Ok(()) };
    if id.namespace() == "minecraft" && gamedata::versions("particle_with_options", id.path()).is_some_and(|v| v.has(target)) {
        return Err((format!("the particle `{id}` needs options"), Some(format!("they go after the name: `particle(\"{id}\", {{ .. }}, ~, ~, ~)`; https://minecraft.wiki/w/Particle_format lists them"))));
    }
    Ok(())
}

/// Where a program names ids.
#[derive(Default)]
struct Found<'a> {
    uses: Vec<(Place<'a>, Kind)>,
    /// Ids that are part of a selector.
    fixed: Vec<(usize, Span, Kind, String)>,
    /// The names of particles without options.
    bare_particles: Vec<Place<'a>>,
}

impl<'a> Found<'a> {
    fn look(&mut self, at: Place<'a>) {
        match &at.expr.kind {
            ExprKind::Builtin { name, args } => self.builtin(name, args, at),
            ExprKind::Selector(sel, holes) => {
                for a in &sel.args {
                    match a {
                        SelectorArg::Type { id: IdOrTag::Id(id), .. } => self.fixed.push((at.func, at.expr.span, Kind::Entity, id.to_string())),
                        SelectorArg::Type { id: IdOrTag::Tag(id), .. } => self.fixed.push((at.func, at.expr.span, Kind::EntityTag, id.to_string())),
                        SelectorArg::Dynamic { key: DynKey::Type, value, .. } => {
                            if let [ArgPart::Hole(Hole(n))] = value[..]
                                && let Some(expr) = holes.get(usize::from(n))
                            {
                                self.uses.push((Place { expr, ..at }, Kind::Entity));
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn builtin(&mut self, name: &str, args: &'a [Expr], at: Place<'a>) {
        let (i, kind) = match name {
            "summon" => (0, Kind::Summoned),
            "particle" => (0, Kind::Particle),
            "effect.give" => (1, Kind::Effect),
            "setblock" => (3, Kind::Block),
            _ => return,
        };
        let Some(expr) = args.get(i) else { return };
        self.uses.push((Place { expr, ..at }, kind));
        if kind == Kind::Particle && !matches!(args.get(1).map(|a| &a.kind), Some(ExprKind::Nbt(_))) {
            self.bare_particles.push(Place { expr, ..at });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problems(version: &str, uses: &[&str], src: &str) -> Vec<String> {
        let program = crate::syntax::parse(src).unwrap_or_else(|e| panic!("{}: {src}", e.message));
        let hir = crate::sema::check(&program).unwrap_or_else(|r| panic!("{:?}", r.errors)).hir;
        let uses: Vec<String> = uses.iter().map(|u| (*u).to_owned()).collect();
        let mut found = check(&hir, Target::parse(version).unwrap(), Others { uses: &uses, mods: &[] });
        found.sort_by_key(|d| d.span.start);
        found.into_iter().map(|d| format!("{} @{}{}", d.message, &src[d.span.start as usize..d.span.end as usize], d.hint.map(|h| format!(" [{h}]")).unwrap_or_default())).collect()
    }

    fn body(version: &str, body: &str) -> Vec<String> {
        problems(version, &[], &format!("import game::*;\nfn f() {{ {body} }}"))
    }

    #[test]
    fn the_library_uses_ids_every_version_has() {
        for t in TARGETS {
            assert_eq!(body(t.name, ""), [""; 0], "{t}");
        }
    }

    #[test]
    fn a_misspelled_id_is_an_error() {
        assert_eq!(body("26.4", "summon(\"minecraft:cwo\", 0, 0, 0);"), ["there is no entity type `minecraft:cwo` in Minecraft @\"minecraft:cwo\" [did you mean `minecraft:cow`?]"]);
        assert_eq!(body("26.4", "setblock(0, 0, 0, \"stnoe\");"), ["there is no block `minecraft:stnoe` in Minecraft @\"stnoe\" [did you mean `minecraft:stone`?]"]);
        assert_eq!(body("26.4", "effect::give(@s, \"minecraft:zzzzzz\", 1s, 0);"), ["there is no effect `minecraft:zzzzzz` in Minecraft @\"minecraft:zzzzzz\""]);
        assert_eq!(body("26.4", "in \"minecraft:nether\" { say(\"x\"); }"), ["there is no dimension `minecraft:nether` in Minecraft @\"minecraft:nether\" [did you mean `minecraft:the_nether`?]"]);
        assert_eq!(body("26.4", "kill(@e[type=zombi]); kill(@e[type=!#minecraft:undeda]);").len(), 2);
        assert_eq!(body("26.4", "summon(\"cow\", 0, 0, 0); setblock(0, 0, 0, \"minecraft:stone\"); kill(@e[type=#minecraft:undead]); in \"the_end\" { say(\"x\"); }"), [""; 0]);
    }

    #[test]
    fn ids_of_some_versions() {
        let freeze = "effect::give(@s, \"minecraft:freezing\", 1s, 0);";
        assert_eq!(body("26.4", freeze), [""; 0]);
        assert_eq!(body("26.3", freeze), ["the effect `minecraft:freezing` is only there since Minecraft 26.4 @\"minecraft:freezing\" [put the use in a block for the versions that have it: `#[minecraft(\">=26.4\")] { .. }`]"]);
        assert!(body("26.4", "particle(\"minecraft:item_snowball\", ~, ~, ~);")[0].contains("only there up to Minecraft 26.3"));
        assert_eq!(when(&TARGETS[1..]), ("since Minecraft 26.1".into(), "\">=26.1\"".into()));
        assert_eq!(when(&TARGETS[..2]), ("up to Minecraft 26.1".into(), "\"<=26.1\"".into()));
        assert_eq!(when(&TARGETS[1..3]), ("from Minecraft 26.1 to 26.2".into(), "\">=26.1\", \"<=26.2\"".into()));
        assert_eq!(when(&TARGETS[1..2]), ("in Minecraft 26.1".into(), "\"26.1\"".into()));
        assert_eq!(when(&[TARGETS[0], TARGETS[3]]).0, "in Minecraft 1.21.1, 26.3");
    }

    #[test]
    fn ids_are_followed_to_where_they_are_written() {
        let call = "import game::*;\nfn make(kind: str) { summon(kind, 0, 0, 0); }\nfn twice(k: str) { make(k); make(k); }\nfn f() { twice(\"minecraft:cwo\"); twice(\"minecraft:pig\"); }";
        assert_eq!(problems("26.4", &[], call).len(), 1);
        assert_eq!(body("26.4", "let k = \"cwo\"; summon(k, 0, 0, 0);").len(), 1);
        assert_eq!(body("26.4", "for k in [\"cow\", \"cwo\", \"pgi\"] { summon(k, 0, 0, 0); }").len(), 2);
        assert_eq!(body("26.4", "let ks = [\"cow\", \"cwo\"]; let i = 0; summon(ks[i], 0, 0, 0);").len(), 1);
        assert_eq!(body("26.4", "let n = 1; summon(match n { 1 => \"cwo\", _ => \"cow\" }, 0, 0, 0);").len(), 1);
        assert_eq!(body("26.4", "let k = \"zombi\"; kill(@e[type=$k]);").len(), 1);
        let result = "import game::*;\nfn kind(n: int) -> str { if n == 0 { return \"cwo\"; } return \"cow\"; }\nfn f() { summon(kind(1), 0, 0, 0); }";
        assert_eq!(problems("26.4", &[], result).len(), 1);
        let constant = "import game::*;\nconst KIND: str = \"cwo\";\nfn f() { summon(KIND, 0, 0, 0); }";
        assert_eq!(problems("26.4", &[], constant).len(), 1);
        let recursive = "import game::*;\nfn again(k: str, n: int) { summon(k, 0, 0, 0); if n > 0 { again(k, n - 1); } }\nfn f() { again(\"cwo\", 3); }";
        assert_eq!(problems("26.4", &[], recursive).len(), 1);
    }

    #[test]
    fn a_value_that_may_be_something_else_is_left_alone() {
        let mark = "import game::*;\nfn make(kind: str) { if kind == \"\" { return; } summon(kind, 0, 0, 0); }\nfn f() { make(\"\"); }";
        assert_eq!(problems("26.4", &[], mark), [""; 0]);
        assert_eq!(body("26.4", "let mut k = \"\"; k = \"cow\"; summon(k, 0, 0, 0);"), [""; 0]);
        assert_eq!(body("26.4", "let n = 3; summon(f\"pig{n}\", 0, 0, 0);"), [""; 0]);
    }

    #[test]
    fn other_packs_have_to_be_named() {
        let src = "import game::*;\nfn f() { setblock(0, 0, 0, \"create:cogwheel\"); }";
        assert_eq!(problems("1.21.1", &[], src), ["`create:cogwheel` is not from Minecraft, so slab cannot check that it exists @\"create:cogwheel\" [if it is from a mod, `slab mods FOLDER` reads the ids of your mods; or allow it unchecked in Slab.toml, under `[project]`: `uses = [\"create\"]`]"]);
        assert_eq!(problems("1.21.1", &["create"], src), [""; 0]);
    }

    #[test]
    fn ids_of_mods() {
        let mods = [(Target::parse("1.21.1").unwrap(), std::sync::Arc::new(crate::mods::Mods::parse("block create cogwheel shaft\nitem create wrench\n")))];
        let found = |version: &str, id: &str| {
            check_name("block", "block", id, Target::parse(version).unwrap(), Others { uses: &[], mods: &mods }).err().map(|(m, h)| format!("{m} [{}]", h.unwrap_or_default()))
        };
        assert_eq!(found("1.21.1", "create:cogwheel"), None);
        assert_eq!(found("1.21.1", "create:cogwhel").unwrap(), "there is no block `create:cogwhel` in your mods [did you mean `create:cogwheel`? If not, `uses = [\"create\"]` in Slab.toml allows it]");
        let doubt = check_name("entity_type", "entity type", "create:contraptoin", Target::parse("1.21.1").unwrap(), Others { uses: &[], mods: &mods }).unwrap_err();
        assert_eq!(diagnostic(&doubt.0, doubt.1, Span::default()).severity, crate::diag::Severity::Warning);
        assert!(found("1.21.1", "create:zzzzzzzzz").unwrap().contains("run `slab mods` again"));
        assert!(found("1.21.1", "other:thing").unwrap().contains("is not from Minecraft"));
        assert!(found("26.4", "create:cogwheel").unwrap().starts_with("`create:cogwheel` is from a mod that is only known for Minecraft 1.21.1 [put the use in a block for that version: `#[minecraft(\"1.21.1\")] { .. }`"));
    }

    #[test]
    fn what_the_game_refuses_although_it_exists() {
        assert_eq!(body("26.4", "summon(\"minecraft:player\", 0, 0, 0);"), ["Minecraft cannot summon a `minecraft:player` @\"minecraft:player\""]);
        assert_eq!(body("26.4", "kill(@e[type=player]);"), [""; 0]);
        assert!(body("26.4", "particle(\"minecraft:dust\", ~, ~, ~);")[0].starts_with("the particle `minecraft:dust` needs options"));
        assert_eq!(body("26.4", "particle(\"minecraft:dust\", { color: [1.0, 0.0, 0.0], scale: 1.0 }, ~, ~, ~); particle(\"flame\", ~, ~, ~);"), [""; 0]);
    }

    #[test]
    fn objectives() {
        let of = |criteria: &str| problems("26.4", &[], &format!("objective o = \"{criteria}\";"));
        for good in ["dummy", "deathCount", "xp", "teamkill.dark_red", "minecraft.mined:minecraft.stone", "minecraft.custom:minecraft.jump", "killed:zombie", "minecraft.used:minecraft.diamond_sword"] {
            assert_eq!(of(good), [""; 0], "{good}");
        }
        assert_eq!(of("deathcount"), ["there is nothing called `deathcount` for an objective to count @\"deathcount\" [did you mean `deathCount`?]"]);
        assert!(of("minecraft.mined:minecraft.stnoe")[0].starts_with("there is no block `minecraft:stnoe`"));
        assert!(of("minecraft.custom:minecraft.jmup")[0].contains("did you mean `minecraft:jump`?"));
        assert!(of("teamkill.rde")[0].contains("did you mean `teamkill.red`?"));
    }
}
