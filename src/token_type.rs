//! Tokens produced by the lexer.
//!
//! A token carries a [`Span`] so that every later phase — parsing, type
//! checking, evaluation — can point at the exact source text responsible for
//! a diagnostic.
//!
//! Two things are worth knowing about how tokens are shaped here:
//!
//! * **Identifiers keep their original casing.** The lexer used to uppercase
//!   every word, which meant a host that bound `age` could never be read by an
//!   expression, and `yaş` came back as `YAş`.
//!
//! * **Operators are resolved during lexing, not after.** A word that names a
//!   registered operator becomes [`TokenKind::Operator`] holding the operator's
//!   *canonical* name, so `IS NOT EQUAL`, `NOT EQ` and `NEQ` all arrive at the
//!   parser as the single token `NEQ`. Multi-word forms are matched by maximal
//!   munch against the registry, and only ever at whole-word boundaries — which
//!   is what stops `order` from lexing as `OR` followed by `der`.

use crate::error::Span;

/// A lexed token together with the source range it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

impl Token {
    pub fn new(kind: TokenKind, span: Span) -> Self {
        Self { kind, span }
    }
}

/// The atomic units the parser consumes.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    /// A name to be resolved against the input schema, an alias, or a
    /// function. Original casing is preserved.
    Ident(String),

    /// A registered operator, stored under its canonical name.
    ///
    /// The lexer has already collapsed aliases and multi-word spellings:
    ///
    /// ```text
    /// IS NOT EQUAL  ─┐
    /// NOT EQ        ─┼─→  Operator("NEQ")
    /// NEQ           ─┘
    /// ```
    Operator(String),

    /// Numeric literal. Always `f64`; `2`, `3.14`, `1e5` and `2.5E-10` all
    /// land here.
    Number(f64),

    /// String literal from `STR(...)`.
    ///
    /// Everything between the parentheses is taken verbatim — no escapes, no
    /// trimming — and nested parentheses are balanced, so `STR(a(b)c)` is the
    /// five characters `a(b)c`.
    Str(String),

    /// The `TRUE` keyword.
    True,

    /// The `FALSE` keyword.
    False,

    /// The `NULL` keyword.
    Null,

    /// `AS`, introducing an alias: `expr AS name`.
    As,

    /// `OF`, applying a call to an owner: `NTH(2) OF items`.
    Of,

    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,

    Comma,
    Colon,
    Semicolon,
    Dot,

    /// `|`, delimiting an object key that contains spaces: `|first name|`.
    Pipe,

    /// End of input. Always the final token, so the parser can report a
    /// position for "unexpected end of input" instead of running off the end.
    Eof,
}

impl TokenKind {
    /// A short human-readable description, used in parser diagnostics.
    ///
    /// Reads naturally after "unexpected" and "expected": *unexpected `)`*,
    /// *unexpected end of input*, *unexpected identifier `age`*.
    pub fn describe(&self) -> String {
        match self {
            TokenKind::Ident(name) => format!("identifier `{name}`"),
            TokenKind::Operator(op) => format!("operator `{op}`"),
            TokenKind::Number(n) => format!("number `{n}`"),
            TokenKind::Str(_) => "string literal".to_string(),
            TokenKind::True => "`TRUE`".to_string(),
            TokenKind::False => "`FALSE`".to_string(),
            TokenKind::Null => "`NULL`".to_string(),
            TokenKind::As => "`AS`".to_string(),
            TokenKind::Of => "`OF`".to_string(),
            TokenKind::LParen => "`(`".to_string(),
            TokenKind::RParen => "`)`".to_string(),
            TokenKind::LBracket => "`[`".to_string(),
            TokenKind::RBracket => "`]`".to_string(),
            TokenKind::LBrace => "`{`".to_string(),
            TokenKind::RBrace => "`}`".to_string(),
            TokenKind::Comma => "`,`".to_string(),
            TokenKind::Colon => "`:`".to_string(),
            TokenKind::Semicolon => "`;`".to_string(),
            TokenKind::Dot => "`.`".to_string(),
            TokenKind::Pipe => "`|`".to_string(),
            TokenKind::Eof => "end of input".to_string(),
        }
    }

    /// Whether this token can never continue an expression, and therefore
    /// marks a clean stopping point for the parser.
    pub fn is_eof(&self) -> bool {
        matches!(self, TokenKind::Eof)
    }
}
