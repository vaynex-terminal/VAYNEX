//! Pine Script syntax tree.

use crate::diagnostics::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Plus,
    Not,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Arg {
    pub name: Option<String>,
    pub value: Expr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SwitchCase {
    /// `None` is the default case (`=> value`).
    pub value: Option<Expr>,
    pub body: Block,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Color(u32),
    /// A possibly dotted identifier: `close`, `ta.sma`, `color.red`.
    Name(String),
    Call {
        callee: String,
        /// Generic argument of `array.new<float>()`-style calls.
        generic: Option<String>,
        args: Vec<Arg>,
    },
    /// Field access on a non-name value (`f().field`).
    Member(Box<Expr>, String),
    /// `value.method(args)` on any expression.
    MethodCall {
        recv: Box<Expr>,
        name: String,
        args: Vec<Arg>,
    },
    Index(Box<Expr>, Box<Expr>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    Tuple(Vec<Expr>),
    If {
        cond: Box<Expr>,
        then: Block,
        otherwise: Option<Block>,
    },
    Switch {
        subject: Option<Box<Expr>>,
        cases: Vec<SwitchCase>,
    },
    For {
        var: String,
        from: Box<Expr>,
        to: Box<Expr>,
        step: Option<Box<Expr>>,
        body: Block,
    },
    ForIn {
        index: Option<String>,
        item: String,
        iterable: Box<Expr>,
        body: Block,
    },
    While {
        cond: Box<Expr>,
        body: Block,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclMode {
    Plain,
    Var,
    Varip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub default: Option<Expr>,
    pub ty: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    Decl {
        mode: DeclMode,
        ty: Option<String>,
        name: String,
        value: Expr,
    },
    TupleDecl {
        names: Vec<String>,
        value: Expr,
    },
    Assign {
        name: String,
        op: AssignOp,
        value: Expr,
    },
    /// Assignment to a field (`obj.field := 1`, `a.b.c += 2`).
    AssignTarget {
        target: Expr,
        op: AssignOp,
        value: Expr,
    },
    /// `type Name` with its fields.
    TypeDef {
        name: String,
        fields: Vec<FieldDef>,
    },
    /// `enum Name` with its members (and optional titles).
    EnumDef {
        name: String,
        members: Vec<(String, Option<String>)>,
    },
    Expr(Expr),
    Break,
    Continue,
    FuncDef {
        name: String,
        params: Vec<Param>,
        body: Block,
        method: bool,
    },
    /// `type`, `import`, `export`, ... : kept so the compiler can report the exact line.
    Unsupported(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldDef {
    pub ty: String,
    pub name: String,
    pub default: Option<Expr>,
}

pub type Block = Vec<Stmt>;
