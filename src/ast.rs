use crate::token_type::TokenTypes;

/// One executable unit in StellaEL.
/// A program may contain:
///
///   expr                 (expression statement)
///   expr AS name         (alias statement)
///
/// Aliases bind values into context during evaluation.
#[derive(Debug, Clone)]
pub enum Statement {
    /// name = evaluate(expr)
    Alias {
        name: String,
        expr: Expr,
    },

    /// Final expression (e.g. query, filter, transform)
    Expr(Expr),
}

/// A whole program = sequence of statements.
/// Only the *last* statement’s value is returned by evaluator.
/// All others must be Alias statements or they produce an error.
#[derive(Debug, Clone)]
pub struct Program {
    pub statements: Vec<Statement>,
}

/// The core Abstract Syntax Tree of StellaEL.
///
/// Everything — operators, function calls, DSL constructs —
/// is normalized into `Expr::FuncCall`.
///
/// Examples:
///   3 EQ 5            → FuncCall("EQ", params=[3,5], owned=None)
///   NOT x             → FuncCall("NOT", params=[x])
///   NTH(2) OF arr     → FuncCall("NTH", params=[2], owned=Some(arr))
///
/// Array/Object literals remain as literals.
/// Alias expressions exist *inside* an Expr, unlike top-level Statement::Alias.
#[derive(Debug, Clone)]
pub enum Expr {
    /// Identifier lookup (variables, aliases, parameters…)
    Ident(String),

    /// Function / operator call.
    ///
    /// name   → canonical function/operator name (resolved by registry)
    /// params → positional arguments
    /// owned  → optional owned-object (used by `OF`)
    ///
    /// Example:
    ///   COUNT OF PRODUCTS
    /// becomes:
    ///   FuncCall {
    ///       name: "COUNT",
    ///       params: [],
    ///       owned: Some(Expr::Ident("PRODUCTS"))
    ///   }
    ///
    FuncCall {
        name: String,
        params: Vec<Expr>,
        owned: Option<Box<Expr>>,
    },

    /// “Raw” string literal (from STR(...))
    LiteralString(String),

    /// f64 numeric literal
    LiteralNumber(f64),

    /// Array literal: [a, b, c]
    ArrayLiteral(Vec<Expr>),

    /// Object literal: [ key : value , ... ]
    ObjectLiteral(Vec<(String, Expr)>),

/// Expression-level alias: (expr AS name)
    ///
    /// This is different from Statement::Alias, which is top-level.
    Alias {
        alias: String,
        expr: Box<Expr>,
    },

    FieldAccess {
        object: Box<Expr>,
        field: String,
    },
    
    Statements(Vec<Expr>),

}

/// Any parse failure (unexpected tokens, incomplete input, etc.)
#[derive(Debug, Clone)]
pub enum ParseError {
    UnexpectedEof,
    UnexpectedToken(TokenTypes),
    ExpectedExpression,
}
