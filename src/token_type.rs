

/// Tokens produced by the StellaEL lexer.
///
/// These are the atomic units the parser consumes to build an [`Expr`] AST.
///
/// The lexer normalizes and groups input text into meaningful categories such as:
///
/// - identifiers
/// - numbers
/// - string literals (`STR(...)`)
/// - operators (including multi-word operators like `"IS NOT EQUAL"`)
/// - punctuation
///
/// Tokenization is case-insensitive for operators but preserves the identifier text.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenTypes {
    /// Identifier token.
    ///
    /// Represents variable names such as:
    ///
    /// ```text
    /// username
    /// age
    /// price_with_tax
    /// discountRate
    /// ```
    ///
    /// Identifiers resolve to runtime values through the evaluation context.
    Ident(String),

    /// Function identifier (future use).
    ///
    /// Reserved for optional function calls or built-ins.
    ///
    /// Unlike `Ident`, these are meant to represent callable expressions,
    /// such as:
    ///
    /// ```text
    /// LEN
    /// LOWER
    /// JSON
    /// ```
    ///
    /// Currently unused, but kept for future growth (built-in function system).
    FuncIdent(String),

    /// String literal, always produced from `STR(...)`.
    ///
    /// The lexer captures **everything inside the parentheses exactly as-is**,
    /// without escaping or trimming:
    ///
    /// ```text
    /// STR(john doe)       → LiteralString("john doe")
    /// STR(a(b)c)          → LiteralString("a(b)c")
    /// STR(  spaced  )     → LiteralString("  spaced  ")
    /// ```
    ///
    /// Nested parentheses are supported.
    LiteralString(String),

    /// Operator token.
    ///
    /// Operator strings may consist of:
    /// - a single keyword: `"GT"`, `"LT"`, `"EQ"`, `"AND"`, `"+"`, `"-"`
    /// - **multi-word operators**: `"IS NOT EQUAL"`, `"NOT LT"`, `"NOT EMPTY"`
    ///
    /// Multi-word operators are matched using **maximal munch** ordering so:
    ///
    /// ```text
    /// IS NOT EQUAL
    /// ```
    ///
    /// is recognized as one operator and **not** split into `"IS"`, `"NOT"`, `"EQUAL"`.
    Operator(String),

    /// Numeric literal.
    ///
    /// Stored as `f64`. The lexer supports:
    ///
    /// ```text
    /// 2
    /// 3.14
    /// 1e5
    /// 2.5e-3
    /// .5
    /// ```
    ///
    /// Unary minus is *not* encoded here — it becomes a `UnaryOp` node in the AST.
    LiteralNumber(f64),

    /// Opening parenthesis `(`.
    ///
    /// Used for grouping and explicit precedence control.
    LParen,

    /// Closing parenthesis `)`.
    RParen,

    /// Comma `,`.
    ///
    /// Currently included for potential future features such as:
    /// - function arguments
    /// - tuple literals
    /// - array literals
    ///
    /// Not used by the parser yet, but safe to have in the token stream.
    Comma,
}
