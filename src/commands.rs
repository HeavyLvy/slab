//! Checks the commands of a program: `/give @a stone $(count)` and the text of `run_command`.
//! `command_text.rs` reads the text; this file finds it.
//!
//! For `run_command`, slab has to know which command it is: the text starts with the command's name,
//! wherever it was written (`flow.rs` follows it back). Text that is only known while the game runs
//! goes through `command::parse` first, which asks the game.

use std::sync::Arc;

use crate::command_text::{self, Around, Hole, Problem, Text};
use crate::datapack::Target;
use crate::diag::{Diagnostic, Span};
use crate::flow::{Assigned, Flow, Origin, Place};
use crate::ids;
use crate::mods::{Mods, Others};
use crate::sema::hir::{Expr, ExprKind, FormatPart, Hir, MethodKind};
use crate::sema::ty::Ty;
use crate::syntax::ast::BinOp;

/// The first word of some text, when it is written in the program: `give` of
/// `f"give @a {item}"`. `None` when it is only known in game.
pub fn first_word(e: &Expr) -> Option<&str> {
    /// The text it starts with, and whether that is all of it.
    fn start(e: &Expr) -> Option<(&str, bool)> {
        match &e.kind {
            ExprKind::Str(s) => Some((s, true)),
            ExprKind::Format(parts) => {
                let (text, whole) = match parts.first()? {
                    FormatPart::Lit(s) => (s.as_str(), true),
                    FormatPart::Expr(e) => start(e)?,
                };
                Some((text, whole && parts.len() == 1))
            }
            ExprKind::Binary { op: BinOp::Add, lhs, .. } => Some((start(lhs)?.0, false)),
            _ => None,
        }
    }
    let (text, whole) = start(e)?;
    // without a space, what follows could still belong to the word
    let word = match text.split_once(' ') {
        Some((word, _)) => word,
        None if whole => text,
        None => return None,
    };
    (!word.is_empty()).then_some(word)
}

/// The builtin behind `/give @a stone $(count)`: its arguments are the pieces of the command, text
/// and values.
pub const SLASH: &str = "/";

/// What a program may use besides Minecraft itself, from `Slab.toml`.
#[derive(Clone, Debug, Default)]
pub struct Outside {
    /// Namespaces of mods and other packs: `uses`.
    pub uses: Vec<String>,
    /// Commands of mods: `commands`.
    pub commands: Vec<String>,
    /// The namespace of the pack itself.
    pub namespace: String,
    /// The ids of mods, from `mods-<version>.txt`.
    pub mods: Vec<(Target, Arc<Mods>)>,
}

impl Outside {
    pub fn others(&self) -> Others<'_> {
        Others { uses: &self.uses, mods: &self.mods }
    }
}

/// Checks every command that is written in the program, for one version.
pub fn check(hir: &Hir, target: Target, outside: &Outside) -> Vec<Diagnostic> {
    let mut calls: Vec<Place> = Vec::new();
    let mut slashes: Vec<Place> = Vec::new();
    let flow = Flow::read(
        hir,
        &mut |p| {
            if let ExprKind::Builtin { name, args } = &p.expr.kind {
                match (*name, args.first()) {
                    ("run_command", Some(text)) => calls.push(Place { expr: text, ..p }),
                    (SLASH, _) => slashes.push(p),
                    _ => {}
                }
            }
        },
        &mut |_, _| {},
    );
    let mut own = outside.uses.clone();
    own.push(outside.namespace.clone());
    let others = Others { uses: &own, mods: &outside.mods };
    let around = Around { target, others, commands: &outside.commands };
    let file = |func: usize| hir.files.get(hir.fns[func].module).copied().unwrap_or(0);
    let mut out: Vec<Diagnostic> = Vec::new();
    let mut report = |func: usize, d: Diagnostic| {
        let d = d.in_file(file(func));
        if !out.contains(&d) {
            out.push(d);
        }
    };
    let problem = |p: Problem| ids::diagnostic(&p.message, p.hint, p.span);
    for call in calls {
        let origins = flow.trace(hir, call, Assigned::Follow);
        if !origins.iter().all(known) {
            let hint = "ask the game whether it is one: `match command::parse(text) { Ok(cmd) => { run_command(cmd); } Err(_) => { .. } }`";
            report(call.func, Diagnostic::new("slab cannot tell which command this is: the text is only known while the game runs", call.expr.span).hint(hint));
            continue;
        }
        for origin in origins.iter().filter(|o| !is_parsed(o.expr) && !o.expr.ty.is_error()) {
            let mut text = Text::default();
            add_text(origin.expr, origin.expr.span, &mut text);
            if origin.open {
                text.push_hole(Hole::Anything, 0, origin.expr.span);
            }
            let verdict = command_text::check(&text, &around);
            for p in verdict.problem.into_iter().chain(verdict.doubts) {
                report(origin.func, problem(p));
            }
        }
    }
    for at in slashes {
        let ExprKind::Builtin { args, .. } = &at.expr.kind else { continue };
        if args.iter().any(|a| a.ty.is_error()) {
            continue;
        }
        let mut text = Text::default();
        for (i, a) in args.iter().enumerate() {
            match &a.kind {
                ExprKind::Str(s) if (a.span.end - a.span.start) as usize == s.len() => text.push(s, a.span.start),
                ExprKind::Str(s) => text.push_at(s, a.span),
                _ if is_parsed(a) => text.push_hole(Hole::Command, i, a.span),
                ExprKind::Method { kind: MethodKind::Intrinsic("entity.selector"), .. } => text.push_hole(Hole::Entity, i, a.span),
                _ if a.ty == Ty::Int => text.push_hole(Hole::Int, i, a.span),
                _ => text.push_hole(Hole::Text, i, a.span),
            }
        }
        let verdict = command_text::check(&text, &around);
        for p in verdict.problem.into_iter().chain(verdict.doubts) {
            report(at.func, problem(p));
        }
        // `$(item)` where an item goes: follow it back, as for slab's own functions
        for name in verdict.names {
            for origin in flow.trace(hir, Place { expr: &args[name.hole], ..at }, Assigned::Stop) {
                let ExprKind::Str(id) = &origin.expr.kind else { continue };
                if let Err((message, hint)) = ids::check_name(&name.registry, &name.noun, id, target, others) {
                    report(origin.func, problem(Problem { span: origin.expr.span, message, hint }));
                }
            }
        }
    }
    out
}

/// The text of a `run_command`. A value in it can be several arguments.
fn add_text(e: &Expr, whole: Span, out: &mut Text) {
    match &e.kind {
        // written as it is, between two quotes
        ExprKind::Str(s) if (e.span.end - e.span.start) as usize == s.len() + 2 => out.push(s, e.span.start + 1),
        ExprKind::Str(s) => out.push_at(s, e.span),
        ExprKind::Format(parts) => {
            for p in parts {
                match p {
                    FormatPart::Lit(s) => out.push_at(s, whole),
                    FormatPart::Expr(e) => add_text(e, whole, out),
                }
            }
        }
        ExprKind::Binary { op: BinOp::Add, lhs, rhs } => {
            add_text(lhs, whole, out);
            add_text(rhs, whole, out);
        }
        ExprKind::Int(n) => out.push_at(&n.to_string(), whole),
        _ => out.push_hole(if e.ty == Ty::Int { Hole::Int } else { Hole::Anything }, 0, whole),
    }
}

/// Whether the command is written in the program, or was parsed.
fn known(origin: &Origin) -> bool {
    if origin.expr.ty.is_error() {
        return true;
    }
    // text that grows could still change a word that has no space behind it
    let ends = !origin.open || !matches!(&origin.expr.kind, ExprKind::Str(s) if !s.contains(' '));
    is_parsed(origin.expr) || first_word(origin.expr).is_some() && ends
}

/// `run_command(cmd)` with a `Command` reads its text (`Checker::command_operand`).
fn is_parsed(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Field { name, .. } if name == PARSED_TEXT)
}

/// The field of `Command` that has its text. Only the library can read it by name, so in a
/// checked program it always is the text of a command the game accepted.
pub const PARSED_TEXT: &str = "accepted";

#[cfg(test)]
mod tests {
    use super::*;

    fn unknown(body: &str) -> usize {
        let src = format!("import game::*;\nglobal G: str = \"say hi\";\nstruct S {{ text: str }}\n{body}");
        let program = crate::syntax::parse(&src).unwrap_or_else(|e| panic!("{}: {src}", e.message));
        let hir = crate::sema::check(&program).unwrap_or_else(|r| panic!("{body}: {:?}", r.errors)).hir;
        check(&hir, Target::LATEST, &Outside::default()).iter().filter(|d| d.message.contains("cannot tell")).count()
    }

    /// The problems of a function body: the message, and the text it points to.
    fn problems(body: &str) -> Vec<(String, String)> {
        let src = format!("import game::*;\nfn spawn(kind: str) {{ /summon $(kind) ~ ~ ~; }}\nfn f(n: int, s: str, boss: Entity, cmd: Command) {{ {body} }}");
        let program = crate::syntax::parse(&src).unwrap_or_else(|e| panic!("{}: {src}", e.message));
        let hir = crate::sema::check(&program).unwrap_or_else(|r| panic!("{body}: {:?}", r.errors)).hir;
        let outside = Outside { uses: vec!["create".into()], commands: vec!["somemod".into()], namespace: "t".into(), mods: Vec::new() };
        check(&hir, Target::LATEST, &outside).into_iter().map(|d| (d.message, src[d.span.start as usize..d.span.end as usize].to_owned())).collect()
    }

    #[test]
    fn commands_that_are_right() {
        for good in [
            "/say hi;",
            "/say it's fine :) (really;",
            "/give @a minecraft:diamond_sword $(n);",
            "/give @a $(s) $(n);",
            "/tp $(boss) ~ ~$(n) ~;",
            "/data merge entity $(boss) {CustomName:\"a;b\",Tags:[\"$(s)\"]};",
            "/data merge entity $(boss) {\n    NoAI: 1b,\n    Tags: [\"a\"],\n};",
            "/execute as @a run $(cmd);",
            "/function t:anything;",
            "/somemod whatever {;",
            "/setblock ~ ~ ~ create:cogwheel;",
            "let hit = /damage @s 4 minecraft:freeze; if hit.is_ok() { /say ow; }",
            "spawn(\"minecraft:cow\");",
            "run_command(\"time set day\"); run_command(f\"tp @s {s}\"); run_command(f\"tp @s {n} {n} {n}\");",
        ] {
            assert_eq!(problems(good), [], "{good}");
        }
    }

    #[test]
    fn mistakes_point_to_the_place() {
        for (bad, message, at) in [
            ("/give @a minecraft:dimond;", "there is no item `minecraft:dimond`", "minecraft:dimond"),
            ("/give @a $(n);", "expected an item", "n"),
            ("/tp $(boss) 1 2;", "expected 3 coordinates", "1 2"),
            ("/setblock ~ ~ ~ oak_stairs[facing=$(s),haf=top];", "the block `oak_stairs` has no state `haf`", "haf"),
            ("spawn(\"minecraft:cwo\");", "there is no entity type `minecraft:cwo`", "\"minecraft:cwo\""),
            ("let k = \"stnoe\"; /setblock ~ ~ ~ $(k);", "there is no block `minecraft:stnoe`", "\"stnoe\""),
            ("/say $(cmd);", "a `Command` can only be where a command starts", "cmd"),
            ("run_command(\"give @a minecraft:dimond\");", "there is no item `minecraft:dimond`", "minecraft:dimond"),
            ("let c = \"sumon pig\"; run_command(c);", "there is no command `sumon`", "sumon"),
            ("run_command(f\"gve @a stone {n}\");", "there is no command `gve`", "f\"gve @a stone {n}\""),
            ("run_command(f\"give @a stone {n} {n}\");", "the command is already complete", "f\"give @a stone {n} {n}\""),
        ] {
            let found = problems(bad);
            assert_eq!(found.len(), 1, "{bad}: {found:?}");
            assert!(found[0].0.starts_with(message) && found[0].1 == at, "{bad}: {found:?}");
        }
    }

    #[test]
    fn text_that_can_be_followed_is_fine() {
        for good in [
            "fn f() { run_command(\"say hi\"); }",
            "fn f() { run_command(\"list\"); }",
            "fn f() { let v = \"summon minecraft:chicken\"; run_command(v); }",
            "fn f(n: int) { run_command(f\"give @a stone {n}\"); run_command(\"say \" + f\"{n}\"); }",
            "const C: str = \"say hi\"; fn f() { run_command(C); run_command(f\"{C} there\"); }",
            "fn run(c: str) { run_command(c); } fn f() { run(\"say a\"); run(\"list\"); }",
            "fn f() { for c in [\"say a\", \"say b\"] { run_command(c); } }",
            "fn f(n: int) { let mut c = \"say a\"; if n > 1 { c = \"say b\"; } run_command(c); }",
            "fn f(n: int) { let mut c = \"say \"; c += f\"{n}\"; run_command(c); }",
            "fn which(n: int) -> str { if n > 1 { return \"say a\"; } return \"list\"; } fn f() { run_command(which(2)); }",
            "fn f() { let mut cs = [\"say a\"]; cs.push(\"say b\"); run_command(cs[0]); }",
            "fn f(t: str) { let c = command::parse(t); if c.is_ok() { run_command(c.unwrap()); } }",
            "fn f(t: str) { match command::parse(t) { Ok(cmd) => { run_command(cmd); } Err(_) => {} } }",
            "fn run(c: Command) { run_command(c); }",
            "fn f(c: Command) { run_command(c.text()); }",
        ] {
            assert_eq!(unknown(good), 0, "{good}");
        }
    }

    #[test]
    fn text_from_the_game_has_to_be_parsed() {
        for bad in [
            "fn f(n: int) { run_command(f\"{n} hi\"); }",
            "fn f() { run_command(G); }",
            "fn f(s: S) { run_command(s.text); }",
            "fn run(c: str) { run_command(c); } fn f() { run(\"say a\"); run(G); }",
            "fn f(n: int) { run_command(f\"say{n}\"); }",
            "fn f(n: int) { let mut c = \"sa\"; c += f\"y {n}\"; run_command(c); }",
            "fn f(n: int) { let mut c = \"\"; c += f\"say {n}\"; run_command(c); }",
            "fn f() { let mut c = \"say a\"; c = G; run_command(c); }",
            "fn f() { let mut cs = [\"say a\"]; cs.push(G); run_command(cs[0]); }",
            "fn f(o: Option<str>) { if let Some(c) = o { run_command(c); } }",
        ] {
            assert_eq!(unknown(bad), 1, "{bad}");
        }
    }
}
