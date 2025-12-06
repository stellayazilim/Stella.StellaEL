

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
    Ident(String),
    LiteralNumber(f64),
    LiteralString(String),

    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,

    Semicolon,
    Colon,
    Comma,
    Dot,
    Pipe,
    As,
    Of,

    EOF,
}
