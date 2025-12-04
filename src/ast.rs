use crate::token_type::TokenTypes;

/// Abstract Syntax Tree (AST) for a parsed StellaEL expression.
///
/// This is the high-level, language-agnostic representation of an input string.
/// The pipeline is:
///
/// ```text
///  &str  ──Lexer──>  Vec<TokenTypes>  ──Parser──>  Expr  ──Evaluator──>  Value
/// ```
///
/// The evaluator only needs to work with this enum; it does not care about
/// the original source layout (whitespace, exact casing, etc.).
#[derive(Debug, Clone)]
pub enum Expr {
    /// Variable / identifier reference.
    ///
    /// Examples:
    /// - `username`
    /// - `age`
    /// - `price_with_tax`
    ///
    /// At evaluation time this is resolved against a [`Context`] by name.
    Ident(String),

    /// String literal produced by `STR(...)`.
    ///
    /// All characters between `STR(` and the matching `)` are taken **as-is**
    /// (including spaces), e.g.:
    ///
    /// ```text
    /// STR(john doe)        → LiteralString("john doe")
    /// STR(a(b)c)           → LiteralString("a(b)c")
    /// STR({"k": "v"})      → LiteralString("{\"k\": \"v\"}")
    /// ```
    LiteralString(String),

    /// Numeric literal (always stored as `f64`).
    ///
    /// Supported input formats include:
    ///
    /// ```text
    /// 2        → 2.0
    /// 3.14     → 3.14
    /// 1e5      → 100000.0
    /// 1.5e-2   → 0.015
    /// ```
    ///
    /// The unary `-` is represented as a separate [`UnaryOp`] node, not
    /// baked into this value (i.e. `-5` parses as `UnaryOp { op: "-", expr: LiteralNumber(5.0) }`).
    LiteralNumber(f64),

    /// Unary operator application.
    ///
    /// Examples:
    ///
    /// ```text
    /// NOT username
    /// -age
    /// NOT EMPTY email
    /// ```
    ///
    /// The `op` field holds the operator text exactly as it was tokenized
    /// (e.g. `"NOT"`, `"-"`, `"NOT EMPTY"`).
    UnaryOp {
        /// Operator token text (e.g. `"NOT"`, `"-"`, `"NOT EMPTY"`).
        op: String,

        /// Expression the operator is applied to.
        expr: Box<Expr>,
    },

    /// Binary operator application: `left OP right`.
    ///
    /// Examples:
    ///
    /// ```text
    /// username IS NOT EQUAL STR(jdoe)
    /// (2 + 3) * 4
    /// age GT 18
    /// price NOT LT 100
    /// ```
    ///
    /// The parser has already applied precedence and associativity rules,
    /// so this tree is fully disambiguated:
    ///
    /// ```text
    /// 2 + 3 * 4
    /// ```
    ///
    /// becomes:
    ///
    /// ```text
    /// BinaryOp {
    ///     left:  LiteralNumber(2.0),
    ///     op:    "+",
    ///     right: BinaryOp {
    ///         left:  LiteralNumber(3.0),
    ///         op:    "*",
    ///         right: LiteralNumber(4.0),
    ///     }
    /// }
    /// ```
    BinaryOp {
        /// Left-hand side operand.
        left: Box<Expr>,

        /// Operator token text (e.g. `"GT"`, `"IS NOT EQUAL"`, `"+"`).
        ///
        /// This is kept as a string so that:
        /// - the lexer/parser stay simple
        /// - the evaluator can dispatch on a small set of known operators
        /// - new operators can be added without changing the AST shape.
        op: String,

        /// Right-hand side operand.
        right: Box<Expr>,
    },
}

/// Errors that can occur while parsing a token stream into an [`Expr`].
///
/// The parser is intentionally minimal and fails fast; it does not attempt
/// advanced error recovery or diagnostics (yet).
#[derive(Debug, Clone)]
pub enum ParseError {
    /// The input ended before a complete expression could be parsed.
    ///
    /// Example:
    /// ```text
    /// 1 +
    ///   ^─ EOF here
    /// ```
    UnexpectedEof,

    /// A token was encountered where a different kind of construct was expected.
    ///
    /// For example, seeing `")"` where an expression was expected, or an
    /// identifier where a binary operator was required.
    UnexpectedToken(TokenTypes),

    /// No valid expression could be parsed at the current position.
    ///
    /// This is typically raised when `parse_prefix` cannot recognize any
    /// valid starting form (identifier, literal, unary operator, or `(`).
    ExpectedExpression,
}
