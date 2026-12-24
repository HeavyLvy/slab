//! Where the text a command takes was written: `let k = "cow"; spawn(k);` with
//! `fn spawn(kind: str) { summon(kind, ..); }` leads from `summon` back to `"cow"`.
//!
//! [`Flow::read`] goes through the checked program once and notes what every variable, parameter
//! and function result can be; [`Flow::trace`] then follows one expression back. It is used by
//! `ids.rs` (names of blocks, entities, ..) and `commands.rs` (the text of commands).

use std::collections::{HashMap, HashSet};

use crate::sema::hir::{Block, CtxClause, Expr, ExprKind, Hir, MethodKind, Stmt};
use crate::syntax::ast::{AssignOp, BinOp};

/// An expression, and the function it is in. With `element`, any element of the list it is.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    pub func: usize,
    pub expr: &'a Expr,
    pub element: bool,
}

/// Where following an expression back ended: at text, or at something only known in game.
#[derive(Clone, Copy)]
pub struct Origin<'a> {
    pub func: usize,
    pub expr: &'a Expr,
    /// More text may be added behind it (`text += ..`).
    pub open: bool,
}

/// What to do about variables that are assigned after their declaration.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Assigned {
    /// Take every value it is ever given.
    Follow,
    /// Stop at it, and at one the code compares or takes apart: its value may be a mark such as
    /// `""`, not what it is used for.
    Stop,
}

type Local = (usize, usize);

#[derive(Default)]
pub struct Flow<'a> {
    /// The function being read.
    func: usize,
    /// What a variable is given where it is declared.
    given: HashMap<Local, Vec<Place<'a>>>,
    /// What it is given later, with `=`.
    assigned: HashMap<Local, Vec<Place<'a>>>,
    /// Single elements that are put into a list.
    elements: HashMap<Local, Vec<Place<'a>>>,
    /// Text that grows with `+=`.
    grows: HashSet<Local>,
    /// Variables the code compares or takes apart.
    examined: HashSet<Local>,
    /// What a parameter (function, position) is given by each call.
    passed: HashMap<(usize, usize), Vec<Place<'a>>>,
    returned: HashMap<usize, Vec<&'a Expr>>,
}

impl<'a> Flow<'a> {
    /// Reads the program. `see` gets every expression, with the function it is in, and
    /// `see_clause` every clause of a context block.
    pub fn read(hir: &'a Hir, see: &mut dyn FnMut(Place<'a>), see_clause: &mut dyn FnMut(usize, &'a CtxClause)) -> Flow<'a> {
        let mut flow = Flow::default();
        for (i, f) in hir.fns.iter().enumerate() {
            flow.func = i;
            Reader { flow: &mut flow, see, see_clause }.block(&f.body);
        }
        flow
    }

    /// Everything the expression at `from` can be, followed back as far as possible.
    pub fn trace(&self, hir: &'a Hir, from: Place<'a>, assigned: Assigned) -> Vec<Origin<'a>> {
        let mut out = Vec::new();
        self.follow(hir, from, assigned, false, &mut HashSet::new(), &mut out);
        out
    }

    fn follow(&self, hir: &'a Hir, at: Place<'a>, assigned: Assigned, open: bool, seen: &mut HashSet<(*const Expr, bool, bool)>, out: &mut Vec<Origin<'a>>) {
        let Place { func, expr, element } = at;
        // recursion in the program ends here
        if !seen.insert((std::ptr::from_ref(expr), element, open)) {
            return;
        }
        let (mut next, mut open) = (Vec::new(), open);
        match &expr.kind {
            ExprKind::List(items) if element => next.extend(items.iter().map(|e| Place { func, expr: e, element: false })),
            ExprKind::Index { base, .. } if !element => next.push(Place { func, expr: base, element: true }),
            ExprKind::Match { arms, .. } => next.extend(arms.iter().filter_map(|a| a.value.as_ref()).map(|expr| Place { func, expr, element })),
            ExprKind::Call { func: callee, .. } => next.extend(self.returned.get(&callee.0).into_iter().flatten().map(|expr| Place { func: callee.0, expr, element })),
            ExprKind::Local(l) => {
                let key = (func, l.0);
                let later = self.assigned.get(&key);
                if assigned == Assigned::Stop && (later.is_some() || self.grows.contains(&key) || self.examined.contains(&key)) {
                    return;
                }
                open |= self.grows.contains(&key);
                let param = hir.fns[func].params.iter().position(|p| p == l);
                let passed = param.and_then(|i| self.passed.get(&(func, i)));
                let whole = self.given.get(&key).into_iter().chain(later).chain(passed).flatten();
                let mut known = param.is_some();
                for p in whole {
                    known = true;
                    // a list of lists: which one it is gets lost
                    if p.element && element {
                        out.push(Origin { func, expr, open });
                    } else {
                        // a loop variable is an element of its list
                        next.push(Place { element: p.element || element, ..*p });
                    }
                }
                if element {
                    next.extend(self.elements.get(&key).into_iter().flatten());
                }
                if !known {
                    // bound by a pattern, for one
                    out.push(Origin { func, expr, open });
                }
            }
            _ => out.push(Origin { func, expr, open }),
        }
        for p in next {
            self.follow(hir, p, assigned, open, seen, out);
        }
    }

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
            self.examined.insert((self.func, l.0));
        }
    }

    fn assign(&mut self, target: &'a Expr, op: AssignOp, value: &'a Expr) {
        let from = self.place(value);
        match (&target.kind, op) {
            (ExprKind::Local(l), AssignOp::Assign) => self.assigned.entry((self.func, l.0)).or_default().push(from),
            (ExprKind::Local(l), _) => {
                self.grows.insert((self.func, l.0));
            }
            (ExprKind::Index { base, .. }, AssignOp::Assign) => self.put(base, value),
            _ => {}
        }
    }

    /// `value` becomes an element of the list `list`.
    fn put(&mut self, list: &Expr, value: &'a Expr) {
        if let ExprKind::Local(l) = list.kind {
            let from = self.place(value);
            self.elements.entry((self.func, l.0)).or_default().push(from);
        }
    }
}

struct Reader<'r, 'a> {
    flow: &'r mut Flow<'a>,
    see: &'r mut dyn FnMut(Place<'a>),
    see_clause: &'r mut dyn FnMut(usize, &'a CtxClause),
}

impl<'a> Reader<'_, 'a> {
    fn block(&mut self, b: &'a Block) {
        b.stmts.iter().for_each(|s| self.stmt(s));
    }

    fn stmt(&mut self, s: &'a Stmt) {
        let func = self.flow.func;
        match s {
            Stmt::Let { local, init } => {
                let from = self.flow.place(init);
                self.flow.given.entry((func, local.0)).or_default().push(from);
                self.expr(init);
            }
            Stmt::ForList { var, list, body } => {
                let from = Place { element: true, ..self.flow.place(list) };
                self.flow.given.entry((func, var.0)).or_default().push(from);
                self.expr(list);
                self.block(body);
            }
            Stmt::Assign { target, op, value } => {
                self.flow.assign(target, *op, value);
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
                self.flow.returned.entry(func).or_default().push(e);
                self.expr(e);
            }
            Stmt::Return(None) | Stmt::Break | Stmt::Continue => {}
            Stmt::Context { clauses, body } => {
                for c in clauses {
                    (self.see_clause)(func, c);
                    match c {
                        CtxClause::As(e) | CtxClause::At(e) | CtxClause::RotatedAs(e) => self.expr(e),
                        CtxClause::Positioned(es) | CtxClause::Facing(es) => es.iter().for_each(|e| self.expr(e)),
                        CtxClause::Rotated(es) => es.iter().for_each(|e| self.expr(e)),
                        CtxClause::In(..) | CtxClause::Align(_) | CtxClause::Anchored(_) => {}
                    }
                }
                self.block(body);
            }
            Stmt::Start { func, args } => {
                self.flow.pass(func.0, args);
                args.iter().for_each(|a| self.expr(a));
            }
            Stmt::Expr(e) => self.expr(e),
        }
    }

    fn expr(&mut self, e: &'a Expr) {
        (self.see)(self.flow.place(e));
        match &e.kind {
            ExprKind::Call { func, args } => self.flow.pass(func.0, args),
            ExprKind::Binary { op: BinOp::Eq | BinOp::Ne, lhs, rhs } => {
                self.flow.examine(lhs);
                self.flow.examine(rhs);
            }
            ExprKind::Method { kind: MethodKind::StrLen | MethodKind::StrParseInt, recv, .. } | ExprKind::Slice { base: recv, .. } => self.flow.examine(recv),
            ExprKind::Method { kind: MethodKind::ListPush, recv, args } => args.iter().for_each(|a| self.flow.put(recv, a)),
            ExprKind::Method { kind: MethodKind::ListInsert, recv, args } => args.iter().skip(1).for_each(|a| self.flow.put(recv, a)),
            ExprKind::Match { scrut, arms } => {
                self.flow.examine(scrut);
                for a in arms {
                    a.guard.iter().chain(&a.value).for_each(|e| self.expr(e));
                    self.block(&a.body);
                }
            }
            _ => {}
        }
        e.for_each_child(&mut |c| self.expr(c));
    }
}
