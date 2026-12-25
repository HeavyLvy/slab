//! The mid-level IR between the language frontend and the data pack generator.
//!
//! Structured (blocks, `if`, `while`) rather than a flat CFG, because mcfunction control flow
//! is function calls anyway. Runtime model (see docs/lang/ir.md):
//!
//! * `Int` and `Bool` values live on the scoreboard (i32, wrapping, floored division).
//! * `Data` values (strings, lists, compounds, any NBT) live in command storage.
//!
//! The IR is untyped beyond that split; the frontend does real type checking and the lowering
//! only verifies the scoreboard/storage class of every operation.

use crate::datapack::{Arg, Clause, Command, Hole, Nbt, NbtPath, ScoreHolder, Selector};
use crate::diag::Span;

/// Where a value lives at runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Int,
    /// Stored like `Int`, always 0 or 1.
    Bool,
    /// Anything NBT, stored in command storage.
    Data,
}

impl Kind {
    pub fn is_score(self) -> bool {
        !matches!(self, Kind::Data)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    /// Floored, like the scoreboard's `/=`. Division by zero is a compile error for constants
    /// and leaves the left operand unchanged at runtime (the command fails).
    Div,
    /// Floored modulo: the result has the divisor's sign.
    Mod,
    Lt,
    Le,
    Eq,
    Ne,
    Ge,
    Gt,
    /// Both operands are always evaluated (no short circuit), so they must not contain calls.
    And,
    /// Same restriction as `And`.
    Or,
}

/// A variable reference: a local/parameter of the current function, or a global.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VarRef {
    Local(String),
    Global(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Int(i32),
    Bool(bool),
    /// An NBT literal.
    Data(Nbt),
    Var(String),
    Global(String),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    /// Data -> Int: numeric tags floor to an int, lists/strings/compounds give their length.
    ToInt(Box<Expr>),
    /// Int -> Data (an int tag).
    ToData(Box<Expr>),
    /// `var.path` of a Data variable.
    Field(VarRef, NbtPath),
    /// Bool: whether `var.path` exists.
    Exists(VarRef, NbtPath),
    /// Int: length of the list/string at `var.path`.
    Len(VarRef, NbtPath),
    /// Int: a score on a user objective (`scoreboard players get`). `args` fill holes in `holder`.
    PlayerScore { objective: String, holder: ScoreHolder, args: Vec<(Hole, Expr)> },
    /// Int: a handle to the one entity matching the selector, giving it an id on first use; 0 if
    /// nothing matches. Needs `Program::entities`.
    EntityOf { selector: Selector, args: Vec<(Hole, Expr)> },
    /// Int: runs `command`, which creates an entity and ends in `function <ns>:_new_entity`, and
    /// gives the handle of the new entity (0 if the command failed). Needs `Program::entities`.
    NewEntity { command: Box<Command>, args: Vec<(Hole, Expr)> },
    /// Data: a string made of the parts in order. A string literal part is copied as is; any other
    /// part is substituted as text (a string as it is, an int or bool as its number). Built with a
    /// macro, so a part that contains `"` or `\\` breaks the command (see docs/lang/codegen.md).
    Concat(Vec<Expr>),
    /// Bool: whether any entity matches the selector (`execute if entity`).
    EntityExists(Selector),
    /// Bool: whether the command succeeded (`execute store success`). With `args` the command
    /// contains holes and runs through a macro function. Costs nothing unless the value is used.
    CommandSuccess { command: Box<Command>, args: Vec<(Hole, Expr)> },
    /// Bool: whether the game accepts this text (Data) as a command. The command does not run.
    IsCommand(Box<Expr>),
}

impl Expr {
    pub fn var(name: &str) -> Expr {
        Expr::Var(name.to_owned())
    }

    pub fn global(name: &str) -> Expr {
        Expr::Global(name.to_owned())
    }

    pub fn call(name: &str, args: Vec<Expr>) -> Expr {
        Expr::Call(name.to_owned(), args)
    }

    pub fn bin(op: BinOp, l: Expr, r: Expr) -> Expr {
        Expr::Binary(op, Box::new(l), Box::new(r))
    }

    pub fn logical_not(e: Expr) -> Expr {
        Expr::Unary(UnOp::Not, Box::new(e))
    }

    pub fn negate(e: Expr) -> Expr {
        Expr::Unary(UnOp::Neg, Box::new(e))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    /// Declares a local with an optional initial value. Names are unique within a function;
    /// the frontend renames shadowed variables.
    Let { name: String, kind: Kind, init: Option<Expr> },
    Assign { target: VarRef, value: Expr },
    /// `target.path = value` on a Data variable.
    SetField { target: VarRef, path: NbtPath, value: Expr },
    /// Appends a Data value to the list at `target.path`; `args` fill index holes in `path`.
    Append { target: VarRef, path: NbtPath, value: Expr, args: Vec<(Hole, Expr)> },
    /// Puts a Data value into the list at `target.path`, before the element at index `at`. An index
    /// past the end of the list changes nothing. `args` fill the holes of `path` and `at`.
    Insert { target: VarRef, path: NbtPath, at: Arg<i32>, value: Expr, args: Vec<(Hole, Expr)> },
    /// Appends a copy of every element of the list at `source` to the one at `target.path`; `args`
    /// fill index holes in `path`.
    Extend { target: VarRef, path: NbtPath, source: (VarRef, NbtPath), args: Vec<(Hole, Expr)> },
    /// `dest = source[start..end]` for the string at `source`; an index below 0 counts from the end.
    /// When the range does not fit in the string, or is empty, nothing is written. `success` is an
    /// Int local that gets whether something was. `args` fill the holes of `start` and `end`.
    Slice { dest: String, source: (VarRef, NbtPath), start: Arg<i32>, end: Option<Arg<i32>>, success: Option<String>, args: Vec<(Hole, Expr)> },
    If { cond: Expr, then: Vec<Stmt>, els: Vec<Stmt> },
    /// Runs the arm that lists the value of the Int local `on`, or `default`. A value listed twice
    /// belongs to the first arm. The values are tested in groups, not one after the other.
    Switch { on: String, arms: Vec<(Vec<i32>, Vec<Stmt>)>, default: Vec<Stmt> },
    /// Leaves the function without cleaning up (`Return` drops the function's stored locals, this
    /// keeps them): a task slice that will be continued by a scheduled call. Like `Return`, it
    /// propagates out of nested blocks.
    Suspend,
    /// Names the `If` that follows it (the lowering records which function its `then` block is,
    /// so the cost of a task state can be measured); generates nothing.
    BlockInfo(u32),
    /// Describes the `While` that follows it (the lowering records it for the cost estimate);
    /// generates nothing.
    LoopInfo(LoopInfo),
    /// Loops are tail-recursive functions, so one tick can run at most about
    /// `max_command_sequence_length` (default 65536) commands in total.
    While { cond: Expr, body: Vec<Stmt> },
    Return(Option<Expr>),
    /// Evaluate for effect (calls).
    Expr(Expr),
    /// Show a value to all players with `tellraw`.
    Print(Expr),
    /// Show text assembled from parts (an f-string) as one `tellraw` message.
    PrintParts(Vec<PrintPart>),
    /// Writes a score on a user objective; `op` of `None` assigns, otherwise `score op= value`
    /// (only Add, Sub, Mul, Div and Mod).
    SetScore { objective: String, holder: ScoreHolder, op: Option<BinOp>, value: Expr, args: Vec<(Hole, Expr)> },
    /// Removes the element or field at `target.path` (`data remove`); `args` fill index holes.
    Remove { target: VarRef, path: NbtPath, args: Vec<(Hole, Expr)> },
    /// Runs `body` under `/execute` modifiers. The body is its own function, so it may run once
    /// per matching entity. It must not `Return`. `args` supply the [`Hole`]s used in `clauses`.
    Context { clauses: Vec<Clause>, args: Vec<(Hole, Expr)>, body: Vec<Stmt> },
    /// A typed command containing [`Hole`]s (rendered as `$(hN)`): the lowering stores the values
    /// of `args` in the macro scratch storage and runs the command through a generated macro
    /// function. Used wherever a command argument is only known at run time.
    MacroCommand { command: Command, args: Vec<(Hole, Expr)> },
    /// Declares `dest` (a Data local) and sets it to the value at `source.path`, where `path`
    /// may contain index holes (`xs[$(h0)]`) filled from `args`.
    ReadAt { dest: String, source: VarRef, path: NbtPath, args: Vec<(Hole, Expr)> },
    /// `target.path = value` (a Data value) where `path` may contain index holes.
    WriteAt { target: VarRef, path: NbtPath, value: Expr, args: Vec<(Hole, Expr)> },
    /// Runs `command` and stores whether it succeeded in the Int local `success` and its integer
    /// result (`data get`, `scoreboard players get`, the count of `kill`, ...) in the Int local
    /// `result`; both are 0 when it fails. `args` fill the holes, like [`Stmt::MacroCommand`].
    StoreResult { success: String, result: String, command: Command, args: Vec<(Hole, Expr)> },
    /// A typed command from the datapack module, for builtins the IR doesn't model.
    Command(Command),
}

/// What the compiler knows about a loop before running it.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopInfo {
    /// How many times the body runs, when it can be told from the source (`for i in 0..20`).
    pub trips: Option<u64>,
    /// The source file and span of the loop's head, for messages.
    pub origin: Option<(usize, Span)>,
    /// A loop of a task that may suspend after any trip: its number, so the cost of one trip can
    /// be measured and the budget per tick set (`codegen::task`).
    pub slice: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PrintPart {
    Lit(String),
    /// Any value: ints and bools are shown as numbers, Data as its NBT text.
    Value(Expr),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: String,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    /// Runs on every load/`/reload`, after globals are initialised. No parameters.
    Load,
    /// Runs every game tick. No parameters.
    Tick,
}

/// What the optimizer may do with the calls of a function (`src/optimize.rs`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Inline {
    /// The compiler decides: small functions and functions called from one place are copied
    /// into their callers.
    #[default]
    Auto,
    /// `#[inline]`: every call is replaced by a copy of the body.
    Always,
    /// `#[inline(never)]`, tasks and tests: always called.
    Never,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Function {
    /// `[a-z0-9_]+`; becomes the function `<namespace>:<name>`.
    pub name: String,
    pub params: Vec<Param>,
    pub ret: Option<Kind>,
    pub body: Vec<Stmt>,
    pub entry: Option<Entry>,
    pub inline: Inline,
    /// The game can run it by name (an entry point, a function a player can run with
    /// `/function`): its file stays when every call to it is inlined.
    pub keep: bool,
}

impl Function {
    pub fn new(name: &str) -> Self {
        Function { name: name.to_owned(), params: Vec::new(), ret: None, body: Vec::new(), entry: None, inline: Inline::Auto, keep: true }
    }

    pub fn param(mut self, name: &str, kind: Kind) -> Self {
        self.params.push(Param { name: name.to_owned(), kind });
        self
    }

    pub fn returns(mut self, kind: Kind) -> Self {
        self.ret = Some(kind);
        self
    }

    pub fn entry(mut self, entry: Entry) -> Self {
        self.entry = Some(entry);
        self
    }

    pub fn body(mut self, body: Vec<Stmt>) -> Self {
        self.body = body;
        self
    }
}

/// A global survives ticks and `/reload`. `init` must be a constant; it's applied once, the
/// first time the pack loads in a world.
#[derive(Clone, Debug, PartialEq)]
pub struct Global {
    pub name: String,
    pub kind: Kind,
    pub init: Expr,
}

/// Entity handles (an int id stored as a score on the entity). Present when the program uses them.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityConfig {
    /// The objective that holds each entity's id.
    pub objective: String,
    /// The tag put on entities the program summons, so `_uninstall` can remove them.
    pub owned_tag: String,
}

/// A scoreboard objective the program declares (created on load).
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectiveDecl {
    pub name: String,
    /// `dummy`, `trigger`, `deathCount`, ...
    pub criteria: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    /// Pack namespace; also the scoreboard objective and the prefix of the storage ids.
    pub namespace: String,
    pub description: String,
    pub objectives: Vec<ObjectiveDecl>,
    pub entities: Option<EntityConfig>,
    /// Extra commands for the generated `_uninstall` function (kill entities the program
    /// summoned, remove tags it added, ...), run before the compiler removes its own state.
    pub uninstall: Vec<Command>,
    pub globals: Vec<Global>,
    pub functions: Vec<Function>,
    /// Where an entry point was written: `function name -> (file, span of its name)`.
    pub origins: std::collections::HashMap<String, (usize, Span)>,
    /// Run every `Entry::Load` function as its own entry of the load tag, in order, instead of
    /// from `_init`: the game reads the command limit when a chain starts, so a rule changed by the
    /// first function applies to the ones after it.
    pub load_in_own_chains: bool,
    /// The `#[test]` functions (only in a build for `slab test`).
    pub tests: Vec<TestInfo>,
}

/// A `#[test]` function.
#[derive(Clone, Debug, PartialEq)]
pub struct TestInfo {
    /// As written: `check_ring`, or `maps::arena_works` in a module.
    pub name: String,
    /// The function that starts it.
    pub function: String,
    pub origin: (usize, Span),
    /// `#[test(strict_commands)]`
    pub strict_commands: bool,
    /// `#[test(max_commands(N))]`
    pub max_commands: Option<u32>,
    /// A `#[scenario]` (`slab bench`): its end says how many ticks it took.
    pub scenario: bool,
}

impl Program {
    pub fn new(namespace: &str) -> Self {
        Program { namespace: namespace.to_owned(), description: format!("{namespace} (compiled by slab)"), objectives: Vec::new(), entities: None, uninstall: Vec::new(), globals: Vec::new(), functions: Vec::new(), origins: std::collections::HashMap::new(), load_in_own_chains: false, tests: Vec::new() }
    }

    pub fn global(mut self, name: &str, kind: Kind, init: Expr) -> Self {
        self.globals.push(Global { name: name.to_owned(), kind, init });
        self
    }

    pub fn function(mut self, f: Function) -> Self {
        self.functions.push(f);
        self
    }
}
