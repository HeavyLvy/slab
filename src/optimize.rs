//! Optimizations of the IR, between code generation and lowering. There is one so far, inlining:
//! a call is replaced by a copy of the function's body (docs/lang/codegen.md, "Inlining").
//! `optimize = "none"` leaves the program as code generation made it.
//!
//! A copy is an `If` on `true`. The lowering writes such a branch in place, and a branch removes
//! its stored locals at its end and is not saved around a recursive call after it: the copy cleans
//! up like the call did. The copied locals get new names (`<function>__<name>`); a parameter
//! whose argument is a number or a variable of the caller, and that the function never assigns,
//! is replaced by that argument, so nothing is copied for it.

use std::collections::{HashMap, HashSet};

use crate::datapack::{Command, FunctionRef, Hole, Nbt, NbtPath, PathNode, ResourceLocation};
use crate::ir::{self, Expr, Function, Inline, Kind, PrintPart, Program, Stmt, VarRef};
use crate::lower;

/// How much work the compiler puts into making the pack fast (`[build] optimize`, `--optimize`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    /// No optimization: every function is called.
    None,
    /// Small functions and functions called from one place are inlined.
    #[default]
    Normal,
}

impl Level {
    pub fn parse(text: &str) -> Result<Level, String> {
        match text {
            "none" => Ok(Level::None),
            "normal" => Ok(Level::Normal),
            "pgo" | "max" => Err(format!("optimization level `{text}` comes in a later version of slab; the levels now are \"none\" and \"normal\"")),
            other => Err(format!("unknown optimization level `{other}`: the levels are \"none\" and \"normal\"")),
        }
    }
}

/// A function of at most this many commands (its blocks and macro functions included) is copied
/// into every caller. Measured on slab-lua and slab-linux (docs/lang/codegen.md, "Inlining").
pub const SMALL: usize = 8;

/// Optimizes the program for `level`. `named_elsewhere` are functions that files outside the
/// program run by name (included packs): those of the program keep their files.
pub fn optimize(program: &mut Program, level: Level, named_elsewhere: &[ResourceLocation]) -> Result<(), String> {
    match level {
        Level::None => Ok(()),
        Level::Normal => inline(program, named_elsewhere),
    }
}

/// Why calls of the function cannot be replaced by its body, if they cannot.
fn not_inlinable(f: &Function, recursive: bool) -> Option<&'static str> {
    if recursive {
        return Some("it calls itself");
    }
    let body = until_return(&f.body);
    if any_stmt(body, &mut |s| matches!(s, Stmt::BlockInfo(_) | Stmt::Suspend | Stmt::LoopInfo(ir::LoopInfo { slice: Some(_), .. }))) {
        return Some("it is part of a task");
    }
    match ends_in_return(body) {
        None => Some("it can return before its end"),
        Some(false) if f.ret.is_some() => Some("it does not end with a `return`"),
        _ => None,
    }
}

fn is_return(s: &Stmt) -> bool {
    matches!(s, Stmt::Return(_))
}

/// A scope of the lowering: an `If` on `true` without `else`, which is written in place.
fn as_scope(s: &Stmt) -> Option<&Vec<Stmt>> {
    match s {
        Stmt::If { cond: Expr::Bool(true), then, els } if els.is_empty() => Some(then),
        _ => None,
    }
}

/// Whether the statements end with a `return` (also one at the end of a scope at their end, which
/// is how a copied `return f(x)` looks), when that is their only one; `None` when a `return`
/// comes before the end.
fn ends_in_return(body: &[Stmt]) -> Option<bool> {
    let Some((last, inner)) = body.split_last() else { return Some(false) };
    if any_stmt(inner, &mut is_return) {
        return None;
    }
    if is_return(last) {
        return Some(true);
    }
    match as_scope(last) {
        Some(then) => ends_in_return(then),
        None if any_stmt(std::slice::from_ref(last), &mut is_return) => None,
        None => Some(false),
    }
}

/// Puts what `end` makes of the `return` at the end of `body` (`None`: there is none) in its place,
/// inside the scopes at the end, where the locals it reads still exist.
fn replace_end(body: &mut Vec<Stmt>, end: impl FnOnce(Option<Option<Expr>>) -> Vec<Stmt>) {
    if let Some(Stmt::If { cond: Expr::Bool(true), then, els }) = body.last_mut()
        && els.is_empty()
        && ends_in_return(then) == Some(true)
    {
        return replace_end(then, end);
    }
    let ret = match body.pop() {
        Some(Stmt::Return(v)) => Some(v),
        Some(other) => {
            body.push(other);
            None
        }
        None => None,
    };
    body.extend(end(ret));
}

/// The statements up to the first `return` of this block: the lowering writes nothing after it.
fn until_return(stmts: &[Stmt]) -> &[Stmt] {
    match stmts.iter().position(|s| matches!(s, Stmt::Return(_))) {
        Some(i) => &stmts[..=i],
        None => stmts,
    }
}

/// Whether `pred` holds for any statement, nested ones included.
fn any_stmt(stmts: &[Stmt], pred: &mut impl FnMut(&Stmt) -> bool) -> bool {
    stmts.iter().any(|s| {
        pred(s)
            || match s {
                Stmt::If { then, els, .. } => any_stmt(then, pred) || any_stmt(els, pred),
                Stmt::Switch { arms, default, .. } => arms.iter().any(|(_, b)| any_stmt(b, pred)) || any_stmt(default, pred),
                Stmt::While { body, .. } | Stmt::Context { body, .. } => any_stmt(body, pred),
                _ => false,
            }
    })
}

fn each_arg<'s>(args: &'s [(Hole, Expr)], f: &mut impl FnMut(&'s Expr)) {
    for (_, e) in args {
        f(e);
    }
}

/// Calls `f` with every expression of the statements (nested statements included), the
/// outermost ones: [`each_sub`] goes into them.
fn each_expr<'s>(stmts: &'s [Stmt], f: &mut impl FnMut(&'s Expr)) {
    for s in stmts {
        match s {
            Stmt::Let { init, .. } => init.iter().for_each(&mut *f),
            Stmt::Assign { value, .. } | Stmt::SetField { value, .. } => f(value),
            Stmt::Append { value, args: a, .. } | Stmt::Insert { value, args: a, .. } | Stmt::WriteAt { value, args: a, .. } | Stmt::SetScore { value, args: a, .. } => {
                f(value);
                each_arg(a, f);
            }
            Stmt::Extend { args: a, .. } | Stmt::Slice { args: a, .. } | Stmt::Remove { args: a, .. } | Stmt::MacroCommand { args: a, .. } | Stmt::ReadAt { args: a, .. } | Stmt::StoreResult { args: a, .. } => each_arg(a, f),
            Stmt::If { cond, then, els } => {
                f(cond);
                each_expr(then, f);
                each_expr(els, f);
            }
            Stmt::Switch { arms, default, .. } => {
                arms.iter().for_each(|(_, b)| each_expr(b, f));
                each_expr(default, f);
            }
            Stmt::While { cond, body } => {
                f(cond);
                each_expr(body, f);
            }
            Stmt::Context { args: a, body, .. } => {
                each_arg(a, f);
                each_expr(body, f);
            }
            Stmt::Return(e) => e.iter().for_each(&mut *f),
            Stmt::Expr(e) | Stmt::Print(e) => f(e),
            Stmt::PrintParts(parts) => parts.iter().for_each(|p| {
                if let PrintPart::Value(e) = p {
                    f(e)
                }
            }),
            Stmt::Suspend | Stmt::BlockInfo(_) | Stmt::LoopInfo(_) | Stmt::Command(_) => {}
        }
    }
}

/// `e` and every expression inside it.
fn each_sub<'s>(e: &'s Expr, f: &mut impl FnMut(&'s Expr)) {
    f(e);
    match e {
        Expr::Unary(_, a) | Expr::ToInt(a) | Expr::ToData(a) | Expr::IsCommand(a) => each_sub(a, f),
        Expr::Binary(_, a, b) => {
            each_sub(a, f);
            each_sub(b, f);
        }
        Expr::Call(_, args) | Expr::Concat(args) => args.iter().for_each(|a| each_sub(a, f)),
        Expr::PlayerScore { args, .. } | Expr::EntityOf { args, .. } | Expr::NewEntity { args, .. } | Expr::CommandSuccess { args, .. } => args.iter().for_each(|(_, a)| each_sub(a, f)),
        _ => {}
    }
}

/// Every function called in the statements, once per call.
fn calls_in(stmts: &[Stmt]) -> Vec<&str> {
    let mut out = Vec::new();
    each_expr(stmts, &mut |e| {
        each_sub(e, &mut |s| {
            if let Expr::Call(name, _) = s {
                out.push(name.as_str());
            }
        })
    });
    out
}

/// Every typed command in the statements.
fn each_command<'s>(stmts: &'s [Stmt], f: &mut impl FnMut(&'s Command)) {
    for s in stmts {
        match s {
            Stmt::Command(c) | Stmt::MacroCommand { command: c, .. } | Stmt::StoreResult { command: c, .. } => f(c),
            Stmt::If { then, els, .. } => {
                each_command(then, f);
                each_command(els, f);
            }
            Stmt::Switch { arms, default, .. } => {
                arms.iter().for_each(|(_, b)| each_command(b, f));
                each_command(default, f);
            }
            Stmt::While { body, .. } | Stmt::Context { body, .. } => each_command(body, f),
            _ => {}
        }
    }
    each_expr(stmts, &mut |e| {
        each_sub(e, &mut |s| {
            if let Expr::CommandSuccess { command, .. } | Expr::NewEntity { command, .. } = s {
                f(command);
            }
        })
    });
}

/// The functions of `namespace` that the commands run by name (`schedule`, `function`).
fn named_in_commands(program: &Program) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut add = |c: &Command| {
        let mut calls = Vec::new();
        c.function_calls(&mut calls);
        for call in calls {
            if let FunctionRef::Id(id) = &call.target
                && id.namespace() == program.namespace
            {
                out.insert(id.path().to_owned());
            }
        }
    };
    for f in &program.functions {
        each_command(&f.body, &mut add);
    }
    program.uninstall.iter().for_each(&mut add);
    // and the ones a command written as text names, which the game also runs by name
    let mut by_text = |c: &Command| {
        let mut named = Vec::new();
        c.functions_named_in_text(&mut named);
        for id in named.into_iter().filter(|id| id.namespace() == program.namespace) {
            out.insert(id.path().to_owned());
        }
    };
    for f in &program.functions {
        each_command(&f.body, &mut by_text);
    }
    program.uninstall.iter().for_each(by_text);
    out
}

/// The locals the statements declare.
fn declared_in(stmts: &[Stmt], out: &mut Vec<(String, Kind)>) {
    for s in stmts {
        match s {
            Stmt::Let { name, kind, .. } => out.push((name.clone(), *kind)),
            Stmt::ReadAt { dest, .. } => out.push((dest.clone(), Kind::Data)),
            Stmt::If { then, els, .. } => {
                declared_in(then, out);
                declared_in(els, out);
            }
            Stmt::Switch { arms, default, .. } => {
                arms.iter().for_each(|(_, b)| declared_in(b, out));
                declared_in(default, out);
            }
            Stmt::While { body, .. } | Stmt::Context { body, .. } => declared_in(body, out),
            _ => {}
        }
    }
}

/// The locals the statements change, and the ones they name in another way than by reading their
/// value (`x.path`, the value a `match` jumps on): a number cannot stand in for those.
fn written_and_named(stmts: &[Stmt], written: &mut HashSet<String>, named: &mut HashSet<String>) {
    let local = |r: &VarRef| match r {
        VarRef::Local(n) => Some(n.clone()),
        VarRef::Global(_) => None,
    };
    for s in stmts {
        match s {
            Stmt::Assign { target, .. } | Stmt::SetField { target, .. } | Stmt::Append { target, .. } | Stmt::Insert { target, .. } | Stmt::Remove { target, .. } | Stmt::WriteAt { target, .. } => written.extend(local(target)),
            Stmt::Extend { target, source, .. } => {
                written.extend(local(target));
                named.extend(local(&source.0));
            }
            Stmt::Slice { dest, source, success, .. } => {
                written.insert(dest.clone());
                written.extend(success.clone());
                named.extend(local(&source.0));
            }
            Stmt::StoreResult { success, result, .. } => {
                written.insert(success.clone());
                written.insert(result.clone());
            }
            Stmt::ReadAt { dest, source, .. } => {
                written.insert(dest.clone());
                named.extend(local(source));
            }
            Stmt::Switch { on, arms, default } => {
                named.insert(on.clone());
                arms.iter().for_each(|(_, b)| written_and_named(b, written, named));
                written_and_named(default, written, named);
            }
            Stmt::If { then, els, .. } => {
                written_and_named(then, written, named);
                written_and_named(els, written, named);
            }
            Stmt::While { body, .. } | Stmt::Context { body, .. } => written_and_named(body, written, named),
            _ => {}
        }
    }
    each_expr(stmts, &mut |e| {
        each_sub(e, &mut |s| {
            if let Expr::Field(VarRef::Local(n), _) | Expr::Exists(VarRef::Local(n), _) | Expr::Len(VarRef::Local(n), _) = s {
                named.insert(n.clone());
            }
        })
    });
}

/// Whether evaluating `e` can do something besides giving its value.
fn has_effects(e: &Expr) -> bool {
    let mut found = false;
    each_sub(e, &mut |s| found = found || matches!(s, Expr::Call(..) | Expr::CommandSuccess { .. } | Expr::NewEntity { .. } | Expr::EntityOf { .. }));
    found
}

/// Whether `e` has the same value before and after a copied call: it reads only numbers and
/// locals of the caller, which the copy cannot change (its own locals have names of their own).
fn is_stable(e: &Expr) -> bool {
    match e {
        Expr::Int(_) | Expr::Bool(_) | Expr::Data(_) | Expr::Var(_) => true,
        Expr::Field(VarRef::Local(_), _) | Expr::Exists(VarRef::Local(_), _) | Expr::Len(VarRef::Local(_), _) => true,
        Expr::Unary(_, a) | Expr::ToInt(a) | Expr::ToData(a) | Expr::IsCommand(a) => is_stable(a),
        Expr::Binary(_, a, b) => is_stable(a) && is_stable(b),
        Expr::Concat(parts) => parts.iter().all(is_stable),
        _ => false,
    }
}

fn unique(used: &mut HashSet<String>, base: String) -> String {
    if used.insert(base.clone()) {
        return base;
    }
    (2..).map(|n| format!("{base}_{n}")).find(|c| used.insert(c.clone())).expect("infinite iterator")
}

fn has_hole(path: &NbtPath) -> bool {
    path.nodes().iter().any(|n| matches!(n, PathNode::IndexHole(_)))
}

fn join(base: &NbtPath, more: &NbtPath) -> NbtPath {
    let mut p = base.clone();
    for node in more.nodes() {
        p = p.push(node.clone());
    }
    p
}

/// A join of strings, with the parts that became constants in the copy joined at compile time
/// (a number as its digits, `true` as `1`, as the macro would paste them).
fn concat(parts: Vec<Expr>) -> Expr {
    let mut out: Vec<Expr> = Vec::new();
    for p in parts {
        let text = match &p {
            Expr::Data(Nbt::String(s)) => Some(s.clone()),
            Expr::Int(n) => Some(n.to_string()),
            Expr::Bool(b) => Some(i32::from(*b).to_string()),
            _ => None,
        };
        match (text, out.last_mut()) {
            (Some(t), Some(Expr::Data(Nbt::String(prev)))) => prev.push_str(&t),
            (Some(t), _) => out.push(Expr::Data(Nbt::String(t))),
            (None, _) => out.push(p),
        }
    }
    match out.as_slice() {
        [] => Expr::Data(Nbt::String(String::new())),
        [Expr::Data(Nbt::String(_))] => out.pop().expect("one part"),
        _ => Expr::Concat(out),
    }
}

/// What a local of the copied function becomes in the caller.
#[derive(Clone)]
enum Sub {
    /// A local of the caller with this name.
    Local(String),
    /// The stored value at `path` in this local of the caller.
    Field(String, NbtPath),
    /// A number or a string, for a parameter that is only read.
    Value(Expr),
}

/// Renames the locals of a copied body.
struct Rename<'m> {
    map: &'m HashMap<String, Sub>,
}

impl Rename<'_> {
    fn name(&self, n: String) -> String {
        match self.map.get(&n) {
            Some(Sub::Local(m)) => m.clone(),
            _ => n,
        }
    }

    fn var_ref(&self, r: VarRef) -> VarRef {
        match r {
            VarRef::Local(n) => VarRef::Local(self.name(n)),
            g => g,
        }
    }

    /// A place read with a path: a field parameter adds its own path in front.
    fn place(&self, r: VarRef, path: NbtPath) -> (VarRef, NbtPath) {
        if let VarRef::Local(n) = &r
            && let Some(Sub::Field(m, base)) = self.map.get(n)
        {
            return (VarRef::Local(m.clone()), join(base, &path));
        }
        (self.var_ref(r), path)
    }

    fn expr(&self, e: Expr) -> Expr {
        let b = |e: Box<Expr>| Box::new(self.expr(*e));
        match e {
            Expr::Var(n) => match self.map.get(&n) {
                Some(Sub::Local(m)) => Expr::Var(m.clone()),
                Some(Sub::Field(m, path)) if path.nodes().is_empty() => Expr::Var(m.clone()),
                Some(Sub::Field(m, path)) => Expr::Field(VarRef::Local(m.clone()), path.clone()),
                Some(Sub::Value(v)) => v.clone(),
                None => Expr::Var(n),
            },
            Expr::Unary(op, a) => Expr::Unary(op, b(a)),
            Expr::Binary(op, l, r) => Expr::Binary(op, b(l), b(r)),
            Expr::Call(f, a) => Expr::Call(f, a.into_iter().map(|e| self.expr(e)).collect()),
            Expr::ToInt(a) => Expr::ToInt(b(a)),
            Expr::ToData(a) => Expr::ToData(b(a)),
            Expr::IsCommand(a) => Expr::IsCommand(b(a)),
            Expr::Field(r, p) => {
                let (r, p) = self.place(r, p);
                Expr::Field(r, p)
            }
            Expr::Exists(r, p) => {
                let (r, p) = self.place(r, p);
                Expr::Exists(r, p)
            }
            Expr::Len(r, p) => {
                let (r, p) = self.place(r, p);
                Expr::Len(r, p)
            }
            Expr::Concat(parts) => concat(parts.into_iter().map(|e| self.expr(e)).collect()),
            Expr::PlayerScore { objective, holder, args: a } => Expr::PlayerScore { objective, holder, args: self.args(a) },
            Expr::EntityOf { selector, args: a } => Expr::EntityOf { selector, args: self.args(a) },
            Expr::NewEntity { command, args: a } => Expr::NewEntity { command, args: self.args(a) },
            Expr::CommandSuccess { command, args: a } => Expr::CommandSuccess { command, args: self.args(a) },
            other => other,
        }
    }

    fn args(&self, a: Vec<(Hole, Expr)>) -> Vec<(Hole, Expr)> {
        a.into_iter().map(|(h, e)| (h, self.expr(e))).collect()
    }

    fn block(&self, stmts: Vec<Stmt>) -> Vec<Stmt> {
        stmts.into_iter().map(|s| self.stmt(s)).collect()
    }

    fn stmt(&self, s: Stmt) -> Stmt {
        match s {
            Stmt::Let { name, kind, init } => Stmt::Let { name: self.name(name), kind, init: init.map(|e| self.expr(e)) },
            Stmt::Assign { target, value } => Stmt::Assign { target: self.var_ref(target), value: self.expr(value) },
            Stmt::SetField { target, path, value } => Stmt::SetField { target: self.var_ref(target), path, value: self.expr(value) },
            Stmt::Append { target, path, value, args } => Stmt::Append { target: self.var_ref(target), path, value: self.expr(value), args: self.args(args) },
            Stmt::Insert { target, path, at, value, args } => Stmt::Insert { target: self.var_ref(target), path, at, value: self.expr(value), args: self.args(args) },
            Stmt::Extend { target, path, source, args } => Stmt::Extend { target: self.var_ref(target), path, source: self.place(source.0, source.1), args: self.args(args) },
            Stmt::Slice { dest, source, start, end, success, args } => Stmt::Slice { dest: self.name(dest), source: self.place(source.0, source.1), start, end, success: success.map(|s| self.name(s)), args: self.args(args) },
            Stmt::If { cond, then, els } => Stmt::If { cond: self.expr(cond), then: self.block(then), els: self.block(els) },
            Stmt::Switch { on, arms, default } => Stmt::Switch { on: self.name(on), arms: arms.into_iter().map(|(k, b)| (k, self.block(b))).collect(), default: self.block(default) },
            Stmt::While { cond, body } => Stmt::While { cond: self.expr(cond), body: self.block(body) },
            Stmt::Return(e) => Stmt::Return(e.map(|e| self.expr(e))),
            Stmt::Expr(e) => Stmt::Expr(self.expr(e)),
            Stmt::Print(e) => Stmt::Print(self.expr(e)),
            Stmt::PrintParts(parts) => Stmt::PrintParts(
                parts
                    .into_iter()
                    .map(|p| match p {
                        PrintPart::Value(e) => PrintPart::Value(self.expr(e)),
                        lit => lit,
                    })
                    .collect(),
            ),
            Stmt::SetScore { objective, holder, op, value, args } => Stmt::SetScore { objective, holder, op, value: self.expr(value), args: self.args(args) },
            Stmt::Remove { target, path, args } => Stmt::Remove { target: self.var_ref(target), path, args: self.args(args) },
            Stmt::Context { clauses, args, body } => Stmt::Context { clauses, args: self.args(args), body: self.block(body) },
            Stmt::MacroCommand { command, args } => Stmt::MacroCommand { command, args: self.args(args) },
            Stmt::ReadAt { dest, source, path, args } => {
                let (source, path) = self.place(source, path);
                Stmt::ReadAt { dest: self.name(dest), source, path, args: self.args(args) }
            }
            Stmt::WriteAt { target, path, value, args } => Stmt::WriteAt { target: self.var_ref(target), path, value: self.expr(value), args: self.args(args) },
            Stmt::StoreResult { success, result, command, args } => Stmt::StoreResult { success: self.name(success), result: self.name(result), command, args: self.args(args) },
            other @ (Stmt::Suspend | Stmt::BlockInfo(_) | Stmt::LoopInfo(_) | Stmt::Command(_)) => other,
        }
    }
}

/// What happens with the value of a copied call.
enum Dest {
    /// Thrown away.
    None,
    /// Assigned to this variable.
    Var(VarRef),
    /// Returned by the caller.
    Return,
}

/// A scope: the lowering writes it in place and removes its stored locals at its end.
fn scope(body: Vec<Stmt>) -> Stmt {
    Stmt::If { cond: Expr::Bool(true), then: body, els: Vec::new() }
}

/// What is known about the program while its functions are copied into each other.
struct Inliner<'p> {
    prog: &'p Program,
    index: &'p HashMap<String, usize>,
    /// Calls of each function in the program as code generation made it.
    sites: &'p [usize],
    recursive: &'p [bool],
    decided: &'p mut [Option<bool>],
    /// `#[inline]` functions that could not be inlined (the checker should have said so).
    errors: &'p mut Vec<String>,
}

impl Inliner<'_> {
    /// Whether calls of `name` are replaced by its body. Asked only once the function itself is
    /// final (callees are done before their callers).
    fn wants(&mut self, name: &str) -> bool {
        let Some(&i) = self.index.get(name) else { return false };
        if let Some(d) = self.decided[i] {
            return d;
        }
        let f = &self.prog.functions[i];
        let why = not_inlinable(f, self.recursive[i]);
        if f.inline == Inline::Always
            && let Some(why) = why
        {
            self.errors.push(format!("internal error: `{}` has #[inline] but cannot be inlined: {why}", f.name));
        }
        let d = why.is_none()
            && match f.inline {
                Inline::Always => true,
                Inline::Never => false,
                // one call that goes away with its function: the pack gets no bigger
                Inline::Auto if self.sites[i] == 1 && !f.keep && f.entry.is_none() => true,
                Inline::Auto => self.size(i) <= SMALL,
            };
        self.decided[i] = Some(d);
        d
    }

    /// The commands function `i` compiles to, with its blocks and macro functions: it is lowered
    /// alone, with the functions it calls as empty ones.
    fn size(&self, i: usize) -> usize {
        let f = &self.prog.functions[i];
        let mut mini = Program::new(&self.prog.namespace);
        mini.entities = self.prog.entities.clone();
        mini.objectives = self.prog.objectives.clone();
        mini.globals = self.prog.globals.iter().map(|g| ir::Global { name: g.name.clone(), kind: g.kind, init: if g.kind.is_score() { Expr::Int(0) } else { Expr::Data(Nbt::Int(0)) } }).collect();
        mini.functions.push(Function { entry: None, ..f.clone() });
        let mut seen = HashSet::from([f.name.as_str()]);
        for name in calls_in(&f.body) {
            if seen.insert(name)
                && let Some(&c) = self.index.get(name)
            {
                let c = &self.prog.functions[c];
                mini.functions.push(Function { name: c.name.clone(), params: c.params.clone(), ret: c.ret, body: Vec::new(), entry: None, inline: Inline::Auto, keep: true });
            }
        }
        let Ok(pack) = lower::lower(&mini) else { return usize::MAX };
        let inner = format!("{}/", f.name);
        pack.functions().filter(|(id, _)| id.path() == f.name || id.path().starts_with(&inner)).map(|(_, func)| func.commands().count()).sum()
    }
}

/// Copies functions into the function they are called from, the callees first.
fn inline(program: &mut Program, named_elsewhere: &[ResourceLocation]) -> Result<(), String> {
    let n = program.functions.len();
    let index: HashMap<String, usize> = program.functions.iter().enumerate().map(|(i, f)| (f.name.clone(), i)).collect();
    let direct: Vec<Vec<usize>> = program.functions.iter().map(|f| calls_in(&f.body).iter().filter_map(|c| index.get(*c).copied()).collect()).collect();
    let mut sites = vec![0; n];
    for calls in &direct {
        for &c in calls {
            sites[c] += 1;
        }
    }
    // a function is recursive when it can reach itself
    let recursive: Vec<bool> = (0..n)
        .map(|i| {
            let mut seen = vec![false; n];
            let mut stack: Vec<usize> = direct[i].clone();
            while let Some(g) = stack.pop() {
                if g == i {
                    return true;
                }
                if !std::mem::replace(&mut seen[g], true) {
                    stack.extend(&direct[g]);
                }
            }
            false
        })
        .collect();
    // callees before callers (a depth-first walk that writes a function when it leaves it)
    let mut order = Vec::with_capacity(n);
    let mut state = vec![0u8; n];
    for root in 0..n {
        let mut stack = vec![(root, 0usize)];
        while let Some((f, next)) = stack.pop() {
            if next == 0 {
                if state[f] != 0 {
                    continue;
                }
                state[f] = 1;
            }
            if let Some(&g) = direct[f].get(next) {
                stack.push((f, next + 1));
                if state[g] == 0 {
                    stack.push((g, 0));
                }
            } else {
                state[f] = 2;
                order.push(f);
            }
        }
    }
    let mut named = named_in_commands(program);
    named.extend(named_elsewhere.iter().filter(|id| id.namespace() == program.namespace).map(|id| id.path().to_owned()));
    let mut decided = vec![None; n];
    let mut errors = Vec::new();
    for i in order {
        let body = std::mem::take(&mut program.functions[i].body);
        let mut inl = Inliner { prog: program, index: &index, sites: &sites, recursive: &recursive, decided: &mut decided, errors: &mut errors };
        let body = Caller::new(&mut inl, i, &body).block(body);
        program.functions[i].body = body;
    }
    if let Some(e) = errors.into_iter().next() {
        return Err(e);
    }
    // functions whose every call was replaced, and that the game does not run by name
    loop {
        let mut calls: HashMap<&str, usize> = HashMap::new();
        for f in &program.functions {
            for c in calls_in(&f.body) {
                *calls.entry(c).or_default() += 1;
            }
        }
        let gone: HashSet<String> = program
            .functions
            .iter()
            .filter(|f| index.get(&f.name).is_some_and(|&i| sites[i] > 0) && !calls.contains_key(f.name.as_str()) && !f.keep && f.entry.is_none() && !named.contains(&f.name))
            .map(|f| f.name.clone())
            .collect();
        if gone.is_empty() {
            break;
        }
        program.functions.retain(|f| !gone.contains(&f.name));
    }
    Ok(())
}

/// The function whose calls are being replaced.
struct Caller<'i, 'p> {
    inl: &'i mut Inliner<'p>,
    /// The names of its locals, so that new ones are new.
    used: HashSet<String>,
    kinds: HashMap<String, Kind>,
}

impl<'i, 'p> Caller<'i, 'p> {
    fn new(inl: &'i mut Inliner<'p>, i: usize, body: &[Stmt]) -> Self {
        let f = &inl.prog.functions[i];
        let mut locals: Vec<(String, Kind)> = f.params.iter().map(|p| (p.name.clone(), p.kind)).collect();
        declared_in(body, &mut locals);
        Caller { used: locals.iter().map(|(n, _)| n.clone()).collect(), kinds: locals.into_iter().collect(), inl }
    }

    fn fresh(&mut self, base: String, kind: Kind) -> String {
        let name = unique(&mut self.used, base);
        self.kinds.insert(name.clone(), kind);
        name
    }

    /// Whether `e` holds a call that is to be replaced.
    fn has_inlined(&mut self, e: &Expr) -> bool {
        let mut names = Vec::new();
        each_sub(e, &mut |s| {
            if let Expr::Call(name, _) = s {
                names.push(name.clone());
            }
        });
        names.iter().any(|n| self.inl.wants(n))
    }

    fn kind_of(&self, e: &Expr) -> Kind {
        use ir::BinOp::*;
        match e {
            Expr::Int(_) | Expr::Len(..) | Expr::ToInt(_) | Expr::PlayerScore { .. } | Expr::EntityOf { .. } | Expr::NewEntity { .. } => Kind::Int,
            Expr::Bool(_) | Expr::Exists(..) | Expr::EntityExists(_) | Expr::CommandSuccess { .. } | Expr::IsCommand(_) => Kind::Bool,
            Expr::Data(_) | Expr::Field(..) | Expr::ToData(_) | Expr::Concat(_) => Kind::Data,
            Expr::Var(n) => self.kinds.get(n).copied().unwrap_or(Kind::Int),
            Expr::Global(n) => self.inl.prog.globals.iter().find(|g| &g.name == n).map_or(Kind::Int, |g| g.kind),
            Expr::Unary(ir::UnOp::Neg, _) => Kind::Int,
            Expr::Unary(ir::UnOp::Not, _) => Kind::Bool,
            Expr::Binary(Add | Sub | Mul | Div | Mod, ..) => Kind::Int,
            Expr::Binary(..) => Kind::Bool,
            Expr::Call(name, _) => self.inl.index.get(name).and_then(|&i| self.inl.prog.functions[i].ret).unwrap_or(Kind::Int),
        }
    }

    fn block(&mut self, stmts: Vec<Stmt>) -> Vec<Stmt> {
        let mut out = Vec::new();
        // a `BlockInfo` or `LoopInfo` stays right in front of the statement it is about
        let mut marks = Vec::new();
        for s in stmts {
            let done = matches!(s, Stmt::Return(_));
            if matches!(s, Stmt::BlockInfo(_) | Stmt::LoopInfo(_)) {
                marks.push(s);
                continue;
            }
            self.stmt(s, std::mem::take(&mut marks), &mut out);
            if done {
                break; // the lowering writes nothing after a `return`
            }
        }
        out.extend(marks);
        out
    }

    fn stmt(&mut self, s: Stmt, marks: Vec<Stmt>, out: &mut Vec<Stmt>) {
        match s {
            Stmt::Let { name, kind, init: Some(Expr::Call(g, args)) } if self.inl.wants(&g) => {
                out.extend(marks);
                out.push(Stmt::Let { name: name.clone(), kind, init: None });
                out.push(self.copy(&g, args, Dest::Var(VarRef::Local(name))));
            }
            Stmt::Let { name, kind, init: Some(e) } if self.has_inlined(&e) => {
                let mut pre = Vec::new();
                let e = self.lin(e, &mut pre);
                out.extend(marks);
                out.push(Stmt::Let { name: name.clone(), kind, init: None });
                pre.push(Stmt::Assign { target: VarRef::Local(name), value: e });
                out.push(scope(pre));
            }
            Stmt::Assign { target, value: Expr::Call(g, args) } if self.inl.wants(&g) => {
                out.extend(marks);
                out.push(self.copy(&g, args, Dest::Var(target)));
            }
            Stmt::Return(Some(Expr::Call(g, args))) if self.inl.wants(&g) => {
                out.extend(marks);
                out.push(self.copy(&g, args, Dest::Return));
            }
            Stmt::Expr(Expr::Call(g, args)) if self.inl.wants(&g) => {
                out.extend(marks);
                out.push(self.copy(&g, args, Dest::None));
            }
            Stmt::If { cond, then, els } => {
                let then = self.block(then);
                let els = self.block(els);
                self.with_value(cond, marks, out, |cond| Stmt::If { cond, then, els });
            }
            Stmt::While { cond, body } => {
                let mut body = self.block(body);
                if !self.has_inlined(&cond) {
                    out.extend(marks);
                    out.push(Stmt::While { cond, body });
                    return;
                }
                // the condition is worked out before the loop and again at the end of every trip
                let flag = self.fresh("cond".to_owned(), Kind::Bool);
                let mut pre = Vec::new();
                let first = self.lin(cond.clone(), &mut pre);
                pre.push(Stmt::Assign { target: VarRef::Local(flag.clone()), value: first });
                let mut again = Vec::new();
                let next = self.lin(cond, &mut again);
                again.push(Stmt::Assign { target: VarRef::Local(flag.clone()), value: next });
                body.push(scope(again));
                out.push(Stmt::Let { name: flag.clone(), kind: Kind::Bool, init: None });
                out.push(scope(pre));
                out.extend(marks);
                out.push(Stmt::While { cond: Expr::Var(flag), body });
            }
            Stmt::Switch { on, arms, default } => {
                let arms = arms.into_iter().map(|(k, b)| (k, self.block(b))).collect();
                let default = self.block(default);
                out.extend(marks);
                out.push(Stmt::Switch { on, arms, default });
            }
            Stmt::Context { clauses, args, body } => {
                let body = self.block(body);
                out.extend(marks);
                out.push(Stmt::Context { clauses, args, body });
            }
            Stmt::Assign { target, value } => self.with_value(value, marks, out, |value| Stmt::Assign { target, value }),
            Stmt::SetField { target, path, value } => self.with_value(value, marks, out, |value| Stmt::SetField { target, path, value }),
            Stmt::Append { target, path, value, args } => self.with_value(value, marks, out, |value| Stmt::Append { target, path, value, args }),
            Stmt::Insert { target, path, at, value, args } => self.with_value(value, marks, out, |value| Stmt::Insert { target, path, at, value, args }),
            Stmt::WriteAt { target, path, value, args } => self.with_value(value, marks, out, |value| Stmt::WriteAt { target, path, value, args }),
            Stmt::SetScore { objective, holder, op, value, args } => self.with_value(value, marks, out, |value| Stmt::SetScore { objective, holder, op, value, args }),
            Stmt::Return(Some(e)) => self.with_value(e, marks, out, |e| Stmt::Return(Some(e))),
            Stmt::Expr(e) if self.has_inlined(&e) => {
                // only what the value does matters, not the value
                let mut pre = Vec::new();
                let e = self.lin(e, &mut pre);
                pre.extend(marks);
                if has_effects(&e) {
                    pre.push(Stmt::Expr(e));
                }
                out.push(scope(pre));
            }
            Stmt::Print(e) => self.with_value(e, marks, out, Stmt::Print),
            Stmt::PrintParts(parts) => {
                let values: Vec<Expr> = parts.iter().filter_map(|p| if let PrintPart::Value(e) = p { Some(e.clone()) } else { None }).collect();
                if !values.iter().any(|e| self.has_inlined(e)) {
                    out.extend(marks);
                    out.push(Stmt::PrintParts(parts));
                    return;
                }
                // `tellraw` reads a variable when the message is sent, after every call in it, so
                // a part that only reads one can stay as it is
                let mut pre = Vec::new();
                let later = self.later(&values);
                let mut values = values.into_iter().zip(later);
                let mut new_parts = Vec::new();
                for p in parts {
                    match p {
                        PrintPart::Value(_) => {
                            let (e, later) = values.next().expect("one value per part");
                            let e = self.lin(e, &mut pre);
                            let read = matches!(e, Expr::Var(_) | Expr::Global(_) | Expr::Field(..) | Expr::Int(_) | Expr::Bool(_) | Expr::Data(_));
                            new_parts.push(PrintPart::Value(if later && !read { self.stable(e, &mut pre) } else { e }));
                        }
                        lit => new_parts.push(lit),
                    }
                }
                pre.extend(marks);
                pre.push(Stmt::PrintParts(new_parts));
                out.push(scope(pre));
            }
            other => {
                out.extend(marks);
                out.push(other);
            }
        }
    }

    /// A statement around one value: copied calls in the value are worked out first, in a scope
    /// with the statement, so their stored results are removed after it.
    fn with_value(&mut self, value: Expr, marks: Vec<Stmt>, out: &mut Vec<Stmt>, make: impl FnOnce(Expr) -> Stmt) {
        if !self.has_inlined(&value) {
            out.extend(marks);
            out.push(make(value));
            return;
        }
        let mut pre = Vec::new();
        let value = self.lin(value, &mut pre);
        pre.extend(marks);
        pre.push(make(value));
        out.push(scope(pre));
    }

    /// `e` with every call to be replaced worked out in `pre` first, keeping the order in which the
    /// lowering evaluates the parts of an expression.
    fn lin(&mut self, e: Expr, pre: &mut Vec<Stmt>) -> Expr {
        if !self.has_inlined(&e) {
            return e;
        }
        match e {
            Expr::Call(g, args) => {
                let args = self.lin_list(args, pre);
                if !self.inl.wants(&g) {
                    return Expr::Call(g, args);
                }
                let kind = self.kind_of(&Expr::Call(g.clone(), Vec::new()));
                let t = self.fresh(format!("{g}__ret"), kind);
                pre.push(Stmt::Let { name: t.clone(), kind, init: None });
                pre.push(self.copy(&g, args, Dest::Var(VarRef::Local(t.clone()))));
                Expr::Var(t)
            }
            Expr::Unary(op, a) => Expr::Unary(op, Box::new(self.lin(*a, pre))),
            Expr::Binary(op, a, b) => {
                let mut v = self.lin_list(vec![*a, *b], pre);
                let b = v.pop().expect("two");
                let a = v.pop().expect("two");
                Expr::Binary(op, Box::new(a), Box::new(b))
            }
            Expr::ToInt(a) => Expr::ToInt(Box::new(self.lin(*a, pre))),
            Expr::ToData(a) => Expr::ToData(Box::new(self.lin(*a, pre))),
            Expr::IsCommand(a) => Expr::IsCommand(Box::new(self.lin(*a, pre))),
            Expr::Concat(parts) => Expr::Concat(self.lin_list(parts, pre)),
            // the values of holes are numbers and variables (code generation binds the rest)
            other => other,
        }
    }

    /// Operands evaluated one after the other: one that comes before a copied call is first
    /// stored, unless the copy cannot change its value.
    fn lin_list(&mut self, es: Vec<Expr>, pre: &mut Vec<Stmt>) -> Vec<Expr> {
        let later = self.later(&es);
        let mut out = Vec::with_capacity(es.len());
        for (i, e) in es.into_iter().enumerate() {
            let e = self.lin(e, pre);
            out.push(if later[i] { self.stable(e, pre) } else { e });
        }
        out
    }

    /// For each expression: whether one after it holds a copied call.
    fn later(&mut self, es: &[Expr]) -> Vec<bool> {
        let has: Vec<bool> = es.iter().map(|e| self.has_inlined(e)).collect();
        let mut later = vec![false; has.len()];
        for i in (0..has.len().saturating_sub(1)).rev() {
            later[i] = has[i + 1] || later[i + 1];
        }
        later
    }

    /// `e`, or a new local set to it when a copied call could change its value.
    fn stable(&mut self, e: Expr, pre: &mut Vec<Stmt>) -> Expr {
        if is_stable(&e) {
            return e;
        }
        let kind = self.kind_of(&e);
        let t = self.fresh("arg".to_owned(), kind);
        pre.push(Stmt::Let { name: t.clone(), kind, init: Some(e) });
        Expr::Var(t)
    }

    /// The body of function `g` in place of a call with `args`.
    fn copy(&mut self, g: &str, args: Vec<Expr>, dest: Dest) -> Stmt {
        let prog = self.inl.prog;
        let callee = &prog.functions[self.inl.index[g]];
        let mut out = Vec::new();
        // in a function with no locals yet (`boot` calling `boot__run`) the names can stay
        let fresh_names = self.used.is_empty();
        let args = self.lin_list(args, &mut out);
        let body = until_return(&callee.body).to_vec();
        let (mut written, mut named) = (HashSet::new(), HashSet::new());
        written_and_named(&body, &mut written, &mut named);
        let mut map: HashMap<String, Sub> = HashMap::new();
        for (p, a) in callee.params.iter().zip(args) {
            // a parameter that is only read can be the caller's variable or the number itself
            let only_read = !written.contains(&p.name);
            let sub = match a {
                Expr::Var(v) if only_read => Sub::Local(v),
                Expr::Field(VarRef::Local(v), path) if only_read && p.kind == Kind::Data && !has_hole(&path) => Sub::Field(v, path),
                v @ (Expr::Int(_) | Expr::Bool(_)) if only_read && p.kind.is_score() && !named.contains(&p.name) => Sub::Value(v),
                v @ Expr::Data(Nbt::String(_)) if only_read && p.kind == Kind::Data && !named.contains(&p.name) => Sub::Value(v),
                other => {
                    let base = if fresh_names { p.name.clone() } else { format!("{g}__{}", p.name) };
                    let local = self.fresh(base, p.kind);
                    out.push(Stmt::Let { name: local.clone(), kind: p.kind, init: Some(other) });
                    Sub::Local(local)
                }
            };
            map.insert(p.name.clone(), sub);
        }
        let mut locals = Vec::new();
        declared_in(&body, &mut locals);
        for (name, kind) in locals {
            let local = if fresh_names { self.fresh(name.clone(), kind) } else { self.fresh(format!("{g}__{name}"), kind) };
            map.insert(name, Sub::Local(local));
        }
        let rename = Rename { map: &map };
        let mut body = rename.block(body);
        replace_end(&mut body, |ret| match (dest, ret) {
            (Dest::Var(target), Some(Some(e))) => vec![Stmt::Assign { target, value: e }],
            (Dest::None, Some(Some(e))) if has_effects(&e) => vec![Stmt::Expr(e)],
            (Dest::Return, ret) => vec![Stmt::Return(ret.flatten())],
            _ => Vec::new(),
        });
        out.extend(body);
        scope(out)
    }
}
