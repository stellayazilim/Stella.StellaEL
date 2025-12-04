use crate::ast::Expr;
use crate::value::{Value, Context};

/// Evaluates a parsed expression (`Expr`) in the context of a variable map.
///
/// # Pipeline
/// ```text
/// &str → Lexer → Parser → Expr → evaluate()
/// ```
///
/// This evaluator:
/// - performs arithmetic (+, -, *, /, %, ^)
/// - handles comparisons (EQ, GT, NOT EQ, IS NOT EQUAL, etc.)
/// - evaluates boolean logic (AND, OR)
/// - resolves identifiers through the context map
/// - supports unary operators (NOT, -, +, NOT EMPTY)
///
/// Unknown variables resolve to `Value::Null`.
pub fn evaluate(expr: &Expr, ctx: &Context) -> Value {
    match expr {
        Expr::LiteralNumber(n) => Value::Number(*n),
        Expr::LiteralString(s) => Value::Str(s.clone()),

        // Lookup identifier from context, default to Null.
        Expr::Ident(name) => ctx.get(name).cloned().unwrap_or(Value::Null),

        // Unary expression: NOT x, -x, NOT EMPTY x
        Expr::UnaryOp { op, expr } => {
            let v = evaluate(expr, ctx); // evaluate operand
            eval_unary(op, v)
        }

        // Binary expression: left OP right
        Expr::BinaryOp { left, op, right } => {
            let l = evaluate(left, ctx);   // evaluate left
            let r = evaluate(right, ctx);  // evaluate right
            eval_binary(op, l, r)
        }
    }
}

// region: unary operator evaluation

/// Evaluates unary operators.
/// Supports:
/// - `NOT`
/// - `NOT EMPTY`
/// - unary `+`
/// - unary `-`
fn eval_unary(op: &str, v: Value) -> Value {
    match op {
        // boolean NOT
        "NOT" => Value::Bool(!v.bool()),

        // unary minus: -(number)
        "-" => match v {
            Value::Number(n) => Value::Number(-n),
            _ => panic!("Unary - requires number, got {:?}", v),
        },

        // unary plus: +(number)
        "+" => match v {
            Value::Number(n) => Value::Number(n),
            _ => panic!("Unary + requires number, got {:?}", v),
        },

        // NOT EMPTY string?   → true/false
        "NOT EMPTY" => match v {
            Value::Str(s) => Value::Bool(!s.is_empty()),
            _ => panic!("NOT EMPTY requires string, got {:?}", v),
        },

        _ => panic!("Unknown unary operator {}", op),
    }
}

// endregion

// region: binary operator evaluation

/// Evaluates binary operators.
///
/// Groups:
/// - Arithmetic: `+ - * / % ^`
/// - Comparisons: `GT LT GTE LTE`
/// - Equality: `EQ NEQ NOT EQ IS EQUAL IS NOT EQUAL`
/// - Logical: `AND OR`
fn eval_binary(op: &str, l: Value, r: Value) -> Value {
    match op {
        // Arithmetic
        "+" => Value::Number(l.num() + r.num()),
        "-" => Value::Number(l.num() - r.num()),
        "*" => Value::Number(l.num() * r.num()),
        "/" => Value::Number(l.num() / r.num()),
        "%" => Value::Number(l.num() % r.num()),
        "^" => Value::Number(l.num().powf(r.num())),

        // Comparisons
        "GT"  => Value::Bool(l.num() >  r.num()),
        "LT"  => Value::Bool(l.num() <  r.num()),
        "GTE" => Value::Bool(l.num() >= r.num()),
        "LTE" => Value::Bool(l.num() <= r.num()),

        // Equality
        "EQ" | "IS EQUAL" => Value::Bool(l.equals(&r)),
        "NEQ" | "NOT EQ" | "IS NOT EQUAL" => Value::Bool(!l.equals(&r)),

        // Logical
        "AND" => Value::Bool(l.bool() && r.bool()),
        "OR"  => Value::Bool(l.bool() || r.bool()),

        _ => panic!("Unknown binary operator '{}'", op),
    }
}

// endregion



#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use super::*;
    use super::super::{ lexer::Lexer, parser::Parser };

    /// Helper: full pipeline evaluation
    /// `&str → Lexer → Parser → Expr → evaluate()`
    fn eval(input: &str, ctx: Context) -> Value {
        let tokens = Lexer::new(input).tokenize();
        let mut parser = Parser::new(tokens);
        let expr = parser.parse_expression().unwrap();
        evaluate(&expr, &ctx)
    }

    // region: math evaluation tests

    /// Ensures mathematical precedence rules are respected by evaluator.
    ///
    /// Pipeline:
    /// `2 + 3 * 4`
    /// → 2 + (3 * 4)
    /// → 14
    #[test]
    fn test_math_eval() {
        // Arrange
        let ctx = Context::new();

        // Act
        let result = eval("2 + 3 * 4", ctx);

        // Assert
        assert!(matches!(result, Value::Number(n) if n == 14.0));
    }

    // endregion

    // region: comparison evaluation tests

    /// Ensures comparison operators work correctly.
    ///
    /// Context:
    /// `age = 25`
    /// Expression:
    /// `age GT 18`
    #[test]
    fn test_comparison_eval() {
        // Arrange
        let mut ctx = Context::new();
        ctx.insert("age".into(), Value::Number(25.0));

        // Act
        let result = eval("age GT 18", ctx);

        // Assert
        assert!(matches!(result, Value::Bool(true)));
    }

    // endregion

    // region: multi-word operator evaluation tests

    /// Tests multi-word comparison:
    /// `IS NOT EQUAL`
    ///
    /// username = "alex"
    /// username IS NOT EQUAL STR(kerim)
    /// → true
    #[test]
    fn test_multiword_eval() {
        // Arrange
        let mut ctx = Context::new();
        ctx.insert("username".into(), Value::Str("alex".into()));

        // Act
        let result = eval("username IS NOT EQUAL STR(kerim)", ctx);

        // Assert
        assert!(matches!(result, Value::Bool(true)));
    }

    // endregion

    // region: logical evaluation tests

    /// Tests logical AND with an expression chain.
    ///
    /// Context:
    ///   age = 20
    ///   is_admin = true
    ///
    /// Expression:
    ///   is_admin AND age GT 18
    #[test]
    fn test_logical_and() {
        // Arrange
        let mut ctx = Context::new();
        ctx.insert("age".into(), Value::Number(20.0));
        ctx.insert("is_admin".into(), Value::Bool(true));

        // Act
        let result = eval("is_admin AND age GT 18", ctx);

        // Assert
        assert!(matches!(result, Value::Bool(true)));
    }

    // endregion
}
