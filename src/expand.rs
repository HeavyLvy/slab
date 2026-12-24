//! Named selectors and macros, expanded before the program is checked.
//!
//! ```text
//! selector near(radius) = @e[distance=..$radius];     near(5)     ->  @e[distance=..5]
//! macro heal(who, amount) { effect::give(who, "minecraft:regeneration", amount); }
//!                                                      heal!(@s, 5);  ->  { effect::give(@s, .., 5); }
//! ```
//!
//! Both are pasted in at compile time, so they cost no commands. A selector's `$param` and a
//! macro's `param` are replaced by the expressions written at the call; nothing is evaluated
//! once, an argument is pasted wherever its parameter is used. The pasted code is checked like
//! any other code, in the module of the call (a name in a macro body means what it means there),
//! except that other macros and selectors in the body mean what they mean where the macro was
//! written. Everything pasted in gets the span of the call, so an error in it points at the line
//! that used it. The checker never sees a `selector` or `macro` item or a macro call.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::diag::{Diagnostic, Span};
use crate::sema::ModuleInput;
use crate::syntax::ast::*;

/// How deep macros may call macros.
const MAX_DEPTH: usize = 32;

/// A selector or macro, with the module it was written in.
struct Def {
    module: String,
    public: bool,
    kind: DefKind,
}

enum DefKind {
    Selector(SelectorDecl),
    Macro(MacroDecl),
}

type Visible = Rc<HashMap<String, Rc<Def>>>;

/// The programs of `modules` with every selector and macro expanded, and what went wrong; `None`
/// when no module declares any (nothing to do).
pub fn expand(modules: &[ModuleInput]) -> Option<(Vec<Program>, Vec<Diagnostic>)> {
    let declares = |p: &Program| p.items.iter().any(|i| matches!(i.kind, ItemKind::Selector(_) | ItemKind::Macro(_)));
    if !modules.iter().any(|m| !m.std && declares(m.program)) {
        return None;
    }
    let mut errors = Vec::new();

    // what each module declares
    let mut declared: HashMap<String, HashMap<String, Rc<Def>>> = HashMap::new();
    for m in modules.iter().filter(|m| !m.std) {
        let mut own: HashMap<String, Rc<Def>> = HashMap::new();
        let taken: HashSet<&str> = m.program.items.iter().filter_map(|i| item_name(&i.kind)).collect();
        for item in &m.program.items {
            let (name, params, kind) = match &item.kind {
                ItemKind::Selector(d) => (&d.name, &d.params, DefKind::Selector(d.clone())),
                ItemKind::Macro(d) => (&d.name, &d.params, DefKind::Macro(d.clone())),
                _ => continue,
            };
            let what = if matches!(kind, DefKind::Selector(_)) { "selector" } else { "macro" };
            let mut error = |msg: String| errors.push(Diagnostic::new(msg, name.span).in_file(m.file));
            if IncludeKind::from_name(&name.name).is_some() {
                error(format!("`{}!` is part of the language, so nothing else can have that name", name.name));
                continue;
            }
            if own.contains_key(&name.name) {
                error(format!("{what} `{}` is declared twice", name.name));
                continue;
            }
            if taken.contains(name.name.as_str()) {
                error(format!("{what} `{}` has the same name as another item in this module", name.name));
                continue;
            }
            let mut seen = HashSet::new();
            for p in params {
                if !seen.insert(&p.name) {
                    errors.push(Diagnostic::new(format!("parameter `{}` is declared twice", p.name), p.span).in_file(m.file));
                }
            }
            own.insert(name.name.clone(), Rc::new(Def { module: m.name.to_owned(), public: item.public, kind }));
        }
        declared.insert(m.name.to_owned(), own);
    }

    // what each module can use: its own, and what it imports by name or with `*`
    let mut visible: HashMap<String, Visible> = HashMap::new();
    for m in modules.iter().filter(|m| !m.std) {
        let mut seen: HashMap<String, Rc<Def>> = declared[m.name].clone();
        for item in &m.program.items {
            let ItemKind::Import(imp) = &item.kind else { continue };
            let path = imp.path.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join("::");
            let Some(theirs) = declared.get(&path) else { continue };
            let here = imp.path.last().map_or_else(Span::default, |p| p.span);
            let mut take = |name: &str, span: Span, strict: bool| match theirs.get(name) {
                Some(def) if def.public => match seen.get(name) {
                    // no two names alike: not an own one, not one imported from elsewhere
                    Some(earlier) if !Rc::ptr_eq(earlier, def) => errors.push(Diagnostic::new(format!("`{name}` is already the name of a selector or macro of {}", if earlier.module == m.name { "this module".to_owned() } else { format!("`{}`", earlier.module) }), span).hint("import only one of them, or rename one").in_file(m.file)),
                    Some(_) => {}
                    None if taken_here(m.program, name) => errors.push(Diagnostic::new(format!("`{name}` is already the name of an item in this module"), span).hint("rename the item, or leave the import out").in_file(m.file)),
                    None => {
                        seen.insert(name.to_owned(), def.clone());
                    }
                },
                Some(_) if strict => errors.push(Diagnostic::new(format!("`{name}` is private to `{path}`"), span).hint("write `pub` in front of it to share it").in_file(m.file)),
                _ => {}
            };
            if let Some(names) = &imp.items {
                names.iter().for_each(|n| take(&n.name, n.span, true));
            }
            if imp.glob {
                for name in theirs.keys() {
                    take(name, here, false);
                }
            }
        }
        visible.insert(m.name.to_owned(), Rc::new(seen));
    }

    // a macro's or selector's parameters, and the variables of a macro's body, may not be named like
    // anything the module can see
    for m in modules.iter().filter(|m| !m.std) {
        let vis = &visible[m.name];
        for item in &m.program.items {
            let (what, name, params, body): (&str, &Ident, &[Ident], Option<&Block>) = match &item.kind {
                ItemKind::Selector(d) => ("selector", &d.name, &d.params, None),
                ItemKind::Macro(d) => ("macro", &d.name, &d.params, Some(&d.body)),
                _ => continue,
            };
            let mut names: Vec<(String, Span)> = params.iter().map(|p| (p.name.clone(), p.span)).collect();
            if let Some(body) = body {
                let mut b = Binds { names: Vec::new() };
                b.block(&mut body.clone());
                names.extend(b.names);
            }
            for (n, span) in names {
                if vis.contains_key(&n) || taken_here(m.program, &n) {
                    errors.push(Diagnostic::new(format!("`{n}` in {what} `{}` is already the name of an item or a macro or selector of this module", name.name), span).hint("use another name").in_file(m.file));
                }
            }
        }
    }

    let mut out = Vec::new();
    for m in modules {
        if m.std {
            out.push(m.program.clone());
            continue;
        }
        let mut ex = Expander { visible: visible[m.name].clone(), all: &visible, file: m.file, errors: &mut errors, depth: 0 };
        let mut items = Vec::new();
        for item in &m.program.items {
            let mut item = item.clone();
            match &mut item.kind {
                ItemKind::Selector(_) | ItemKind::Macro(_) => continue,
                ItemKind::Import(imp) => {
                    // the names of selectors and macros are not items the checker knows
                    if let Some(names) = &mut imp.items {
                        let path = imp.path.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join("::");
                        if let Some(theirs) = declared.get(&path) {
                            names.retain(|n| !theirs.contains_key(&n.name));
                            if names.is_empty() {
                                continue;
                            }
                        }
                    }
                }
                ItemKind::Fn(f) => ex.function(f),
                ItemKind::Impl(i) => i.methods.iter_mut().for_each(|m| ex.function(&mut m.decl)),
                ItemKind::Global(v) | ItemKind::Const(v) => ex.expr(&mut v.init),
                ItemKind::Objective { criteria, .. } => ex.expr(criteria),
                ItemKind::Struct(_) | ItemKind::Enum(_) => {}
            }
            items.push(item);
        }
        out.push(Program { items });
    }
    Some((out, errors))
}

fn taken_here(p: &Program, name: &str) -> bool {
    p.items.iter().any(|i| item_name(&i.kind) == Some(name))
}

fn item_name(k: &ItemKind) -> Option<&str> {
    match k {
        ItemKind::Fn(f) => Some(&f.name.name),
        ItemKind::Global(v) | ItemKind::Const(v) => Some(&v.name.name),
        ItemKind::Struct(s) => Some(&s.name.name),
        ItemKind::Enum(e) => Some(&e.name.name),
        ItemKind::Objective { name, .. } => Some(&name.name),
        _ => None,
    }
}

// ---------------------------------------------------------------- the expansion

struct Expander<'a> {
    visible: Visible,
    all: &'a HashMap<String, Visible>,
    file: usize,
    errors: &'a mut Vec<Diagnostic>,
    depth: usize,
}

impl Expander<'_> {
    fn error(&mut self, span: Span, msg: impl Into<String>) {
        self.errors.push(Diagnostic::new(msg, span).in_file(self.file));
    }

    fn function(&mut self, f: &mut FnDecl) {
        // no two names alike: a variable may not be named like a selector or a macro
        let mut b = Binds { names: f.params.iter().map(|p| (p.name.name.clone(), p.name.span)).collect() };
        b.block(&mut f.body.clone());
        for (name, span) in b.names {
            if let Some(def) = self.visible.get(&name) {
                let what = if matches!(def.kind, DefKind::Selector(_)) { "selector" } else { "macro" };
                self.error(span, format!("`{name}` is already the name of a {what}, so it cannot name a variable too"));
            }
        }
        self.block(&mut f.body);
    }

    fn selector(&mut self, name: &str, args: Option<&[Expr]>, span: Span) -> Option<Expr> {
        let def = self.visible.get(name)?.clone();
        let DefKind::Selector(d) = &def.kind else { return None };
        let given = args.unwrap_or(&[]);
        if given.len() != d.params.len() {
            let takes = if d.params.is_empty() { "no arguments".to_owned() } else { format!("{} argument{}", d.params.len(), if d.params.len() == 1 { "" } else { "s" }) };
            self.error(span, format!("selector `{name}` takes {takes}, but {} {} given", given.len(), if given.len() == 1 { "was" } else { "were" }));
            return Some(Expr { kind: ExprKind::Error, span });
        }
        let map: HashMap<&str, &Expr> = d.params.iter().map(|p| p.name.as_str()).zip(given).collect();
        let mut lit = d.lit.clone();
        let mut sub = Subst { map: &map, span };
        for a in &mut lit.args {
            a.span = span;
            a.holes.iter_mut().for_each(|h| sub.expr(h));
            inline_literals(a);
        }
        Some(Expr { kind: ExprKind::Selector(lit), span })
    }

    /// The statements of `name!(args)`, ready to be put in the program.
    fn macro_body(&mut self, name: &Ident, args: &mut [Expr], span: Span) -> Option<Block> {
        let Some(def) = self.visible.get(&name.name).cloned().filter(|d| matches!(d.kind, DefKind::Macro(_))) else {
            self.errors.push(Diagnostic::new(format!("unknown macro `{}!`", name.name), name.span).missing(&name.name).in_file(self.file));
            return None;
        };
        let DefKind::Macro(d) = &def.kind else { return None };
        if args.len() != d.params.len() {
            let n = d.params.len();
            self.error(span, format!("macro `{}!` takes {n} argument{}, but {} {} given", name.name, if n == 1 { "" } else { "s" }, args.len(), if args.len() == 1 { "was" } else { "were" }));
            return None;
        }
        if self.depth >= MAX_DEPTH {
            self.error(span, format!("macro `{}!` is expanded too deeply: does it call itself?", name.name));
            return None;
        }
        // arguments first, in the scope of the call
        args.iter_mut().for_each(|a| self.expr(a));
        let map: HashMap<&str, &Expr> = d.params.iter().map(|p| p.name.as_str()).zip(args.iter()).collect();
        let mut body = d.body.clone();
        Subst { map: &map, span }.block(&mut body);
        // what the macro's own body names (other macros, selectors) means where it was written
        let theirs = self.all.get(&def.module).cloned().unwrap_or_else(|| self.visible.clone());
        let mine = std::mem::replace(&mut self.visible, theirs);
        self.depth += 1;
        self.block(&mut body);
        self.depth -= 1;
        self.visible = mine;
        Some(body)
    }
}

impl Visitor for Expander<'_> {
    fn block(&mut self, b: &mut Block) {
        let stmts = std::mem::take(&mut b.stmts);
        for mut s in stmts {
            if let StmtKind::MacroCall { name, args } = &mut s.kind {
                let span = s.span;
                if let Some(body) = self.macro_body(name, args, span) {
                    b.stmts.push(Stmt { kind: StmtKind::Block(body), span });
                }
            } else {
                self.stmt(&mut s);
                b.stmts.push(s);
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match &mut e.kind {
            // `near(5)`: the arguments first, then the selector with them filled in
            ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Ident(n) if self.is_selector(n)) => {
                args.iter_mut().for_each(|a| self.expr(a));
                let ExprKind::Ident(n) = &callee.kind else { return };
                let (name, span, args) = (n.clone(), e.span, args.clone());
                if let Some(expanded) = self.selector(&name, Some(&args), span) {
                    *e = expanded;
                }
            }
            ExprKind::Ident(n) if self.is_selector(n) => {
                let (name, span) = (n.clone(), e.span);
                if let Some(expanded) = self.selector(&name, None, span) {
                    *e = expanded;
                }
            }
            _ => walk_expr(self, e),
        }
    }
}

impl Expander<'_> {
    fn is_selector(&self, name: &str) -> bool {
        self.visible.get(name).is_some_and(|d| matches!(d.kind, DefKind::Selector(_)))
    }
}

/// A hole that now holds a number or a plain word is written into the selector's text: no
/// macro is needed for it at run time, and the value is checked when the program is compiled.
fn inline_literals(a: &mut SelectorArg) {
    let old = std::mem::take(&mut a.holes);
    let (mut out, mut kept, mut rest) = (String::new(), Vec::new(), a.value.as_str());
    while let Some(i) = rest.find("$(h") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 3..];
        let Some(end) = after.find(')') else { break };
        let Some(hole) = after[..end].parse::<usize>().ok().and_then(|k| old.get(k)) else { break };
        match &hole.kind {
            ExprKind::Int(n) => out.push_str(&n.to_string()),
            ExprKind::Str(s) if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_.+-:/".contains(c)) => out.push_str(s),
            _ => {
                out.push_str(&format!("$(h{})", kept.len()));
                kept.push(hole.clone());
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    a.value = out;
    a.holes = kept;
}

// -------------------------------------------------------------- filling in parameters

/// Replaces the parameter names by the arguments, and moves everything else to the span of the call.
struct Subst<'a> {
    map: &'a HashMap<&'a str, &'a Expr>,
    span: Span,
}

impl Subst<'_> {
    fn ident(&self, i: &mut Ident) {
        i.span = self.span;
    }

    fn ty(&self, t: &mut Type) {
        t.span = self.span;
        self.ident(&mut t.name);
        if let Some(m) = &mut t.module {
            self.ident(m);
        }
        t.args.iter_mut().for_each(|a| self.ty(a));
    }

    fn pat(&self, p: &mut Pattern) {
        p.span = self.span;
        match &mut p.kind {
            PatKind::Ident(i) => self.ident(i),
            PatKind::Variant { module, name, fields, .. } => {
                if let Some(m) = module {
                    self.ident(m);
                }
                self.ident(name);
                fields.iter_mut().for_each(|f| self.pat(f));
            }
            PatKind::Or(alts) => alts.iter_mut().for_each(|a| self.pat(a)),
            PatKind::Wild | PatKind::Int(_) | PatKind::Bool(_) | PatKind::Str(_) => {}
        }
    }
}

impl Visitor for Subst<'_> {
    fn expr(&mut self, e: &mut Expr) {
        if let ExprKind::Ident(n) = &e.kind
            && let Some(arg) = self.map.get(n.as_str())
        {
            *e = (*arg).clone();
            return;
        }
        e.span = self.span;
        match &mut e.kind {
            ExprKind::Path { module, name } => {
                self.ident(module);
                self.ident(name);
            }
            ExprKind::StructLit { module, name, fields } => {
                if let Some(m) = module {
                    self.ident(m);
                }
                self.ident(name);
                fields.iter_mut().for_each(|f| f.name_span = self.span);
            }
            ExprKind::Compound(fields) => fields.iter_mut().for_each(|f| f.name_span = self.span),
            ExprKind::Field { name, .. } => self.ident(name),
            ExprKind::Include(i) => (i.name_span, i.path_span) = (self.span, self.span),
            ExprKind::Selector(lit) => lit.args.iter_mut().for_each(|a| a.span = self.span),
            ExprKind::Match { arms, .. } => {
                for a in arms {
                    a.span = self.span;
                    self.pat(&mut a.pat);
                }
            }
            _ => {}
        }
        walk_expr(self, e);
    }

    fn block(&mut self, b: &mut Block) {
        b.span = self.span;
        walk_block(self, b);
    }

    fn stmt(&mut self, s: &mut Stmt) {
        s.span = self.span;
        match &mut s.kind {
            StmtKind::Let { name, ty, .. } => {
                self.ident(name);
                if let Some(t) = ty {
                    self.ty(t);
                }
            }
            StmtKind::For { var, .. } => self.ident(var),
            StmtKind::IfLet { pat, .. } => self.pat(pat),
            StmtKind::MacroCall { name, .. } => self.ident(name),
            StmtKind::Context { clauses, .. } => clauses.iter_mut().for_each(|c| c.span = self.span),
            _ => {}
        }
        walk_stmt(self, s);
    }
}

// ------------------------------------------------------------------ names that are variables

/// Every name a function body declares as a variable (`let`, `for`, patterns).
struct Binds {
    names: Vec<(String, Span)>,
}

impl Binds {
    fn pat(&mut self, p: &Pattern) {
        match &p.kind {
            PatKind::Ident(i) => self.names.push((i.name.clone(), i.span)),
            PatKind::Variant { fields, .. } => fields.iter().for_each(|f| self.pat(f)),
            PatKind::Or(alts) => alts.iter().for_each(|a| self.pat(a)),
            _ => {}
        }
    }
}

impl Visitor for Binds {
    fn stmt(&mut self, s: &mut Stmt) {
        match &s.kind {
            StmtKind::Let { name, .. } => self.names.push((name.name.clone(), name.span)),
            StmtKind::For { var, .. } => self.names.push((var.name.clone(), var.span)),
            StmtKind::IfLet { pat, .. } => self.pat(pat),
            _ => {}
        }
        walk_stmt(self, s);
    }

    fn expr(&mut self, e: &mut Expr) {
        if let ExprKind::Match { arms, .. } = &e.kind {
            arms.iter().for_each(|a| self.pat(&a.pat));
        }
        walk_expr(self, e);
    }
}

// ------------------------------------------------------------------------- the walk

/// A walk over the syntax tree that may change it. The defaults go down into every child.
pub(crate) trait Visitor {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
    }

    fn block(&mut self, b: &mut Block) {
        walk_block(self, b);
    }

    fn stmt(&mut self, s: &mut Stmt) {
        walk_stmt(self, s);
    }
}

/// Every expression in the items of a program, those in macros included.
pub(crate) fn walk_items<V: Visitor + ?Sized>(v: &mut V, p: &mut Program) {
    for item in &mut p.items {
        match &mut item.kind {
            ItemKind::Fn(f) => v.block(&mut f.body),
            ItemKind::Impl(i) => i.methods.iter_mut().for_each(|m| v.block(&mut m.decl.body)),
            ItemKind::Global(d) | ItemKind::Const(d) => v.expr(&mut d.init),
            ItemKind::Objective { criteria, .. } => v.expr(criteria),
            ItemKind::Macro(m) => v.block(&mut m.body),
            ItemKind::Selector(s) => s.lit.args.iter_mut().flat_map(|a| &mut a.holes).for_each(|h| v.expr(h)),
            ItemKind::Struct(_) | ItemKind::Enum(_) | ItemKind::Import(_) => {}
        }
    }
}

pub(crate) fn walk_block<V: Visitor + ?Sized>(v: &mut V, b: &mut Block) {
    for s in &mut b.stmts {
        v.stmt(s);
    }
}

fn walk_else<V: Visitor + ?Sized>(v: &mut V, els: &mut Option<Box<Else>>) {
    match els.as_deref_mut() {
        Some(Else::Block(b)) => v.block(b),
        Some(Else::If(s)) => v.stmt(s),
        None => {}
    }
}

fn walk_stmt<V: Visitor + ?Sized>(v: &mut V, s: &mut Stmt) {
    match &mut s.kind {
        StmtKind::Let { init, .. } => v.expr(init),
        StmtKind::Assign { target, value, .. } => {
            v.expr(target);
            v.expr(value);
        }
        StmtKind::If { cond, then, els } => {
            v.expr(cond);
            v.block(then);
            walk_else(v, els);
        }
        StmtKind::IfLet { value, then, els, .. } => {
            v.expr(value);
            v.block(then);
            walk_else(v, els);
        }
        StmtKind::Start(e) | StmtKind::Expr(e) => v.expr(e),
        StmtKind::While { cond, body } => {
            v.expr(cond);
            v.block(body);
        }
        StmtKind::Loop { body } => v.block(body),
        StmtKind::For { iter, body, .. } => {
            v.expr(iter);
            v.block(body);
        }
        StmtKind::Return(e) => {
            if let Some(e) = e {
                v.expr(e);
            }
        }
        StmtKind::Break | StmtKind::Continue => {}
        StmtKind::Context { clauses, body } => {
            for c in clauses {
                match &mut c.kind {
                    CtxKind::As(e) | CtxKind::At(e) | CtxKind::Be(e) | CtxKind::In(e) | CtxKind::RotatedAs(e) => v.expr(e),
                    CtxKind::Positioned(es) | CtxKind::Facing(es) => es.iter_mut().for_each(|e| v.expr(e)),
                    CtxKind::Rotated(es) => es.iter_mut().for_each(|e| v.expr(e)),
                    CtxKind::Align(_) | CtxKind::Anchored(_) => {}
                }
            }
            v.block(body);
        }
        StmtKind::Block(b) => v.block(b),
        StmtKind::Versioned { stmt, .. } => v.stmt(stmt),
        StmtKind::MacroCall { args, .. } => args.iter_mut().for_each(|a| v.expr(a)),
    }
}

pub(crate) fn walk_expr<V: Visitor + ?Sized>(v: &mut V, e: &mut Expr) {
    match &mut e.kind {
        ExprKind::Format(parts) => {
            for p in parts {
                if let FormatPart::Expr(x) = p {
                    v.expr(x);
                }
            }
        }
        ExprKind::Command(parts) => {
            for p in parts {
                if let CommandPart::Value(x) = p {
                    v.expr(x);
                }
            }
        }
        ExprKind::List(items) => items.iter_mut().for_each(|x| v.expr(x)),
        ExprKind::Compound(fields) | ExprKind::StructLit { fields, .. } => fields.iter_mut().for_each(|f| v.expr(&mut f.value)),
        ExprKind::Selector(lit) => {
            for a in &mut lit.args {
                a.holes.iter_mut().for_each(|h| v.expr(h));
            }
        }
        ExprKind::Unary { expr, .. } => v.expr(expr),
        ExprKind::Binary { lhs, rhs, .. } => {
            v.expr(lhs);
            v.expr(rhs);
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                v.expr(s);
            }
            if let Some(x) = end {
                v.expr(x);
            }
        }
        ExprKind::Call { callee, args } => {
            v.expr(callee);
            args.iter_mut().for_each(|a| v.expr(a));
        }
        ExprKind::Field { base, .. } => v.expr(base),
        ExprKind::Index { base, index } => {
            v.expr(base);
            v.expr(index);
        }
        ExprKind::Match { scrut, arms } => {
            v.expr(scrut);
            for a in arms {
                if let Some(g) = &mut a.guard {
                    v.expr(g);
                }
                match &mut a.body {
                    ArmBody::Expr(x) => v.expr(x),
                    ArmBody::Block(b) => v.block(b),
                }
            }
        }
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Ident(_) | ExprKind::Path { .. } | ExprKind::Include(_) | ExprKind::Unit | ExprKind::Error | ExprKind::Rel { .. } => {}
    }
}
