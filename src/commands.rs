//! Checks the text given to `run_command`.
//!
//! slab has to know which command it is: the text starts with the command's name, wherever it was
//! written (`flow.rs` follows it back). Text that is only known while the game runs goes through
//! `command::parse` first, which asks the game.

use crate::diag::Diagnostic;
use crate::flow::{Assigned, Flow, Origin, Place};
use crate::sema::hir::{Expr, ExprKind, FormatPart, Hir};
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

/// Every `run_command` whose text slab cannot follow back to a command.
pub fn check(hir: &Hir) -> Vec<Diagnostic> {
    let mut calls: Vec<Place> = Vec::new();
    let flow = Flow::read(
        hir,
        &mut |p| {
            if let ExprKind::Builtin { name: "run_command", args } = &p.expr.kind
                && let Some(text) = args.first()
            {
                calls.push(Place { expr: text, ..p });
            }
        },
        &mut |_, _| {},
    );
    let mut out = Vec::new();
    for call in calls {
        if !flow.trace(hir, call, Assigned::Follow).iter().all(known) {
            let hint = "ask the game whether it is one: `match command::parse(text) { Ok(cmd) => { run_command(cmd); } Err(_) => { .. } }`";
            let d = Diagnostic::new("slab cannot tell which command this is: the text is only known while the game runs", call.expr.span);
            out.push(d.hint(hint).in_file(hir.files.get(hir.fns[call.func].module).copied().unwrap_or(0)));
        }
    }
    out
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
        check(&hir).len()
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
