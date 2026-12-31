//! Abstract syntax tree for Lua 5.1 and Luau.
//!
//! The tree preserves source spans on every node so later stages (semantic
//! analysis, transformations, code generation, diagnostics) can refer back to
//! the original program. Luau-only nodes and annotations are represented
//! explicitly; they are only produced when parsing in Luau mode.

use artex_diagnostics::Span;

/// A parsed source file: a top-level block.
#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    pub block: Block,
    pub span: Span,
}

/// A sequence of statements.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

impl Block {
    pub fn is_empty(&self) -> bool {
        self.stmts.is_empty()
    }
}

/// A statement with its source span.
#[derive(Clone, Debug, PartialEq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

/// A local variable name with an optional Luau type annotation.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalName {
    pub name: String,
    pub span: Span,
    pub type_annotation: Option<TypeExpr>,
}

/// The name part of a `function` declaration: `base.field1.field2:method`.
#[derive(Clone, Debug, PartialEq)]
pub struct FunctionName {
    /// The leading identifier (`base`).
    pub base: String,
    pub base_span: Span,
    /// Dotted field path after the base, e.g. `field1`, `field2`.
    pub fields: Vec<(String, Span)>,
    /// Method name when declared with `:` (`base:method`), which adds an
    /// implicit `self` parameter.
    pub method: Option<(String, Span)>,
}

/// A function body, used both by function declarations and function expressions.
#[derive(Clone, Debug, PartialEq)]
pub struct FunctionBody {
    /// Luau generic type parameters, e.g. `<T, U...>`.
    pub generics: Vec<GenericParam>,
    pub params: Vec<LocalName>,
    pub is_vararg: bool,
    pub vararg_span: Option<Span>,
    pub vararg_type: Option<TypeExpr>,
    pub return_type: Option<TypeExpr>,
    pub body: Block,
    pub span: Span,
}

/// A Luau generic type parameter; `is_pack` is true for `T...`.
#[derive(Clone, Debug, PartialEq)]
pub struct GenericParam {
    pub name: String,
    pub span: Span,
    pub is_pack: bool,
}

/// A table constructor field.
#[derive(Clone, Debug, PartialEq)]
pub enum TableField {
    /// `{ expr }`
    Array(Expr),
    /// `{ name = expr }`
    Named {
        name: String,
        name_span: Span,
        value: Expr,
    },
    /// `{ [key] = expr }`
    Indexed { key: Expr, value: Expr },
}

/// Compound assignment operators (Luau only).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CompoundOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    Concat,
}

impl CompoundOp {
    pub fn as_str(self) -> &'static str {
        match self {
            CompoundOp::Add => "+=",
            CompoundOp::Sub => "-=",
            CompoundOp::Mul => "*=",
            CompoundOp::Div => "/=",
            CompoundOp::FloorDiv => "//=",
            CompoundOp::Mod => "%=",
            CompoundOp::Pow => "^=",
            CompoundOp::Concat => "..=",
        }
    }

    /// The binary operator this compound assignment desugars to.
    pub fn binary_op(self) -> BinOp {
        match self {
            CompoundOp::Add => BinOp::Add,
            CompoundOp::Sub => BinOp::Sub,
            CompoundOp::Mul => BinOp::Mul,
            CompoundOp::Div => BinOp::Div,
            CompoundOp::FloorDiv => BinOp::FloorDiv,
            CompoundOp::Mod => BinOp::Mod,
            CompoundOp::Pow => BinOp::Pow,
            CompoundOp::Concat => BinOp::Concat,
        }
    }
}

/// Kinds of statements.
#[derive(Clone, Debug, PartialEq)]
pub enum StmtKind {
    /// `local a, b: T = 1, 2`
    Local {
        names: Vec<LocalName>,
        values: Vec<Expr>,
    },
    /// `a = 1` or (Luau) `a += 1`
    Assign {
        targets: Vec<Expr>,
        values: Vec<Expr>,
        op: Option<CompoundOp>,
    },
    /// A function call used as a statement.
    Call(Expr),
    /// `do ... end`
    Do(Block),
    /// `while cond do ... end`
    While { cond: Expr, body: Block },
    /// `repeat ... until cond` (body locals are visible in `cond`)
    Repeat { body: Block, cond: Expr },
    /// `for i = start, stop [, step] do ... end`
    NumericFor {
        var: LocalName,
        start: Expr,
        end: Expr,
        step: Option<Expr>,
        body: Block,
    },
    /// `for a, b in exprs do ... end` (including Luau generalized iteration)
    GenericFor {
        vars: Vec<LocalName>,
        iter: Vec<Expr>,
        body: Block,
    },
    /// `if cond then ... elseif ... else ... end`
    If {
        branches: Vec<(Expr, Block)>,
        else_branch: Option<Block>,
    },
    /// `function name(...) ... end`
    FunctionDecl {
        name: FunctionName,
        body: FunctionBody,
    },
    /// `local function name(...) ... end`
    LocalFunction { name: LocalName, body: FunctionBody },
    /// `return exprs`
    Return { values: Vec<Expr> },
    /// `break`
    Break,
    /// `continue` (Luau only)
    Continue,
    /// Luau type alias: `[export] type Name<...> = TypeExpr`
    TypeAlias {
        export: bool,
        name: String,
        name_span: Span,
        generics: Vec<GenericParam>,
        value: TypeExpr,
    },
}

/// A binary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    Or,
    And,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `//` (Luau)
    FloorDiv,
    /// `%`
    Mod,
    /// `^`
    Pow,
    /// `..`
    Concat,
}

impl BinOp {
    pub fn as_str(self) -> &'static str {
        match self {
            BinOp::Or => "or",
            BinOp::And => "and",
            BinOp::Lt => "<",
            BinOp::Gt => ">",
            BinOp::Le => "<=",
            BinOp::Ge => ">=",
            BinOp::Eq => "==",
            BinOp::Ne => "~=",
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::FloorDiv => "//",
            BinOp::Mod => "%",
            BinOp::Pow => "^",
            BinOp::Concat => "..",
        }
    }
}

/// A unary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnOp {
    Neg,
    Not,
    Len,
}

/// A segment of a Luau interpolated string.
#[derive(Clone, Debug, PartialEq)]
pub enum InterpSegment {
    /// Literal text (decoded, binary-safe).
    Text(Vec<u8>),
    /// An embedded expression.
    Expr(Expr),
}

/// An expression with its source span.
#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

/// Kinds of expressions.
#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    Nil,
    Bool(bool),
    Number {
        raw: String,
        value: f64,
    },
    /// String literal contents (binary-safe).
    String(Vec<u8>),
    /// `...`
    Vararg,
    /// Luau interpolated string `` `a {b} c` ``
    InterpolatedString(Vec<InterpSegment>),
    /// A variable reference.
    Name(String),
    /// `function(...) ... end`
    Function(Box<FunctionBody>),
    /// A table constructor.
    Table(Vec<TableField>),
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Unary {
        op: UnOp,
        operand: Box<Expr>,
    },
    /// Luau if-expression: `if cond then then_expr else else_expr`
    IfExpr {
        cond: Box<Expr>,
        then_expr: Box<Expr>,
        else_expr: Box<Expr>,
    },
    /// `object.name`
    Field {
        object: Box<Expr>,
        name: String,
        name_span: Span,
    },
    /// `object[index]`
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
    },
    /// `func(args...)`
    Call {
        func: Box<Expr>,
        args: Vec<Expr>,
        /// Span of the closing argument token / call parentheses.
        args_span: Span,
    },
    /// `object:method(args...)`
    MethodCall {
        object: Box<Expr>,
        method: String,
        method_span: Span,
        args: Vec<Expr>,
        args_span: Span,
    },
    /// `(expr)`
    Paren(Box<Expr>),
    /// Luau type assertion `expr :: Type`
    TypeAssertion {
        expr: Box<Expr>,
        ty: TypeExpr,
    },
}

impl Expr {
    /// True when this expression is a valid assignment target
    /// (a variable, field access or index expression).
    pub fn is_assignable(&self) -> bool {
        matches!(
            self.kind,
            ExprKind::Name(_) | ExprKind::Field { .. } | ExprKind::Index { .. }
        )
    }

    /// True for call / method-call expressions.
    pub fn is_call(&self) -> bool {
        matches!(
            self.kind,
            ExprKind::Call { .. } | ExprKind::MethodCall { .. }
        )
    }
}

/// A Luau type expression with its source span.
#[derive(Clone, Debug, PartialEq)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

/// Named type reference, possibly dotted and with generic arguments: `Foo`,
/// `mod.Foo<number, string>`.
#[derive(Clone, Debug, PartialEq)]
pub struct NamedType {
    pub path: Vec<String>,
    pub generics: Vec<TypeExpr>,
}

/// A field in a table type.
#[derive(Clone, Debug, PartialEq)]
pub enum TypeField {
    /// `name: T`
    Named {
        name: String,
        name_span: Span,
        ty: TypeExpr,
    },
    /// `[K]: V`
    Indexer { key: TypeExpr, value: TypeExpr },
    /// `{ T }` array shorthand
    Array(TypeExpr),
}

/// Kinds of type expressions (Luau).
#[derive(Clone, Debug, PartialEq)]
pub enum TypeKind {
    /// A named type such as `number`, `string`, `Foo<Bar>` or `mod.Foo`.
    Named(NamedType),
    /// String singleton type `"abc"`.
    StringLit(Vec<u8>),
    /// Boolean singleton type `true` / `false`.
    BoolLit(bool),
    /// `nil` type.
    Nil,
    /// `typeof(expr)`
    Typeof(Box<Expr>),
    /// `T?`
    Optional(Box<TypeExpr>),
    /// `A | B | C`
    Union(Vec<TypeExpr>),
    /// `A & B & C`
    Intersection(Vec<TypeExpr>),
    /// `(A, B) -> C`, `(x: number) -> string`, `<T>(T) -> T`
    Function {
        generics: Vec<GenericParam>,
        params: Vec<TypeExpr>,
        returns: Box<TypeExpr>,
    },
    /// Parenthesized list of types, used for multiple returns: `(A, B)`.
    Tuple(Vec<TypeExpr>),
    /// `{ ... }`
    Table(Vec<TypeField>),
    /// `...T` prefix variadic type pack (e.g. `(number, ...string) -> ()`).
    Variadic(Box<TypeExpr>),
    /// `T...` postfix generic type pack (e.g. `type F<T...> = (T...) -> ()`).
    GenericPack(Box<TypeExpr>),
}
