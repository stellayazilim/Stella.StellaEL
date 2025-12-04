

use crate::ast::{Expr, ParseError};
use crate::token_type::TokenTypes;


/// Pratt-style parser for the Stella Expression Language.
///
/// The parser consumes a list of tokens produced by the [`Lexer`],
/// and constructs a fully disambiguated [`Expr`] AST using
/// operator precedence and associativity rules.
///
/// Pipeline:
/// ```text
///   &str ──Lexer──> Vec<TokenTypes> ──Parser──> Expr ──Evaluator──> Value
/// ```
///
/// This parser supports:
/// - prefix operators (`NOT`, unary `-`, unary `+`, `NOT EMPTY`)
/// - infix operators (`+`, `*`, `GT`, `IS NOT EQUAL`, etc.)
/// - multi-word operators (matched earlier during lexing)
/// - parentheses for explicit grouping
pub struct Parser {
    tokens: Vec<TokenTypes>,
    pos: usize,
}

impl Parser {
    // region: ctor

    /// Creates a new parser from a list of tokens.
    pub fn new(tokens: Vec<TokenTypes>) -> Self {
        Self { tokens, pos: 0 }
    }

    // endregion

    // region: public API

    /// Parses a complete expression from the token stream.
    ///
    /// This is the entry point used by callers.
    /// It uses the Pratt algorithm internally (`parse_prec`).
    pub fn parse_expression(&mut self) -> Result<Expr, ParseError> {
        let expr = self.parse_prec(0)?;

        // Optional: ensure no trailing tokens remain.
        // if self.peek().is_some() {
        //     return Err(ParseError::UnexpectedToken(self.peek().unwrap().clone()));
        // }

        Ok(expr)
    }

    // endregion

    // region: pratt parser core

    /// Pratt-style precedence parser.
    ///
    /// `min_prec` ensures correct binding strength so that:
    /// - higher precedence ops bind tighter
    /// - unary operators bind before binary ones
    /// - associativity rules are respected
    fn parse_prec(&mut self, min_prec: u8) -> Result<Expr, ParseError> {
        // Parse prefix form: unary, literal, identifier, or (expr).
        let mut lhs = self.parse_prefix()?;

        // Repeatedly parse binary operations with sufficient precedence.
        loop {
            // Look ahead for an operator token.
            let op_text = match self.peek() {
                Some(TokenTypes::Operator(op)) => op.clone(),
                _ => break, // not an operator → done
            };

            let prec = infix_precedence(&op_text);

            // Stop if precedence is lower than required.
            if prec < min_prec || prec == 0 {
                break;
            }

            self.advance();  // consume operator token

            // Parse right-hand side with increased minimum precedence.
            let rhs = self.parse_prec(prec + 1)?;

            // Merge node into a BinaryOp expression.
            lhs = Expr::BinaryOp {
                left: Box::new(lhs),
                op: op_text,
                right: Box::new(rhs),
            };
        }

        Ok(lhs)
    }

    /// Parses a prefix expression:
    /// - unary operator (`NOT`, unary `-`, unary `+`)
    /// - parenthesized group `( expr )`
    /// - identifier
    /// - literal (string or number)
    fn parse_prefix(&mut self) -> Result<Expr, ParseError> {
        match self.peek() {
            // Prefix operators (NOT, NOT EMPTY, unary -, unary +)
            Some(TokenTypes::Operator(op)) if is_prefix(op) => {
                // Consume operator.
                let op = if let Some(TokenTypes::Operator(o)) = self.advance() {
                    o
                } else {
                    unreachable!()
                };

                let prec = prefix_precedence(&op);

                // Parse expression with correct precedence.
                let expr = self.parse_prec(prec)?;

                Ok(Expr::UnaryOp {
                    op,
                    expr: Box::new(expr),
                })
            }

            // Parenthesized group: ( expr )
            Some(TokenTypes::LParen) => {
                self.advance();                    // consume '('
                let expr = self.parse_prec(0)?;    // parse inside group

                match self.advance() {             // must consume ')'
                    Some(TokenTypes::RParen) => Ok(expr),
                    other => Err(ParseError::UnexpectedToken(
                        other.unwrap_or(TokenTypes::LParen),
                    )),
                }
            }

            // Identifier
            Some(TokenTypes::Ident(_)) => {
                if let Some(TokenTypes::Ident(name)) = self.advance() {
                    Ok(Expr::Ident(name))
                } else {
                    unreachable!()
                }
            }

            // String literal
            Some(TokenTypes::LiteralString(_)) => {
                if let Some(TokenTypes::LiteralString(value)) = self.advance() {
                    Ok(Expr::LiteralString(value))
                } else {
                    unreachable!()
                }
            }

            // Number literal
            Some(TokenTypes::LiteralNumber(_)) => {
                if let Some(TokenTypes::LiteralNumber(value)) = self.advance() {
                    Ok(Expr::LiteralNumber(value))
                } else {
                    unreachable!()
                }
            }

            // Unexpected end of input.
            None => Err(ParseError::UnexpectedEof),

            // Any unexpected token.
            Some(tok) => Err(ParseError::UnexpectedToken(tok.clone())),
        }
    }

    // endregion

    // region: token helpers

    /// Returns the current token without advancing.
    fn peek(&self) -> Option<&TokenTypes> {
        self.tokens.get(self.pos)
    }

    /// Returns the current token and moves the cursor forward.
    fn advance(&mut self) -> Option<TokenTypes> {
        if self.pos >= self.tokens.len() {
            None
        } else {
            let t = self.tokens[self.pos].clone();
            self.pos += 1;
            Some(t)
        }
    }

    // endregion
}

// region: operator rules (embedded precedence table)

/// Returns `true` if `op` is a recognized unary prefix operator.
fn is_prefix(op: &str) -> bool {
    matches!(
        op,
        "NOT"
            | "NOT EMPTY"
            | "-"   // unary minus
            | "+"   // unary plus
    )
}

/// Precedence of unary prefix operators.
/// Higher value = binds tighter.
fn prefix_precedence(op: &str) -> u8 {
    match op {
        "NOT" | "NOT EMPTY" | "-" | "+" => 30,
        _ => 0,
    }
}

/// Precedence table for binary infix operators.
///
/// This determines how tightly operators bind:
/// - 25–20: math ops
/// - 15:    addition/subtraction
/// - 10:    comparisons
/// - 5–3:   logical ops
fn infix_precedence(op: &str) -> u8 {
    match op {
        // Math ops
        "^" => 25,
        "*" | "/" | "%" => 20,
        "+" | "-" => 15,

        // Comparisons
        "GT" | "LT" | "GTE" | "LTE"
        | "EQ" | "NEQ"
        | "NOT EQ"
        | "IS EQUAL"
        | "IS NOT EQUAL"
        | "NOT GT"
        | "NOT LT" => 10,

        // Logical ops
        "AND" => 5,
        "OR"  => 3,

        _ => 0,
    }
}

// endregion



#[cfg(test)]
mod tests {
    //! Parser unit tests for the StellaEL Pratt parser.
    //!
    //! These tests verify:
    //! - correct operator precedence
    //! - correct multi-word operator parsing
    //! - correct unary operator parsing
    //! - correct AST construction rules
    //!
    //! The goal is to guarantee that the parser forms the exact canonical
    //! AST tree expected by the evaluator.

    use super::*;
    use super::super::lexer::Lexer;

    /// Ensures mathematical operator precedence is honored.
    ///
    /// Input:
    /// ```text
    /// 2 + 3 * 4
    /// ```
    ///
    /// Expected AST shape:
    /// ```text
    ///        (+)
    ///       /   \
    ///     2     (*)
    ///          /   \
    ///         3     4
    /// ```
    #[test]
    fn test_parse_simple_math() {
        let input = "2 + 3 * 4";
        let tokens = Lexer::new(input).tokenize();
        let mut parser = Parser::new(tokens);

        let expr = parser.parse_expression().unwrap();

        match expr {
            Expr::BinaryOp { op, left, right } => {
                assert_eq!(op, "+");

                // Right side must be (3 * 4)
                match *right {
                    Expr::BinaryOp { op: right_op, .. } => {
                        assert_eq!(right_op, "*");
                    }
                    _ => panic!("Expected right-hand side to be BinaryOp '*'"),
                }

                // Left must be number 2
                match *left {
                    Expr::LiteralNumber(n) => assert_eq!(n, 2.0),
                    _ => panic!("Expected left-hand side to be number 2"),
                }
            }
            _ => panic!("Expected top-level node to be BinaryOp"),
        }
    }


    /// Ensures that multi-word operators such as `"IS NOT EQUAL"` are
    /// recognized as a **single operator token** and parsed correctly.
    ///
    /// Input:
    /// ```text
    /// username IS NOT EQUAL STR(john)
    /// ```
    ///
    /// Expected AST:
    /// ```text
    /// BinaryOp {
    ///   left: Ident("username"),
    ///   op: "IS NOT EQUAL",
    ///   right: LiteralString("john")
    /// }
    /// ```
    #[test]
    fn test_parse_multiword() {
        let input = "username IS NOT EQUAL STR(john)";
        let tokens = Lexer::new(input).tokenize();
        let mut parser = Parser::new(tokens);

        let expr = parser.parse_expression().unwrap();

        match expr {
            Expr::BinaryOp { op, left, right } => {
                assert_eq!(op, "IS NOT EQUAL");

                match *left {
                    Expr::Ident(ref name) => assert_eq!(name, "username"),
                    _ => panic!("Left side should be an identifier"),
                }

                match *right {
                    Expr::LiteralString(ref s) => assert_eq!(s, "john"),
                    _ => panic!("Right side should be a string literal"),
                }
            }
            _ => panic!("Expected BinaryOp for multi-word operator"),
        }
    }


    /// Ensures unary operators bind correctly before binary ones.
    ///
    /// Input:
    /// ```text
    /// -5 + 3
    /// ```
    ///
    /// Expected AST:
    /// ```text
    ///       (+)
    ///      /   \
    ///   (-)     3
    ///    |
    ///    5
    /// ```
    #[test]
    fn test_parse_unary() {
        let input = "-5 + 3";
        let tokens = Lexer::new(input).tokenize();
        let mut parser = Parser::new(tokens);

        let expr = parser.parse_expression().unwrap();

        // Top-level must be (+)
        match expr {
            Expr::BinaryOp { op, left, right } => {
                assert_eq!(op, "+");

                // Left must be unary negation of 5
                match *left {
                    Expr::UnaryOp { ref op, ref expr } => {
                        assert_eq!(op, "-");

                        match **expr {
                            Expr::LiteralNumber(n) => assert_eq!(n, 5.0),
                            _ => panic!("Unary '-' inner expression must be 5"),
                        }
                    }
                    _ => panic!("Left side must be a UnaryOp '-'"),
                }

                // Right must be number 3
                match *right {
                    Expr::LiteralNumber(n) => assert_eq!(n, 3.0),
                    _ => panic!("Right side must be number 3"),
                }
            }
            _ => panic!("Expected BinaryOp '+' at root"),
        }
    }
}
