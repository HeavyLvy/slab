//! Code for some Minecraft versions only: `#[minecraft(">=26.4")]`.
//!
//! ```text
//! #[minecraft(">=26.4")] fn chill() { .. }        an item, or a method of an `impl`
//! #[minecraft("<26.4")]  fn chill() { .. }
//! #[minecraft(">=26.1", "<26.4")] { .. }          a statement: all requirements must hold
//! ```
//!
//! [`select`] keeps what is for one version and removes the rest, before macros are expanded and
//! anything is checked, so the other phases never see the attribute. What it removes it remembers:
//! a use of a removed name is then explained ([`Selected::explain`]) instead of being "not found".
//! A project that lists several versions is checked once for each, and [`merge`] puts the
//! findings together. Design: `docs/lang/versions.md`.

use std::collections::{HashMap, HashSet};

use crate::datapack::{TARGETS, Target, Version, target_names};
use crate::diag::{Diagnostic, Severity, Span};
use crate::expand::{Visitor, walk_block, walk_expr};
use crate::project::Module;
use crate::sema::ModuleInput;
use crate::syntax::ast::*;

/// The attribute's name.
pub const ATTR: &str = "minecraft";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Lt,
    Le,
    Eq,
    Ge,
    Gt,
}

/// One requirement: `>=26.4`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Req {
    op: Op,
    version: Version,
}

impl Req {
    fn parse(text: &str) -> Result<Req, String> {
        let text = text.trim();
        let (op, rest) = [("<=", Op::Le), (">=", Op::Ge), ("<", Op::Lt), (">", Op::Gt), ("=", Op::Eq)].into_iter().find_map(|(s, op)| Some((op, text.strip_prefix(s)?))).unwrap_or((Op::Eq, text));
        let version = Version::parse(rest.trim()).ok_or_else(|| format!("`{text}` is not a version requirement"))?;
        if version.is_patch() {
            return Err(format!("`{text}` names a patch release, and every {} release reads the same packs: write `{}`", version.family(), text.replace(rest.trim(), &version.family().to_string())));
        }
        Ok(Req { op, version })
    }

    fn holds(self, version: Version) -> bool {
        match self.op {
            Op::Lt => version < self.version,
            Op::Le => version <= self.version,
            Op::Eq => version == self.version,
            Op::Ge => version >= self.version,
            Op::Gt => version > self.version,
        }
    }
}

/// An item or method that is not there in the version being built.
struct Removed {
    name: String,
    /// The requirement as written: `>=26.4`.
    needs: String,
    std: bool,
}

/// The program for one version.
pub struct Selected {
    /// One for each module, in the same order. A module that nothing imports in this version is empty.
    programs: Vec<Program>,
    removed: Vec<Removed>,
    target: Target,
    /// Requirements that cannot be read.
    pub errors: Vec<Diagnostic>,
}

/// One module of the standard library as the newest version has it.
pub(crate) fn newest(program: &Program) -> Program {
    let (mut program, mut removed, mut errors) = (program.clone(), Vec::new(), Vec::new());
    Filter { target: Target::LATEST, file: 0, std: true, removed: &mut removed, errors: &mut errors }.program(&mut program);
    program
}

/// Keeps the code of `modules` that is for `target`.
pub fn select(modules: &[Module], target: Target) -> Selected {
    let mut out = Selected { programs: Vec::new(), removed: Vec::new(), target, errors: Vec::new() };
    for m in modules {
        let mut program = m.program.clone();
        let mut s = Filter { target, file: m.file, std: m.std, removed: &mut out.removed, errors: &mut out.errors };
        s.program(&mut program);
        if !m.std && !target.has_snbt_text() {
            LineBreaks { target, file: m.file, errors: &mut out.errors }.program(&mut program);
        }
        out.programs.push(program);
    }
    // a module that only the removed code imports is not part of this version (the `main.slab` of
    // the project and of each dependency always are)
    let index: HashMap<&str, usize> = modules.iter().enumerate().map(|(i, m)| (m.name.as_str(), i)).collect();
    let mut queue: Vec<usize> = modules.iter().enumerate().filter(|(i, m)| *i == 0 || m.is_main).map(|(i, _)| i).collect();
    let mut used: HashSet<usize> = queue.iter().copied().collect();
    while let Some(i) = queue.pop() {
        for item in out.programs.get(i).map_or(&[][..], |p| &p.items) {
            let ItemKind::Import(imp) = &item.kind else { continue };
            let path: Vec<&str> = imp.path.iter().map(|p| p.name.as_str()).collect();
            // `import a::b::c;` may be the item `c` of the module `a::b`
            let to = index.get(path.join("::").as_str()).or_else(|| index.get(path[..path.len().saturating_sub(1)].join("::").as_str()));
            if let Some(&to) = to
                && used.insert(to)
            {
                queue.push(to);
            }
        }
    }
    for (i, m) in modules.iter().enumerate() {
        if !m.std && !used.contains(&i) {
            out.programs[i].items.clear();
        }
    }
    out
}

impl Selected {
    /// What the checker reads. `modules` are the ones given to [`select`].
    pub fn inputs<'a>(&'a self, modules: &'a [Module]) -> Vec<ModuleInput<'a>> {
        modules.iter().zip(&self.programs).map(|(m, program)| ModuleInput { name: &m.name, file: m.file, program, std: m.std, package: m.package }).collect()
    }

    /// Says why a name is missing, where it is one that this version does not have.
    pub fn explain(&self, errors: &mut [Diagnostic]) {
        for d in errors {
            let Some(r) = d.missing.as_ref().and_then(|name| self.removed.iter().find(|r| r.name == *name)) else { continue };
            d.message = format!("`{}` is not there in Minecraft {}: it is declared for `{}`", r.name, self.target, r.needs);
            let guard = format!("put the use in a block for the versions that have it: `#[{ATTR}(\"{}\")] {{ .. }}`", r.needs);
            d.hint = Some(if r.std { guard } else { format!("declare a `{}` for the other versions too, or {guard}", r.name) });
        }
    }
}

struct Filter<'a> {
    target: Target,
    file: usize,
    std: bool,
    removed: &'a mut Vec<Removed>,
    errors: &'a mut Vec<Diagnostic>,
}

impl Filter<'_> {
    /// `None` when the code stays; else the requirement that does not hold.
    fn against(&mut self, attr: &Attr) -> Option<String> {
        const FORM: &str = "write a version with `<`, `<=`, `>=` or `>` in front, or alone for exactly that one: `#[minecraft(\">=26.4\")]`";
        let mut reqs = Vec::new();
        let mut text = Vec::new();
        if attr.args.is_empty() {
            self.errors.push(Diagnostic::new("#[minecraft] needs a version", attr.span).hint(FORM).in_file(self.file));
            return None;
        }
        for arg in &attr.args {
            let read = match &arg.kind {
                ExprKind::Str(s) => Req::parse(s).inspect(|_| text.push(s.trim())),
                _ => Err("a version requirement is written in quotes".to_owned()),
            };
            match read {
                Ok(r) => reqs.push(r),
                Err(m) => {
                    self.errors.push(Diagnostic::new(m, arg.span).hint(FORM).in_file(self.file));
                    return None;
                }
            }
        }
        let holds = |t: &Target| reqs.iter().all(|r| r.holds(t.version()));
        if !TARGETS.iter().any(holds) {
            self.errors.push(Diagnostic::new(format!("no version slab builds for is `{}`, so this code would never be used", text.join("`, `")), attr.span).hint(format!("slab builds packs for {}", target_names())).in_file(self.file));
            return None;
        }
        (!holds(&self.target)).then(|| text.join("\", \""))
    }

    /// Takes the version attributes off; the requirement that does not hold, if any.
    fn take(&mut self, attrs: &mut Vec<Attr>) -> Option<String> {
        let mut against = None;
        attrs.retain(|a| {
            if a.name.name != ATTR {
                return true;
            }
            against = against.take().or_else(|| self.against(a));
            false
        });
        against
    }

    fn remove(&mut self, name: &str, needs: String) {
        self.removed.push(Removed { name: name.to_owned(), needs, std: self.std });
    }

    fn program(&mut self, p: &mut Program) {
        p.items.retain_mut(|item| {
            if let Some(needs) = self.take(&mut item.attrs) {
                for name in names(&item.kind) {
                    self.remove(name, needs.clone());
                }
                return false;
            }
            match &mut item.kind {
                ItemKind::Fn(f) => self.block(&mut f.body),
                ItemKind::Macro(m) => self.block(&mut m.body),
                ItemKind::Impl(i) => i.methods.retain_mut(|m| match self.take(&mut m.attrs) {
                    Some(needs) => {
                        self.remove(&m.decl.name.name, needs);
                        false
                    }
                    None => {
                        self.block(&mut m.decl.body);
                        true
                    }
                }),
                _ => {}
            }
            true
        });
    }
}

/// The names an item brings into its module.
fn names(kind: &ItemKind) -> Vec<&str> {
    match kind {
        ItemKind::Fn(f) => vec![&f.name.name],
        ItemKind::Global(v) | ItemKind::Const(v) => vec![&v.name.name],
        ItemKind::Struct(s) => vec![&s.name.name],
        ItemKind::Enum(e) => vec![&e.name.name],
        ItemKind::Objective { name, .. } => vec![&name.name],
        ItemKind::Selector(s) => vec![&s.name.name],
        ItemKind::Macro(m) => vec![&m.name.name],
        ItemKind::Impl(i) => i.methods.iter().map(|m| m.decl.name.name.as_str()).collect(),
        ItemKind::Import(i) => match (&i.items, &i.alias) {
            (Some(items), _) => items.iter().map(|x| x.name.as_str()).collect(),
            (None, Some(alias)) => vec![&alias.name],
            (None, None) => i.path.last().map(|p| p.name.as_str()).into_iter().collect(),
        },
    }
}

impl Visitor for Filter<'_> {
    fn block(&mut self, b: &mut Block) {
        let stmts = std::mem::take(&mut b.stmts);
        for mut s in stmts {
            // `#[minecraft(..)] #[minecraft(..)] stmt` is one inside the other
            let mut keep = true;
            while let StmtKind::Versioned { attr, stmt } = s.kind {
                keep &= self.against(&attr).is_none();
                s = *stmt;
            }
            if keep {
                b.stmts.push(s);
            }
        }
        walk_block(self, b);
    }
}

/// Finds text with a line break, for the versions that cannot store it: their SNBT has no `\n`, and
/// a command is one line. Only `print` can have one, as its text is JSON there.
struct LineBreaks<'a> {
    target: Target,
    file: usize,
    errors: &'a mut Vec<Diagnostic>,
}

impl LineBreaks<'_> {
    fn program(&mut self, p: &mut Program) {
        for item in &mut p.items {
            match &mut item.kind {
                ItemKind::Fn(f) => self.block(&mut f.body),
                ItemKind::Macro(m) => self.block(&mut m.body),
                ItemKind::Impl(i) => i.methods.iter_mut().for_each(|m| self.block(&mut m.decl.body)),
                ItemKind::Global(v) | ItemKind::Const(v) => self.expr(&mut v.init),
                _ => {}
            }
        }
    }

    fn text(&mut self, s: &str, span: Span) {
        if s.contains(['\n', '\r']) {
            let hint = format!("only `print(\"..\")` can have one there; for other text, use it in a block for newer versions: `#[{ATTR}(\">=26.1\")] {{ .. }}`");
            self.errors.push(Diagnostic::new(format!("text cannot have a line break in Minecraft {}", self.target), span).hint(hint).in_file(self.file));
        }
    }

    fn pattern(&mut self, p: &Pattern) {
        match &p.kind {
            PatKind::Str(s) => self.text(s, p.span),
            PatKind::Variant { fields, .. } | PatKind::Or(fields) => fields.iter().for_each(|f| self.pattern(f)),
            _ => {}
        }
    }
}

/// `print`, or `std::print`.
fn is_print(callee: &Expr) -> bool {
    match &callee.kind {
        ExprKind::Ident(name) => name == "print",
        ExprKind::Path { module, name } => module.name == "std" && name.name == "print",
        _ => false,
    }
}

impl Visitor for LineBreaks<'_> {
    fn expr(&mut self, e: &mut Expr) {
        let span = e.span;
        match &mut e.kind {
            ExprKind::Call { callee, args } if is_print(callee) => {
                for a in args {
                    match &mut a.kind {
                        ExprKind::Str(_) => {}
                        ExprKind::Format(_) => walk_expr(self, a),
                        _ => self.expr(a),
                    }
                }
                return;
            }
            ExprKind::Str(s) => self.text(s, span),
            ExprKind::Include(Include { data: Some(IncludeData::Text(s)), .. }) => self.text(s, span),
            ExprKind::Format(parts) => {
                let all: String = parts.iter().filter_map(|p| if let FormatPart::Lit(s) = p { Some(s.as_str()) } else { None }).collect();
                self.text(&all, span);
            }
            ExprKind::Match { arms, .. } => arms.iter().for_each(|a| self.pattern(&a.pat)),
            _ => {}
        }
        walk_expr(self, e);
    }
}

/// The findings of a check for each version, together: once when every version has it, and with
/// the versions named when only some do.
pub fn merge(per_version: Vec<(Target, Vec<Diagnostic>)>) -> Vec<Diagnostic> {
    let all = per_version.len();
    let mut out: Vec<(Diagnostic, Vec<Target>)> = Vec::new();
    for (target, found) in per_version {
        for d in found {
            match out.iter_mut().find(|(seen, _)| *seen == d) {
                Some((_, targets)) if targets.contains(&target) => {}
                Some((_, targets)) => targets.push(target),
                None => out.push((d, vec![target])),
            }
        }
    }
    let mut merged: Vec<Diagnostic> = out
        .into_iter()
        .map(|(mut d, targets)| {
            let only: Vec<&str> = targets.iter().map(|t| t.name).filter(|n| !d.message.contains(&format!("Minecraft {n}"))).collect();
            if targets.len() < all && !only.is_empty() {
                d.message = format!("{} (when building for Minecraft {})", d.message, only.join(", "));
            }
            d
        })
        .collect();
    merged.sort_by_key(|d| (d.severity == Severity::Warning, d.file, d.span.start));
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirements() {
        let v = |t: &str| Version::parse(t).unwrap();
        let holds = |r: &str, t: &str| Req::parse(r).unwrap().holds(v(t));
        assert!(holds(">=26.4", "26.4") && !holds(">=26.4", "26.3"));
        assert!(holds("<26.4", "26.3") && !holds("<26.4", "26.4"));
        assert!(holds("<=26.3", "26.3") && holds("> 26.2", "26.3") && !holds(">26.3", "26.3"));
        assert!(holds("26.3", "26.3") && holds("=26.3", "26.3") && !holds("26.3", "26.4"));
        assert!(holds(">=1.21.5", "26.1") && !holds("<1.21.5", "26.1"));
        assert!(Req::parse(">=26.4.1").unwrap_err().contains("write `>=26.4`"));
        for bad in ["", "26", ">=", "new", "~26.4", "26.x", "26.3..26.4"] {
            assert!(Req::parse(bad).unwrap_err().contains("not a version requirement"), "{bad}");
        }
    }

    #[test]
    fn the_library_has_code_for_versions() {
        // `Entity::face` has one way for 1.21.1 and one for the others: exactly one is left
        let count = |p: &Program| format!("{p:?}").matches("facing entity ").count();
        let game = &crate::stdlib::parsed().iter().find(|(m, _)| m.name == "game").unwrap().1;
        assert_eq!((count(game), count(&newest(game))), (2, 1));
        for &target in TARGETS {
            let (mut p, mut removed, mut errors) = (game.clone(), Vec::new(), Vec::new());
            Filter { target, file: 0, std: true, removed: &mut removed, errors: &mut errors }.program(&mut p);
            assert!(errors.is_empty() && count(&p) == 1, "{target}: {errors:?}");
        }
    }

    #[test]
    fn merging_names_the_versions_that_differ() {
        let t = |n: &str| Target::parse(n).unwrap();
        let d = |m: &str| Diagnostic::new(m, crate::diag::Span::new(0, 1));
        let merged = merge(vec![(t("26.3"), vec![d("both"), d("old")]), (t("26.4"), vec![d("both"), d("both")])]);
        let text: Vec<&str> = merged.iter().map(|d| d.message.as_str()).collect();
        assert_eq!(text, ["both", "old (when building for Minecraft 26.3)"]);
        assert_eq!(merge(vec![(t("26.4"), vec![d("one")])])[0].message, "one");
    }
}
