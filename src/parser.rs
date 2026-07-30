//! Turning tokens into an abstract syntax tree.
//!
//! A Pratt parser: binding powers come from the registry rather than from a
//! table kept alongside it, so an operator's precedence and its implementation
//! cannot disagree.
//!
//! # What the parser refuses
//!
//! * **Leftover tokens.** A complete expression followed by anything else is an
//!   error. Stopping quietly at the first complete expression is how
//!   `age GT 18 garbage` used to answer `true`, and how `email NOT EMPTY`
//!   answered with the email address, having dropped the operator.
//!
//! * **Chained comparisons.** `a GT b GT c` is rejected rather than grouped one
//!   way and hoped about.
//!
//! * **Deep nesting.** Recursive descent on unbounded input overflows the
//!   stack, and a stack overflow aborts the process — no `catch_unwind` saves
//!   it, and under WebAssembly it traps. Around six hundred nested parentheses
//!   used to be enough. Depth is now capped and reported as a normal
//!   diagnostic.
//!
//! Nothing here panics. The previous parser had eleven `panic!` calls and read
//! past the end of the token stream with `unwrap`, so an empty input, a
//! dangling operator or an unclosed parenthesis each killed the process.

use crate::ast::{Expr, ExprKind};
use crate::error::{suggest, CompileError, CompileErrorKind, Span};
use crate::function::{Assoc, Fixity, FunctionRegistry};
use crate::token_type::{Token, TokenKind};

/// Binding power of field access, which binds tighter than any operator.
const BP_FIELD: u8 = 100;

/// Binding power of `OF`, which applies a call to the value that follows.
const BP_OF: u8 = 95;

/// How deeply expressions may nest before the parser gives up.
///
/// Generous for anything a person writes, and far below what overflows the
/// stack in either a debug or a release build.
pub const DEFAULT_MAX_DEPTH: usize = 64;

/// Builds an [`Expr`] from a token stream.
pub struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    registry: &'a FunctionRegistry,
    depth: usize,
    max_depth: usize,
}

impl<'a> Parser<'a> {
    pub fn new(registry: &'a FunctionRegistry, tokens: &'a [Token]) -> Self {
        Self {
            tokens,
            pos: 0,
            registry,
            depth: 0,
            max_depth: DEFAULT_MAX_DEPTH,
        }
    }

    /// Sets how deeply expressions may nest.
    pub fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Parses one complete expression and requires the input to end there.
    pub fn parse(&mut self) -> Result<Expr, CompileError> {
        let expr = self.parse_sequence()?;

        let token = self.peek();
        if !token.kind.is_eof() {
            return Err(CompileError::new(
                CompileErrorKind::TrailingTokens {
                    found: token.kind.describe(),
                },
                token.span,
            ));
        }

        Ok(expr)
    }

    /// One or more steps separated by `;`, yielding the value of the last.
    fn parse_sequence(&mut self) -> Result<Expr, CompileError> {
        let first = self.parse_step()?;

        if !matches!(self.peek().kind, TokenKind::Semicolon) {
            return Ok(first);
        }

        let mut steps = vec![first];
        while matches!(self.peek().kind, TokenKind::Semicolon) {
            self.advance();
            steps.push(self.parse_step()?);
        }

        let span = steps
            .first()
            .unwrap()
            .span
            .merge(steps.last().unwrap().span);

        Ok(Expr::new(ExprKind::Sequence(steps), span))
    }

    /// An expression, optionally bound to a name with `AS`.
    ///
    /// `AS` is only accepted here, at the top of a step, so that the scope of a
    /// binding is always plain to read: it lasts for the rest of the sequence.
    fn parse_step(&mut self) -> Result<Expr, CompileError> {
        let value = self.parse_expr(0)?;

        if !matches!(self.peek().kind, TokenKind::As) {
            return Ok(value);
        }
        self.advance();

        let token = self.peek().clone();
        let TokenKind::Ident(name) = token.kind else {
            return Err(CompileError::new(
                CompileErrorKind::UnexpectedToken {
                    found: token.kind.describe(),
                    expected: "a name after `AS`",
                },
                token.span,
            ));
        };
        self.advance();

        let span = value.span.merge(token.span);
        Ok(Expr::new(
            ExprKind::Alias {
                name,
                value: Box::new(value),
            },
            span,
        ))
    }

    /// The Pratt loop: a prefix form, then as many trailing forms as bind at
    /// least as tightly as `min_bp`.
    fn parse_expr(&mut self, min_bp: u8) -> Result<Expr, CompileError> {
        self.enter()?;
        let result = self.parse_expr_inner(min_bp);
        self.leave();
        result
    }

    fn parse_expr_inner(&mut self, min_bp: u8) -> Result<Expr, CompileError> {
        let mut lhs = self.parse_prefix()?;

        // Remembers the level of a non-associative operator already applied
        // here, so `a GT b GT c` is caught rather than silently grouped.
        let mut applied_non_assoc: Option<u8> = None;

        loop {
            let token = self.peek().clone();

            match &token.kind {
                TokenKind::Dot if BP_FIELD >= min_bp => {
                    lhs = self.parse_field_access(lhs)?;
                }

                TokenKind::Of if BP_OF >= min_bp => {
                    lhs = self.parse_of(lhs, token.span)?;
                }

                TokenKind::Operator(spelling) => {
                    let Some(function) = self.registry.trailing(spelling) else {
                        break;
                    };
                    if function.bp < min_bp {
                        break;
                    }

                    let (name, fixity, bp, assoc, right_bp) = (
                        function.canonical,
                        function.fixity,
                        function.bp,
                        function.assoc,
                        function.right_bp(),
                    );

                    if assoc == Assoc::None && applied_non_assoc == Some(bp) {
                        return Err(CompileError::new(
                            CompileErrorKind::NonAssociative {
                                op: spelling.clone(),
                            },
                            token.span,
                        ));
                    }

                    let spelling = spelling.clone();
                    self.advance();

                    lhs = match fixity {
                        Fixity::Postfix => {
                            let span = lhs.span.merge(token.span);
                            Expr::new(
                                ExprKind::Call {
                                    name,
                                    spelling,
                                    args: vec![lhs],
                                },
                                span,
                            )
                        }
                        Fixity::Infix => {
                            let rhs = self.parse_expr(right_bp)?;
                            let span = lhs.span.merge(rhs.span);

                            if assoc == Assoc::None {
                                applied_non_assoc = Some(bp);
                            }

                            Expr::new(
                                ExprKind::Call {
                                    name,
                                    spelling,
                                    args: vec![lhs, rhs],
                                },
                                span,
                            )
                        }
                        Fixity::Prefix | Fixity::Call => break,
                    };
                }

                _ => break,
            }
        }

        Ok(lhs)
    }

    /// `object.field`, where the field may also be a position: `items.0`.
    fn parse_field_access(&mut self, object: Expr) -> Result<Expr, CompileError> {
        self.advance();

        let token = self.peek().clone();
        let field = match &token.kind {
            TokenKind::Ident(name) => name.clone(),
            TokenKind::Number(n) if n.fract() == 0.0 && *n >= 0.0 => (*n as u64).to_string(),
            _ => {
                return Err(CompileError::new(
                    CompileErrorKind::UnexpectedToken {
                        found: token.kind.describe(),
                        expected: "a field name or position after `.`",
                    },
                    token.span,
                ))
            }
        };
        self.advance();

        let span = object.span.merge(token.span);
        Ok(Expr::new(
            ExprKind::Field {
                object: Box::new(object),
                field,
            },
            span,
        ))
    }

    /// `NTH(2) OF items`, which supplies the owner as the call's first
    /// argument. `NTH(items, 2)` is the same call written the other way round.
    fn parse_of(&mut self, call: Expr, of_span: Span) -> Result<Expr, CompileError> {
        let ExprKind::Call {
            name,
            spelling,
            mut args,
        } = call.kind
        else {
            return Err(CompileError::new(
                CompileErrorKind::UnexpectedToken {
                    found: "`OF`".to_string(),
                    expected: "a call before `OF`, as in `NTH(2) OF items`",
                },
                of_span,
            ));
        };

        self.advance();
        let owner = self.parse_expr(BP_OF + 1)?;

        let span = call.span.merge(owner.span);
        args.insert(0, owner);

        Ok(Expr::new(
            ExprKind::Call {
                name,
                spelling,
                args,
            },
            span,
        ))
    }

    /// A literal, a name, a collection, a parenthesised group, or a prefix
    /// operator applied to one of those.
    fn parse_prefix(&mut self) -> Result<Expr, CompileError> {
        let token = self.peek().clone();

        match token.kind {
            TokenKind::Number(n) => {
                self.advance();
                Ok(Expr::new(ExprKind::Number(n), token.span))
            }
            TokenKind::Str(s) => {
                self.advance();
                Ok(Expr::new(ExprKind::Str(s.into()), token.span))
            }
            TokenKind::True => {
                self.advance();
                Ok(Expr::new(ExprKind::Bool(true), token.span))
            }
            TokenKind::False => {
                self.advance();
                Ok(Expr::new(ExprKind::Bool(false), token.span))
            }
            TokenKind::Null => {
                self.advance();
                Ok(Expr::new(ExprKind::Null, token.span))
            }

            TokenKind::Ident(name) => {
                self.advance();

                // A name followed by `(` was meant as a call, so say which
                // function is missing rather than complaining about the paren.
                if matches!(self.peek().kind, TokenKind::LParen) {
                    return Err(CompileError::new(
                        CompileErrorKind::UnknownFunction {
                            suggestion: suggest(&name, self.registry.names()),
                            name,
                        },
                        token.span,
                    ));
                }

                Ok(Expr::new(ExprKind::Ident(name), token.span))
            }

            TokenKind::Operator(ref spelling) => self.parse_operator_prefix(spelling, token.span),

            TokenKind::LParen => {
                self.advance();
                let inner = self.parse_sequence()?;
                let close = self.expect(
                    |kind| matches!(kind, TokenKind::RParen),
                    "`)` to close the group",
                )?;

                Ok(Expr::new(inner.kind, token.span.merge(close)))
            }

            TokenKind::LBracket => self.parse_array(token.span),
            TokenKind::LBrace => self.parse_object(token.span),

            TokenKind::Eof => Err(CompileError::new(
                CompileErrorKind::UnexpectedEof {
                    expected: "an expression",
                },
                token.span,
            )),

            _ => Err(CompileError::new(
                CompileErrorKind::UnexpectedToken {
                    found: token.kind.describe(),
                    expected: "an expression",
                },
                token.span,
            )),
        }
    }

    /// An operator where an expression begins: either a prefix operator or a
    /// call.
    fn parse_operator_prefix(
        &mut self,
        spelling: &str,
        span: Span,
    ) -> Result<Expr, CompileError> {
        let Some(function) = self.registry.leading(spelling) else {
            // Found where an expression starts, but only registered as
            // something that follows a value.
            if self.registry.trailing(spelling).is_some() {
                return Err(CompileError::new(
                    CompileErrorKind::UnexpectedToken {
                        found: format!("operator `{spelling}`"),
                        expected: "an expression — this operator is written after a value, as in `email NOT EMPTY`",
                    },
                    span,
                ));
            }

            return Err(CompileError::new(
                CompileErrorKind::UnknownFunction {
                    name: spelling.to_string(),
                    suggestion: suggest(spelling, self.registry.names()),
                },
                span,
            ));
        };

        let name = function.canonical;
        let fixity = function.fixity;
        let bp = function.bp;
        self.advance();

        match fixity {
            Fixity::Prefix => {
                let operand = self.parse_expr(bp)?;
                let full = span.merge(operand.span);

                Ok(Expr::new(
                    ExprKind::Call {
                        name,
                        spelling: spelling.to_string(),
                        args: vec![operand],
                    },
                    full,
                ))
            }

            Fixity::Call => {
                let (args, close) = self.parse_arguments()?;

                Ok(Expr::new(
                    ExprKind::Call {
                        name,
                        spelling: spelling.to_string(),
                        args,
                    },
                    span.merge(close),
                ))
            }

            Fixity::Infix | Fixity::Postfix => Err(CompileError::new(
                CompileErrorKind::UnexpectedToken {
                    found: format!("operator `{spelling}`"),
                    expected: "an expression",
                },
                span,
            )),
        }
    }

    /// `( a, b, c )` after a call's name.
    fn parse_arguments(&mut self) -> Result<(Vec<Expr>, Span), CompileError> {
        self.expect(
            |kind| matches!(kind, TokenKind::LParen),
            "`(` to open the argument list",
        )?;

        let mut args = Vec::new();

        if matches!(self.peek().kind, TokenKind::RParen) {
            let close = self.peek().span;
            self.advance();
            return Ok((args, close));
        }

        loop {
            args.push(self.parse_expr(0)?);

            match self.peek().kind {
                TokenKind::Comma => {
                    self.advance();
                }
                TokenKind::RParen => {
                    let close = self.peek().span;
                    self.advance();
                    return Ok((args, close));
                }
                _ => {
                    let token = self.peek();
                    return Err(CompileError::new(
                        CompileErrorKind::UnexpectedToken {
                            found: token.kind.describe(),
                            expected: "`,` or `)` in the argument list",
                        },
                        token.span,
                    ));
                }
            }
        }
    }

    fn parse_array(&mut self, open: Span) -> Result<Expr, CompileError> {
        self.advance();

        let mut items = Vec::new();

        if matches!(self.peek().kind, TokenKind::RBracket) {
            let close = self.peek().span;
            self.advance();
            return Ok(Expr::new(ExprKind::Array(items), open.merge(close)));
        }

        loop {
            items.push(self.parse_expr(0)?);

            match self.peek().kind {
                TokenKind::Comma => {
                    self.advance();
                }
                TokenKind::RBracket => {
                    let close = self.peek().span;
                    self.advance();
                    return Ok(Expr::new(ExprKind::Array(items), open.merge(close)));
                }
                _ => {
                    let token = self.peek();
                    return Err(CompileError::new(
                        CompileErrorKind::UnexpectedToken {
                            found: token.kind.describe(),
                            expected: "`,` or `]` in the array",
                        },
                        token.span,
                    ));
                }
            }
        }
    }

    fn parse_object(&mut self, open: Span) -> Result<Expr, CompileError> {
        self.advance();

        let mut fields = Vec::new();

        if matches!(self.peek().kind, TokenKind::RBrace) {
            let close = self.peek().span;
            self.advance();
            return Ok(Expr::new(ExprKind::Object(fields), open.merge(close)));
        }

        loop {
            let key = self.parse_object_key()?;
            self.expect(
                |kind| matches!(kind, TokenKind::Colon),
                "`:` between an object key and its value",
            )?;
            fields.push((key, self.parse_expr(0)?));

            match self.peek().kind {
                TokenKind::Comma => {
                    self.advance();
                }
                TokenKind::RBrace => {
                    let close = self.peek().span;
                    self.advance();
                    return Ok(Expr::new(ExprKind::Object(fields), open.merge(close)));
                }
                _ => {
                    let token = self.peek();
                    return Err(CompileError::new(
                        CompileErrorKind::UnexpectedToken {
                            found: token.kind.describe(),
                            expected: "`,` or `}` in the object",
                        },
                        token.span,
                    ));
                }
            }
        }
    }

    /// A bare name, a string literal, or `|words with spaces|`.
    fn parse_object_key(&mut self) -> Result<String, CompileError> {
        let token = self.peek().clone();

        match token.kind {
            TokenKind::Ident(name) => {
                self.advance();
                Ok(name)
            }
            TokenKind::Str(text) => {
                self.advance();
                Ok(text)
            }
            TokenKind::Pipe => {
                self.advance();
                let mut words: Vec<String> = Vec::new();

                loop {
                    let token = self.peek().clone();
                    match token.kind {
                        TokenKind::Ident(word) => {
                            self.advance();
                            words.push(word);
                        }
                        TokenKind::Operator(spelling) => {
                            // Inside `|...|` a word that happens to name an
                            // operator is just part of the key.
                            self.advance();
                            words.push(spelling);
                        }
                        TokenKind::Pipe => {
                            self.advance();
                            return Ok(words.join(" "));
                        }
                        _ => {
                            return Err(CompileError::new(
                                CompileErrorKind::UnexpectedToken {
                                    found: token.kind.describe(),
                                    expected: "a word or `|` inside a quoted key",
                                },
                                token.span,
                            ))
                        }
                    }
                }
            }
            _ => Err(CompileError::new(
                CompileErrorKind::UnexpectedToken {
                    found: token.kind.describe(),
                    expected: "an object key",
                },
                token.span,
            )),
        }
    }

    /// Consumes the next token if it matches, or reports what was expected.
    fn expect(
        &mut self,
        matches_kind: impl Fn(&TokenKind) -> bool,
        expected: &'static str,
    ) -> Result<Span, CompileError> {
        let token = self.peek().clone();

        if matches_kind(&token.kind) {
            self.advance();
            return Ok(token.span);
        }

        Err(CompileError::new(
            if token.kind.is_eof() {
                CompileErrorKind::UnexpectedEof { expected }
            } else {
                CompileErrorKind::UnexpectedToken {
                    found: token.kind.describe(),
                    expected,
                }
            },
            token.span,
        ))
    }

    fn enter(&mut self) -> Result<(), CompileError> {
        self.depth += 1;

        if self.depth > self.max_depth {
            return Err(CompileError::new(
                CompileErrorKind::TooDeep {
                    limit: self.max_depth,
                },
                self.peek().span,
            ));
        }

        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    /// The current token. Always valid: the stream ends with `Eof`, and the
    /// parser never advances past it.
    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn advance(&mut self) {
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
    }
}

/// Parses `tokens` into an expression.
pub fn parse(registry: &FunctionRegistry, tokens: &[Token]) -> Result<Expr, CompileError> {
    Parser::new(registry, tokens).parse()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;

    /// Parses `src` and renders the tree in prefix form, which makes grouping
    /// easy to assert on.
    fn shape(src: &str) -> Result<String, CompileError> {
        let registry = FunctionRegistry::new();
        let tokens = tokenize(&registry, src)?;
        Ok(render(&Parser::new(&registry, &tokens).parse()?))
    }

    fn render(expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Number(n) => crate::value::Value::Number(*n).display(),
            ExprKind::Str(s) => format!("\"{s}\""),
            ExprKind::Bool(b) => b.to_string(),
            ExprKind::Null => "NULL".to_string(),
            ExprKind::Ident(name) | ExprKind::Input { name, .. } => name.clone(),
            ExprKind::Array(items) => {
                format!("[{}]", items.iter().map(render).collect::<Vec<_>>().join(" "))
            }
            ExprKind::Object(fields) => format!(
                "{{{}}}",
                fields
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", render(v)))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            ExprKind::Field { object, field } => format!("(. {} {field})", render(object)),
            ExprKind::Call { name, args, .. } => {
                if args.is_empty() {
                    format!("({name})")
                } else {
                    format!(
                        "({name} {})",
                        args.iter().map(render).collect::<Vec<_>>().join(" ")
                    )
                }
            }
            ExprKind::Alias { name, value } => format!("(as {name} {})", render(value)),
            ExprKind::Sequence(steps) => format!(
                "(seq {})",
                steps.iter().map(render).collect::<Vec<_>>().join(" ")
            ),
        }
    }

    #[test]
    fn arithmetic_follows_the_usual_precedence() {
        assert_eq!(shape("2 + 3 * 4").unwrap(), "(ADD 2 (MUL 3 4))");
        assert_eq!(shape("2 * 3 + 4").unwrap(), "(ADD (MUL 2 3) 4)");
        assert_eq!(shape("(2 + 3) * 4").unwrap(), "(MUL (ADD 2 3) 4)");
    }

    #[test]
    fn subtraction_groups_to_the_left() {
        assert_eq!(shape("10 - 4 - 3").unwrap(), "(SUB (SUB 10 4) 3)");
    }

    /// `2 ^ 3 ^ 2` is `2 ^ (3 ^ 2)` = 512, not `(2 ^ 3) ^ 2` = 64.
    #[test]
    fn exponentiation_groups_to_the_right() {
        assert_eq!(shape("2 ^ 3 ^ 2").unwrap(), "(POW 2 (POW 3 2))");
    }

    /// `-2 ^ 2` is `-(2 ^ 2)` = -4, matching ordinary mathematical notation.
    #[test]
    fn negation_binds_looser_than_exponentiation() {
        assert_eq!(shape("-2 ^ 2").unwrap(), "(NEG (POW 2 2))");
        assert_eq!(shape("2 ^ -3").unwrap(), "(POW 2 (NEG 3))");
    }

    #[test]
    fn unary_minus_and_binary_minus_are_told_apart_by_position() {
        assert_eq!(shape("-5 + 3").unwrap(), "(ADD (NEG 5) 3)");
        assert_eq!(shape("5 - 3").unwrap(), "(SUB 5 3)");
        assert_eq!(shape("5 - -3").unwrap(), "(SUB 5 (NEG 3))");
    }

    /// The grouping that used to be wrong: `AND` shared a level with the
    /// comparisons, so the tree came out as `((age LT 18) AND age) LT 30`.
    #[test]
    fn and_groups_looser_than_the_comparisons_around_it() {
        assert_eq!(
            shape("age LT 18 AND age LT 30").unwrap(),
            "(AND (LT age 18) (LT age 30))"
        );
    }

    #[test]
    fn or_groups_looser_than_and() {
        assert_eq!(shape("a OR b AND c").unwrap(), "(OR a (AND b c))");
        assert_eq!(shape("a AND b OR c").unwrap(), "(OR (AND a b) c)");
    }

    /// `NOT` negates the comparison, not its left operand.
    #[test]
    fn not_takes_the_whole_comparison() {
        assert_eq!(shape("NOT age GT 18").unwrap(), "(NOT (GT age 18))");
        assert_eq!(shape("NOT a AND b").unwrap(), "(AND (NOT a) b)");
    }

    #[test]
    fn multi_word_operators_reach_the_tree_under_one_name() {
        assert_eq!(
            shape("username IS NOT EQUAL STR(admin)").unwrap(),
            "(NEQ username \"admin\")"
        );
        assert_eq!(shape("age IS LESS THAN 30").unwrap(), "(LT age 30)");
    }

    /// Negated comparisons become the operator they are equivalent to, so the
    /// evaluator never meets a name it does not implement.
    #[test]
    fn negated_comparisons_normalise_to_their_opposites() {
        assert_eq!(shape("price NOT LT 100").unwrap(), "(GTE price 100)");
        assert_eq!(shape("price NOT GT 100").unwrap(), "(LTE price 100)");
    }

    #[test]
    fn postfix_operators_attach_to_the_value_before_them() {
        assert_eq!(shape("email NOT EMPTY").unwrap(), "(NOT_EMPTY email)");
        assert_eq!(
            shape("email NOT EMPTY AND age GT 18").unwrap(),
            "(AND (NOT_EMPTY email) (GT age 18))"
        );
        assert_eq!(shape("email IS NOT NULL").unwrap(), "(IS_NOT_NULL email)");
    }

    /// A postfix operator written where an expression starts gets a message
    /// saying where it belongs.
    #[test]
    fn a_postfix_operator_at_the_start_explains_itself() {
        let err = shape("NOT EMPTY email").expect_err("`NOT EMPTY` follows its value");
        assert!(err.to_string().contains("written after a value"));
    }

    #[test]
    fn chained_comparisons_are_rejected() {
        let err = shape("a GT b GT c").expect_err("a chained comparison has no single reading");
        assert!(matches!(err.kind, CompileErrorKind::NonAssociative { .. }));

        // Parenthesised, the author has said which one they mean.
        assert!(shape("(a GT b) EQ c").is_ok());
    }

    /// Leftover tokens are an error, not a quiet truncation.
    #[test]
    fn trailing_tokens_are_reported() {
        let err = shape("age GT 18 garbage").expect_err("`garbage` is not part of the expression");
        assert!(matches!(err.kind, CompileErrorKind::TrailingTokens { .. }));

        let err = shape("age GT 18 age LT 5").expect_err("two expressions need a `;`");
        assert!(matches!(err.kind, CompileErrorKind::TrailingTokens { .. }));
    }

    /// Each of these killed the previous parser outright.
    #[test]
    fn malformed_input_produces_diagnostics_rather_than_panics() {
        for src in ["", "age GT", "(age GT 18", ")", "NOT", "a AND", "[1, 2", "{k: }"] {
            let err = shape(src).expect_err("`{src}` should not parse");
            assert!(
                !matches!(err.kind, CompileErrorKind::TooDeep { .. }),
                "`{src}` failed for the wrong reason"
            );
        }
    }

    #[test]
    fn empty_input_says_so() {
        let err = shape("").expect_err("nothing to parse");
        assert_eq!(
            err.kind,
            CompileErrorKind::UnexpectedEof {
                expected: "an expression"
            }
        );
    }

    /// Around six hundred nested parentheses used to overflow the stack and
    /// abort the process.
    #[test]
    fn deep_nesting_is_reported_instead_of_overflowing_the_stack() {
        let deep = format!("{}1{}", "(".repeat(5_000), ")".repeat(5_000));
        let err = shape(&deep).expect_err("5000 levels is past the limit");

        assert!(matches!(err.kind, CompileErrorKind::TooDeep { .. }));
    }

    #[test]
    fn nesting_within_the_limit_still_parses() {
        let ok = format!("{}1{}", "(".repeat(20), ")".repeat(20));
        assert_eq!(shape(&ok).unwrap(), "1");
    }

    #[test]
    fn parses_collections_and_field_access() {
        assert_eq!(shape("[1, 2, 3]").unwrap(), "[1 2 3]");
        assert_eq!(shape("[]").unwrap(), "[]");
        assert_eq!(shape("{name: STR(a)}").unwrap(), "{name: \"a\"}");
        assert_eq!(shape("user.name").unwrap(), "(. user name)");
        assert_eq!(shape("items.0").unwrap(), "(. items 0)");
        assert_eq!(shape("a.b.c").unwrap(), "(. (. a b) c)");
    }

    #[test]
    fn object_keys_may_contain_spaces() {
        assert_eq!(shape("{|first name|: 1}").unwrap(), "{first name: 1}");
    }

    #[test]
    fn parses_calls_and_of() {
        assert_eq!(shape("LEN(name)").unwrap(), "(LEN name)");
        assert_eq!(shape("MIN(1, 2, 3)").unwrap(), "(MIN 1 2 3)");

        // `OF` supplies the owner as the first argument.
        assert_eq!(shape("NTH(2) OF items").unwrap(), "(NTH items 2)");
        assert_eq!(shape("NTH(items, 2)").unwrap(), "(NTH items 2)");
    }

    #[test]
    fn of_needs_a_call_in_front_of_it() {
        let err = shape("items OF other").expect_err("`OF` applies a call");
        assert!(err.to_string().contains("a call before `OF`"));
    }

    #[test]
    fn an_unregistered_name_used_as_a_call_says_which_function_is_missing() {
        let err = shape("FOO(1)").expect_err("`FOO` is not registered");
        assert!(matches!(err.kind, CompileErrorKind::UnknownFunction { .. }));
    }

    #[test]
    fn a_near_miss_call_suggests_the_real_name() {
        let err = shape("LEM(name)").expect_err("`LEM` is not registered");
        assert_eq!(
            err.kind,
            CompileErrorKind::UnknownFunction {
                name: "LEM".to_string(),
                suggestion: Some("LEN".to_string()),
            }
        );
    }

    #[test]
    fn parses_literals() {
        assert_eq!(shape("TRUE").unwrap(), "true");
        assert_eq!(shape("FALSE").unwrap(), "false");
        assert_eq!(shape("NULL").unwrap(), "NULL");
        assert_eq!(shape("STR(hello)").unwrap(), "\"hello\"");
    }

    #[test]
    fn parses_aliases_and_sequences() {
        assert_eq!(shape("5 AS x; x GT 3").unwrap(), "(seq (as x 5) (GT x 3))");
        assert_eq!(shape("(1; 2)").unwrap(), "(seq 1 2)");
    }

    #[test]
    fn an_alias_needs_a_name_after_it() {
        let err = shape("5 AS 3").expect_err("a number is not a name");
        assert!(err.to_string().contains("a name after `AS`"));
    }

    #[test]
    fn spans_cover_the_whole_expression_they_describe() {
        let registry = FunctionRegistry::new();
        let src = "age GT 18";
        let tokens = tokenize(&registry, src).unwrap();
        let expr = Parser::new(&registry, &tokens).parse().unwrap();

        assert_eq!(expr.span.snippet(src), "age GT 18");

        let ExprKind::Call { args, .. } = &expr.kind else {
            panic!("expected a call");
        };
        assert_eq!(args[0].span.snippet(src), "age");
        assert_eq!(args[1].span.snippet(src), "18");
    }
}
