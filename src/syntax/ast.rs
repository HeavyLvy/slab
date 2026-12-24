//! The syntax tree produced by the parser. Purely syntactic: no names are resolved and no
//! types are checked yet. Every node carries its source span for diagnostics.

use std::sync::Arc;

use super::token::RelKind;
use crate::diag::Span;

#[derive(Clone, Debug, PartialEq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub attrs: Vec<Attr>,
    /// Declared with `pub`: visible to modules that import this one.
    pub public: bool,
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attr {
    pub name: Ident,
    pub args: Vec<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ItemKind {
    Fn(FnDecl),
    Global(VarDecl),
    Const(VarDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Impl(ImplDecl),
    /// `objective kills = "playerKillCount";`
    Objective { name: Ident, criteria: Expr },
    Import(ImportDecl),
    /// `selector near(radius) = @e[distance=..$radius];`: a selector with a name, pasted in where it is used.
    Selector(SelectorDecl),
    /// `macro heal(target, amount) { .. }`: statements pasted in where `heal!(..);` is written.
    Macro(MacroDecl),
}

/// `selector name[(params)] = @e[..];`
#[derive(Clone, Debug, PartialEq)]
pub struct SelectorDecl {
    pub name: Ident,
    pub params: Vec<Ident>,
    pub lit: SelectorLit,
    /// Where the selector is written (the `@e[..]`).
    pub lit_span: Span,
}

/// `macro name(params) { body }`
#[derive(Clone, Debug, PartialEq)]
pub struct MacroDecl {
    pub name: Ident,
    pub params: Vec<Ident>,
    pub body: Block,
}

/// `import a::b;`, `import a::b as c;`, `import a::b::{x, y};`, `import a::b::*;`
#[derive(Clone, Debug, PartialEq)]
pub struct ImportDecl {
    /// The module path: `a::b` is the file `a/b.slab` under the project root (`std` and `game`
    /// are built in).
    pub path: Vec<Ident>,
    pub alias: Option<Ident>,
    /// `Some` for the braced form, which imports these items instead of the module name.
    pub items: Option<Vec<Ident>>,
    /// The `*` form: every public item of the module, by its own name.
    pub glob: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FnDecl {
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret: Option<Type>,
    pub body: Block,
    /// False for `fn f(..) -> T;`, a declaration whose implementation is provided by the
    /// compiler (`#[intrinsic]`, only in the standard library); `body` is then empty.
    pub has_body: bool,
    /// The first parameter is a bare `self` (only meaningful inside an `impl`); it is also
    /// `params[0]`, typed `Self`.
    pub has_self: bool,
    /// `task fn`: its loops run a slice per tick (`docs/lang/tasks.md`); started with `start`.
    pub is_task: bool,
}

/// `impl<T> Name<T> { methods }`: functions attached to a type.
#[derive(Clone, Debug, PartialEq)]
pub struct ImplDecl {
    /// Type parameters of the impl (`T` in `impl<T> Option<T>`).
    pub generics: Vec<Ident>,
    /// The type the methods belong to.
    pub target: Type,
    pub methods: Vec<ImplFn>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImplFn {
    pub attrs: Vec<Attr>,
    pub public: bool,
    pub decl: FnDecl,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: Ident,
    pub ty: Type,
}

/// `global`/`const` declaration.
#[derive(Clone, Debug, PartialEq)]
pub struct VarDecl {
    pub name: Ident,
    pub ty: Type,
    pub init: Expr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StructDecl {
    pub name: Ident,
    pub fields: Vec<Param>,
}

/// `enum Name<T> { Unit, Tuple(T, int) }`
#[derive(Clone, Debug, PartialEq)]
pub struct EnumDecl {
    pub name: Ident,
    /// The type parameters: `T` and `E` in `enum Result<T, E>`.
    pub generics: Vec<Ident>,
    pub variants: Vec<VariantDecl>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VariantDecl {
    pub name: Ident,
    /// The payload types of `Variant(A, B)`; empty for a unit variant.
    pub fields: Vec<Type>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Type {
    /// `utils::Point` has `module == Some(utils)`. A longer path is one identifier joined with
    /// `::` (`game::tag::Foo` has the module `game::tag`).
    pub module: Option<Ident>,
    pub name: Ident,
    /// `list<int>` has `args == [int]`.
    pub args: Vec<Type>,
    /// `const str`: the argument must be known at compile time (only in intrinsic declarations).
    pub constant: bool,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StmtKind {
    Let { name: Ident, mutable: bool, ty: Option<Type>, init: Expr },
    /// `target` is a name, a field access or an index expression.
    Assign { target: Expr, op: AssignOp, value: Expr },
    If { cond: Expr, then: Block, els: Option<Box<Else>> },
    /// `start name(args);`: launches a task.
    Start(Expr),
    /// `name!(args);`: a use of a `macro`; replaced by its body before the program is checked.
    MacroCall { name: Ident, args: Vec<Expr> },
    /// `if let pattern = value { .. } else { .. }`
    IfLet { pat: Pattern, value: Expr, then: Block, els: Option<Box<Else>> },
    While { cond: Expr, body: Block },
    Loop { body: Block },
    For { var: Ident, iter: Expr, body: Block },
    Return(Option<Expr>),
    Break,
    Continue,
    /// `as @a at @s { ... }`: a chain of `/execute` modifiers around a block.
    Context { clauses: Vec<CtxClause>, body: Block },
    Block(Block),
    /// `#[minecraft(">=26.4")] stmt`: only there when building for those versions (`versions.rs`).
    Versioned { attr: Attr, stmt: Box<Stmt> },
    Expr(Expr),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Else {
    Block(Block),
    If(Box<Stmt>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct CtxClause {
    pub kind: CtxKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CtxKind {
    As(Expr),
    At(Expr),
    /// `be e`: `as e at @s`, written once.
    Be(Expr),
    In(Expr),
    Positioned([Expr; 3]),
    Rotated([Expr; 2]),
    /// `rotated as e`: the rotation of an entity.
    RotatedAs(Expr),
    Facing([Expr; 3]),
    /// `align xz`: the axes as written.
    Align(Ident),
    /// `anchored eyes`
    Anchored(Ident),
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
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

/// A selector argument as written: `key=value`, with the value kept as raw text because it has
/// its own sub-grammar (`1..5`, `!tag`, `{kills=1..}`) that the type checker interprets.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectorArg {
    pub key: String,
    /// The value as written, except that every `$name` / `${expression}` is replaced by the
    /// marker `$(hN)`, where `N` indexes `holes`. (`$$` writes a literal dollar sign.)
    pub value: String,
    pub span: Span,
    /// The expressions of the run-time parts of the value, in order.
    pub holes: Vec<Expr>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectorLit {
    /// One of `p r a e s n`.
    pub var: char,
    pub args: Vec<SelectorArg>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FieldInit {
    pub name: String,
    pub name_span: Span,
    pub value: Expr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FormatPart {
    Lit(String),
    Expr(Expr),
}

/// Which value a file becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IncludeKind {
    /// `include_str!`: a `str`.
    Str,
    /// `include_bytes!`: a `list<int>` with one number (0 to 255) for each byte.
    Bytes,
    /// `include_words!`: a `list<int>` with one number for every 4 bytes, the lowest byte first.
    Words,
}

impl IncludeKind {
    pub const ALL: [IncludeKind; 3] = [IncludeKind::Str, IncludeKind::Bytes, IncludeKind::Words];

    pub fn name(self) -> &'static str {
        match self {
            IncludeKind::Str => "include_str",
            IncludeKind::Bytes => "include_bytes",
            IncludeKind::Words => "include_words",
        }
    }

    pub fn from_name(name: &str) -> Option<IncludeKind> {
        IncludeKind::ALL.into_iter().find(|k| k.name() == name)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Include {
    pub kind: IncludeKind,
    pub name_span: Span,
    /// As written, from the project folder.
    pub path: String,
    pub path_span: Span,
    /// The contents; `None` until `includes.rs` has read the file, and when it could not.
    pub data: Option<IncludeData>,
}

/// Shared, because a tree is copied for every version that is built.
#[derive(Clone, Debug, PartialEq)]
pub enum IncludeData {
    Text(Arc<str>),
    Ints(Arc<[i32]>),
}

/// A piece of a command.
#[derive(Clone, Debug, PartialEq)]
pub enum CommandPart {
    Text(String, Span),
    Value(Expr),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    Int(i64),
    Float(String),
    Bool(bool),
    Str(String),
    /// `f"x = {x}"`: text with embedded expressions.
    Format(Vec<FormatPart>),
    /// `/give @a stone $(count)`: a command written as in Minecraft.
    Command(Vec<CommandPart>),
    Ident(String),
    /// `include_words!("kernel/Image")`: what a file of the project holds.
    Include(Include),
    List(Vec<Expr>),
    /// `{ a: 1 }`
    Compound(Vec<FieldInit>),
    /// `Point { x: 1, y: 2 }`
    StructLit { module: Option<Ident>, name: Ident, fields: Vec<FieldInit> },
    /// `module::name`; the module of `a::b::name` is the identifier `a::b`.
    Path { module: Ident, name: Ident },
    /// `()`: the only value of the type `()`.
    Unit,
    /// An expression that is missing or could not be parsed (the parser has reported it). Lets
    /// the rest of the statement, and of the file, still be read.
    Error,
    Selector(SelectorLit),
    /// `~`, `~1`, `^-2`
    Rel { kind: RelKind, offset: Option<String> },
    Unary { op: UnOp, expr: Box<Expr> },
    Binary { op: BinOp, lhs: Box<Expr>, rhs: Box<Expr> },
    /// `a..b`, `a..=b`, `..b`, `a..`
    Range { start: Option<Box<Expr>>, end: Option<Box<Expr>>, inclusive: bool },
    /// Method calls are `Call` on a `Field`: `xs.push(1)`.
    Call { callee: Box<Expr>, args: Vec<Expr> },
    Field { base: Box<Expr>, name: Ident },
    Index { base: Box<Expr>, index: Box<Expr> },
    /// `match value { pattern => body, ... }`
    Match { scrut: Box<Expr>, arms: Vec<MatchArm> },
}

/// One arm of a `match`: `pattern [if guard] => body`.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchArm {
    pub pat: Pattern,
    pub guard: Option<Expr>,
    pub body: ArmBody,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ArmBody {
    /// `pattern => expression`
    Expr(Expr),
    /// `pattern => { statements }`, also `=> return x`, `=> break`, `=> continue`.
    Block(Block),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pattern {
    pub kind: PatKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PatKind {
    /// `_`
    Wild,
    /// A bare name: a new variable, unless it names a unit variant in scope (`None`).
    Ident(Ident),
    Int(i64),
    Bool(bool),
    Str(String),
    /// `Some(p)`, `Option::None`, `util::Shape::Line(a, b)`; `parens` tells `Dot()` from `Dot`.
    Variant { module: Option<Ident>, name: Ident, fields: Vec<Pattern>, parens: bool },
    /// `A | B`
    Or(Vec<Pattern>),
}
