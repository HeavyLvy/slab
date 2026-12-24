//! Checks that the ids a program uses exist in the version being built ([`gamedata`]).
//!
//! It runs on the checked program, so constants are already text. An id is looked at where a
//! command takes it (`summon(kind, ..)`), and followed back to where it was written: through
//! parameters, `let`s, lists and results of functions. Two kinds of values are left alone,
//! because they may be something else: a variable that is assigned later, and one the code
//! compares (`if kind == ""`).
//! Text made while the game runs cannot be checked.
//!
//! A server refuses to load a function that names an id it does not have, so these are errors.

use std::collections::{HashMap, HashSet};

use crate::datapack::{ArgPart, DynKey, Hole, IdOrTag, ResourceLocation, SelectorArg, TARGETS, Target};
use crate::diag::{Diagnostic, Span};
use crate::gamedata;
use crate::sema::hir::{Block, CtxClause, Expr, ExprKind, Hir, MethodKind, Stmt};
use crate::syntax::ast::BinOp;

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
type Problem = (String, Option<String>);

/// Checks one id. `uses` are the namespaces of mods and other packs, which slab knows nothing about.
fn check_id(kind: Kind, text: &str, target: Target, uses: &[String]) -> Result<(), Problem> {
    let (registry, noun) = kind.names();
    let id = ResourceLocation::parse(text).map_err(|e| (format!("invalid id: {}", e.message()), None))?;
    let mark = if kind == Kind::EntityTag { "#" } else { "" };
    if id.namespace() != "minecraft" {
        if uses.iter().any(|u| u == id.namespace()) {
            return Ok(());
        }
        let ns = id.namespace();
        return Err((format!("`{mark}{id}` is not from Minecraft, so slab cannot check that it exists"), Some(format!("if it is from a mod or another data pack, say so in Slab.toml under `[project]`: `uses = [\"{ns}\"]`"))));
    }
    let Some(have) = gamedata::versions(registry, id.path()) else {
        let hint = gamedata::nearest(registry, id.path()).map(|n| format!("did you mean `{mark}minecraft:{n}`?"));
        return Err((format!("there is no {noun} `{mark}{id}` in Minecraft"), hint));
    };
    if !have.has(target) {
        let (when, needs) = when(&have.list());
        return Err((format!("the {noun} `{mark}{id}` is only there {when}"), Some(format!("put the use in a block for the versions that have it: `#[minecraft({needs})] {{ .. }}`"))));
    }
    if kind == Kind::Summoned && gamedata::versions("not_summonable", id.path()).is_some_and(|v| v.has(target)) {
        return Err((format!("Minecraft cannot summon a `{id}`"), None));
    }
    Ok(())
}

/// `("since Minecraft 26.4", "\">=26.4\"")`: the versions in words, and as a requirement.
fn when(list: &[Target]) -> (String, String) {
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
fn check_criteria(text: &str, target: Target, uses: &[String]) -> Result<(), Problem> {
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
    check_id(kind, &value.replacen('.', ":", 1), target, uses)
}

/// Every id in the program that is not there in `target`. `uses` is the list of `Slab.toml`.
pub fn check(hir: &Hir, target: Target, uses: &[String]) -> Vec<Diagnostic> {
    let mut flow = Flow::default();
    for (i, f) in hir.fns.iter().enumerate() {
        flow.func = i;
        flow.block(&f.body);
    }
    let mut c = Checker { hir, target, uses, flow, seen: HashSet::new(), out: Vec::new() };
    for o in &hir.objectives {
        c.report(o.module, o.span, check_criteria(&o.criteria, target, uses));
    }
    for (func, span, kind, id) in std::mem::take(&mut c.flow.fixed) {
        c.report(hir.fns[func].module, span, check_id(kind, &id, target, uses));
    }
    for (place, kind) in std::mem::take(&mut c.flow.uses) {
        c.follow(place, kind);
    }
    for (func, name) in std::mem::take(&mut c.flow.bare_particles) {
        c.bare_particle(func, name);
    }
    c.out
}

/// An expression, and the function it is in. With `element`, any element of the list it is.
#[derive(Clone, Copy)]
struct Place<'a> {
    func: usize,
    expr: &'a Expr,
    element: bool,
}

/// Where ids are used, and where the values of variables come from.
#[derive(Default)]
struct Flow<'a> {
    /// The function being read.
    func: usize,
    /// What a variable (function, local) is given where it is declared.
    given: HashMap<(usize, usize), Vec<Place<'a>>>,
    /// What a parameter (function, position) is given by each call.
    passed: HashMap<(usize, usize), Vec<Place<'a>>>,
    returned: HashMap<usize, Vec<&'a Expr>>,
    /// Variables that are assigned after their declaration, or that the code looks into: their first
    /// value may be a mark such as `""`, not an id.
    unsure: HashSet<(usize, usize)>,
    uses: Vec<(Place<'a>, Kind)>,
    /// Ids that are part of a selector or a context block.
    fixed: Vec<(usize, Span, Kind, String)>,
    /// The names of particles without options.
    bare_particles: Vec<(usize, &'a Expr)>,
}

impl<'a> Flow<'a> {
    fn place(&self, expr: &'a Expr) -> Place<'a> {
        Place { func: self.func, expr, element: false }
    }

    fn pass(&mut self, callee: usize, args: &'a [Expr]) {
        for (i, a) in args.iter().enumerate() {
            let from = self.place(a);
            self.passed.entry((callee, i)).or_default().push(from);
        }
    }

    fn examine(&mut self, e: &Expr) {
        if let ExprKind::Local(l) = e.kind {
            self.unsure.insert((self.func, l.0));
        }
    }

    fn block(&mut self, b: &'a Block) {
        b.stmts.iter().for_each(|s| self.stmt(s));
    }

    fn stmt(&mut self, s: &'a Stmt) {
        match s {
            Stmt::Let { local, init } => {
                let from = self.place(init);
                self.given.entry((self.func, local.0)).or_default().push(from);
                self.expr(init);
            }
            Stmt::ForList { var, list, body } => {
                let from = Place { element: true, ..self.place(list) };
                self.given.entry((self.func, var.0)).or_default().push(from);
                self.expr(list);
                self.block(body);
            }
            Stmt::Assign { target, value, .. } => {
                self.examine(target);
                self.expr(target);
                self.expr(value);
            }
            Stmt::If { cond, then, els } => {
                self.expr(cond);
                self.block(then);
                self.block(els);
            }
            Stmt::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            Stmt::Loop { body } | Stmt::Block(body) => self.block(body),
            Stmt::ForRange { start, end, body, .. } => {
                self.expr(start);
                self.expr(end);
                self.block(body);
            }
            Stmt::Return(Some(e)) => {
                self.returned.entry(self.func).or_default().push(e);
                self.expr(e);
            }
            Stmt::Return(None) | Stmt::Break | Stmt::Continue => {}
            Stmt::Context { clauses, body } => {
                for c in clauses {
                    match c {
                        CtxClause::In(id, span) => self.fixed.push((self.func, *span, Kind::Dimension, id.clone())),
                        CtxClause::As(e) | CtxClause::At(e) | CtxClause::RotatedAs(e) => self.expr(e),
                        CtxClause::Positioned(es) | CtxClause::Facing(es) => es.iter().for_each(|e| self.expr(e)),
                        CtxClause::Rotated(es) => es.iter().for_each(|e| self.expr(e)),
                        CtxClause::Align(_) | CtxClause::Anchored(_) => {}
                    }
                }
                self.block(body);
            }
            Stmt::Start { func, args } => {
                self.pass(func.0, args);
                args.iter().for_each(|a| self.expr(a));
            }
            Stmt::Expr(e) => self.expr(e),
        }
    }

    fn expr(&mut self, e: &'a Expr) {
        match &e.kind {
            ExprKind::Call { func, args } => self.pass(func.0, args),
            ExprKind::Builtin { name, args } => self.builtin(name, args),
            ExprKind::Selector(sel, holes) => {
                for a in &sel.args {
                    match a {
                        SelectorArg::Type { id: IdOrTag::Id(id), .. } => self.fixed.push((self.func, e.span, Kind::Entity, id.to_string())),
                        SelectorArg::Type { id: IdOrTag::Tag(id), .. } => self.fixed.push((self.func, e.span, Kind::EntityTag, id.to_string())),
                        SelectorArg::Dynamic { key: DynKey::Type, value, .. } => {
                            if let [ArgPart::Hole(Hole(n))] = value[..]
                                && let Some(value) = holes.get(usize::from(n))
                            {
                                self.uses.push((self.place(value), Kind::Entity));
                            }
                        }
                        _ => {}
                    }
                }
            }
            ExprKind::Binary { op: BinOp::Eq | BinOp::Ne, lhs, rhs } => {
                self.examine(lhs);
                self.examine(rhs);
            }
            ExprKind::Method { kind: MethodKind::StrLen | MethodKind::StrParseInt, recv: looked_at, .. } | ExprKind::Slice { base: looked_at, .. } => self.examine(looked_at),
            ExprKind::Match { scrut, arms } => {
                self.examine(scrut);
                for a in arms {
                    a.guard.iter().chain(&a.value).for_each(|e| self.expr(e));
                    self.block(&a.body);
                }
            }
            _ => {}
        }
        e.for_each_child(&mut |c| self.expr(c));
    }

    fn builtin(&mut self, name: &str, args: &'a [Expr]) {
        let (at, kind) = match name {
            "summon" => (0, Kind::Summoned),
            "particle" => (0, Kind::Particle),
            "effect.give" => (1, Kind::Effect),
            "setblock" => (3, Kind::Block),
            _ => return,
        };
        let Some(id) = args.get(at) else { return };
        self.uses.push((self.place(id), kind));
        if kind == Kind::Particle && !matches!(args.get(1).map(|a| &a.kind), Some(ExprKind::Nbt(_))) {
            self.bare_particles.push((self.func, id));
        }
    }
}

struct Checker<'a> {
    hir: &'a Hir,
    target: Target,
    uses: &'a [String],
    flow: Flow<'a>,
    /// Expressions already followed (by address), so that recursion ends and nothing is said twice.
    seen: HashSet<(*const Expr, bool, Kind)>,
    out: Vec<Diagnostic>,
}

impl<'a> Checker<'a> {
    fn report(&mut self, module: usize, span: Span, result: Result<(), Problem>) {
        if let Err((message, hint)) = result {
            let mut d = Diagnostic::new(message, span).in_file(self.hir.files.get(module).copied().unwrap_or(0));
            d.hint = hint;
            if !self.out.contains(&d) {
                self.out.push(d);
            }
        }
    }

    /// Checks the text an expression can be.
    fn follow(&mut self, Place { func, expr, element }: Place<'a>, kind: Kind) {
        if !self.seen.insert((std::ptr::from_ref(expr), element, kind)) {
            return;
        }
        let same = |expr| Place { func, expr, element };
        let next: Vec<Place> = match &expr.kind {
            ExprKind::Str(id) if !element => {
                let result = check_id(kind, id, self.target, self.uses);
                return self.report(self.hir.fns[func].module, expr.span, result);
            }
            ExprKind::List(items) if element => items.iter().map(|e| Place { func, expr: e, element: false }).collect(),
            ExprKind::Index { base, .. } if !element => vec![Place { func, expr: base, element: true }],
            ExprKind::Match { arms, .. } => arms.iter().filter_map(|a| a.value.as_ref()).map(same).collect(),
            ExprKind::Call { func: callee, .. } => self.flow.returned.get(&callee.0).into_iter().flatten().map(|e| Place { func: callee.0, expr: e, element }).collect(),
            ExprKind::Local(l) => {
                let f = &self.hir.fns[func];
                if self.flow.unsure.contains(&(func, l.0)) {
                    return;
                }
                let declared = self.flow.given.get(&(func, l.0)).into_iter().flatten();
                let passed = f.params.iter().position(|p| p == l).and_then(|i| self.flow.passed.get(&(func, i))).into_iter().flatten();
                // a loop variable is an element of its list, whatever is asked of the variable
                declared.chain(passed).filter(|p| !(p.element && element)).map(|p| Place { element: p.element || element, ..*p }).collect()
            }
            _ => return,
        };
        for p in next {
            self.follow(p, kind);
        }
    }

    /// `particle("minecraft:dust", ..)`: some cannot be shown without saying how.
    fn bare_particle(&mut self, func: usize, name: &Expr) {
        let ExprKind::Str(text) = &name.kind else { return };
        let Ok(id) = ResourceLocation::parse(text) else { return };
        if id.namespace() == "minecraft" && gamedata::versions("particle_with_options", id.path()).is_some_and(|v| v.has(self.target)) {
            let problem = (format!("the particle `{id}` needs options"), Some(format!("they go after the name: `particle(\"{id}\", {{ .. }}, ~, ~, ~)`; https://minecraft.wiki/w/Particle_format lists them")));
            self.report(self.hir.fns[func].module, name.span, Err(problem));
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
        let mut found = check(&hir, Target::parse(version).unwrap(), &uses);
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
        assert_eq!(problems("1.21.1", &[], src), ["`create:cogwheel` is not from Minecraft, so slab cannot check that it exists @\"create:cogwheel\" [if it is from a mod or another data pack, say so in Slab.toml under `[project]`: `uses = [\"create\"]`]"]);
        assert_eq!(problems("1.21.1", &["create"], src), [""; 0]);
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
