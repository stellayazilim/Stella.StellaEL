//! Computing at compile time what does not depend on the inputs.
//!
//! The evaluator reads nothing but its inputs and has no side effects, so any
//! subtree that mentions no name is a pure function of literals and can simply
//! be worked out while compiling:
//!
//! ```text
//!   age GT 60 * 60          →  age GT 3600
//!   LEN(STR(admin)) GT 3    →  TRUE
//!   NOT FALSE AND active    →  active
//! ```
//!
//! The tree gets smaller, which makes it cheaper to store and cheaper to walk.
//!
//! # Nothing may change meaning
//!
//! Folding is only worth having if a folded program answers exactly what the
//! original would, including when the original fails. Two rules keep that true.
//!
//! **A fold that fails is abandoned.** `10 / 0` could be reported while
//! compiling, but a policy is allowed to contain an expression that never runs
//! — `is_admin OR 10 / 0 GT 1` is fine for an administrator. When evaluating a
//! subtree returns an error, the subtree is left exactly as it was and the
//! error happens at runtime, if it happens at all.
//!
//! **Only a constant on the *left* collapses a logical operator.** `FALSE AND x`
//! becomes `FALSE` because the runtime would not evaluate `x` either. But
//! `x AND FALSE` stays: at runtime `x` is evaluated first, and if reading it
//! fails, that failure is the answer. Folding it away would hide the error.

use crate::ast::{Expr, ExprKind};
use crate::eval::evaluate;
use crate::function::FunctionRegistry;
use crate::types::Schema;
use crate::value::{Inputs, Value};

/// Replaces every input-independent subtree of `expr` with its value.
pub fn fold(expr: &Expr, registry: &FunctionRegistry) -> Expr {
    Folder { registry }.fold(expr).0
}

struct Folder<'a> {
    registry: &'a FunctionRegistry,
}

impl<'a> Folder<'a> {
    /// Folds `expr`, also reporting its value when that is known.
    ///
    /// The value is carried alongside the expression so a parent can fold
    /// without re-evaluating what its children already worked out. It is known
    /// for collections of constants too, even though a collection has no
    /// literal spelling to collapse into.
    fn fold(&self, expr: &Expr) -> (Expr, Option<Value>) {
        let span = expr.span;

        match &expr.kind {
            ExprKind::Number(n) => (expr.clone(), Some(Value::Number(*n))),
            ExprKind::Str(s) => (expr.clone(), Some(Value::Str(s.clone()))),
            ExprKind::Bool(b) => (expr.clone(), Some(Value::Bool(*b))),
            ExprKind::Null => (expr.clone(), Some(Value::Null)),

            // A name is the one thing that is never known yet.
            ExprKind::Ident(_) | ExprKind::Input { .. } => (expr.clone(), None),

            ExprKind::Array(items) => {
                let (folded, values) = self.fold_all(items);

                let value = values.map(|items| Value::Array(items.into()));
                (Expr::new(ExprKind::Array(folded), span), value)
            }

            ExprKind::Object(entries) => {
                let mut folded = Vec::with_capacity(entries.len());
                let mut values = Some(std::collections::BTreeMap::new());

                for (key, value) in entries {
                    let (expr, known) = self.fold(value);

                    match (&mut values, known) {
                        (Some(map), Some(value)) => {
                            map.insert(key.clone(), value);
                        }
                        _ => values = None,
                    }

                    folded.push((key.clone(), expr));
                }

                let value = values.map(Value::object);
                (Expr::new(ExprKind::Object(folded), span), value)
            }

            ExprKind::Field { object, field } => {
                let (object, _) = self.fold(object);

                let folded = Expr::new(
                    ExprKind::Field {
                        object: Box::new(object),
                        field: field.clone(),
                    },
                    span,
                );

                self.settle(folded)
            }

            ExprKind::Call { name, spelling, args } => {
                // `AND` and `OR` first: a decided left operand can remove the
                // right one entirely, including subtrees that would not fold.
                if let Some(collapsed) = self.fold_logical(name, args, span) {
                    return collapsed;
                }

                let (folded, _) = self.fold_all(args);

                let call = Expr::new(
                    ExprKind::Call {
                        name,
                        spelling: spelling.clone(),
                        args: folded,
                    },
                    span,
                );

                self.settle(call)
            }

            // A binding and the steps around it stay; what they hold may still
            // fold, but the shape has to survive for the name to mean anything.
            ExprKind::Alias { name, value } => {
                let (value, _) = self.fold(value);

                let folded = Expr::new(
                    ExprKind::Alias {
                        name: name.clone(),
                        value: Box::new(value),
                    },
                    span,
                );

                (folded, None)
            }

            ExprKind::Sequence(steps) => {
                let folded: Vec<Expr> = steps.iter().map(|step| self.fold(step).0).collect();
                (Expr::new(ExprKind::Sequence(folded), span), None)
            }
        }
    }

    fn fold_all(&self, items: &[Expr]) -> (Vec<Expr>, Option<Vec<Value>>) {
        let mut folded = Vec::with_capacity(items.len());
        let mut values = Some(Vec::with_capacity(items.len()));

        for item in items {
            let (expr, known) = self.fold(item);

            match (&mut values, known) {
                (Some(list), Some(value)) => list.push(value),
                _ => values = None,
            }

            folded.push(expr);
        }

        (folded, values)
    }

    /// `TRUE AND x` is `x`; `FALSE AND x` is `FALSE`. Mirrored for `OR`.
    ///
    /// Only a constant on the left decides anything, because the right operand
    /// is exactly what the runtime would skip.
    fn fold_logical(
        &self,
        name: &str,
        args: &[Expr],
        span: crate::error::Span,
    ) -> Option<(Expr, Option<Value>)> {
        if !matches!(name, "AND" | "OR") || args.len() != 2 {
            return None;
        }

        let (left, value) = self.fold(&args[0]);
        let Some(Value::Bool(decided)) = value else {
            // Fold the right side anyway, and rebuild.
            let (right, _) = self.fold(&args[1]);
            return Some((
                Expr::new(
                    ExprKind::Call {
                        name: if name == "AND" { "AND" } else { "OR" },
                        spelling: name.to_string(),
                        args: vec![left, right],
                    },
                    span,
                ),
                None,
            ));
        };

        let short_circuits = (name == "AND" && !decided) || (name == "OR" && decided);

        if short_circuits {
            // The right operand is unreachable, so it goes away with it.
            return Some((
                Expr::new(ExprKind::Bool(decided), span),
                Some(Value::Bool(decided)),
            ));
        }

        // The left operand decides nothing, so the answer is the right one.
        Some(self.fold(&args[1]))
    }

    /// Evaluates a subtree that mentions no name, keeping it unchanged if that
    /// fails or produces something without a literal spelling.
    fn settle(&self, expr: Expr) -> (Expr, Option<Value>) {
        if mentions_a_name(&expr) {
            return (expr, None);
        }

        let Ok(value) = evaluate(&expr, &Schema::new(), self.registry, &Inputs::new()) else {
            // `10 / 0` and friends: leave them to fail at runtime, if reached.
            return (expr, None);
        };

        let span = expr.span;
        let literal = match &value {
            Value::Number(n) => ExprKind::Number(*n),
            Value::Str(s) => ExprKind::Str(s.clone()),
            Value::Bool(b) => ExprKind::Bool(*b),
            Value::Null => ExprKind::Null,

            // A collection has no literal form to collapse into, so the node
            // stays — but its value is known, which is what lets `LEN([1,2,3])`
            // fold one level up.
            Value::Array(_) | Value::Object(_) => return (expr, Some(value)),
        };

        (Expr::new(literal, span), Some(value))
    }
}

/// Whether any part of `expr` reads a name, which is what makes it depend on
/// the inputs.
fn mentions_a_name(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Ident(_)
        | ExprKind::Input { .. }
        | ExprKind::Alias { .. }
        | ExprKind::Sequence(_) => true,
        _ => expr.children().any(mentions_a_name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Base;
    use crate::{Engine, Schema};

    fn schema() -> Schema {
        Schema::new()
            .required("age", Base::Number)
            .required("active", Base::Bool)
            .required("name", Base::String)
            .required("roles", Base::Array)
    }

    /// Compiles and renders the folded tree in prefix form.
    fn shape(source: &str) -> String {
        let program = Engine::new()
            .compile(source, schema())
            .unwrap_or_else(|e| panic!("`{source}` should compile: {e}"));

        render(program.expr())
    }

    fn render(expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Number(n) => Value::Number(*n).display(),
            ExprKind::Str(s) => format!("\"{s}\""),
            ExprKind::Bool(b) => b.to_string(),
            ExprKind::Null => "NULL".to_string(),
            ExprKind::Ident(name) | ExprKind::Input { name, .. } => name.clone(),
            ExprKind::Array(items) => format!(
                "[{}]",
                items.iter().map(render).collect::<Vec<_>>().join(" ")
            ),
            ExprKind::Object(fields) => format!(
                "{{{}}}",
                fields
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", render(v)))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            ExprKind::Field { object, field } => format!("(. {} {field})", render(object)),
            ExprKind::Call { name, args, .. } => format!(
                "({name} {})",
                args.iter().map(render).collect::<Vec<_>>().join(" ")
            ),
            ExprKind::Alias { name, value } => format!("(as {name} {})", render(value)),
            ExprKind::Sequence(steps) => format!(
                "(seq {})",
                steps.iter().map(render).collect::<Vec<_>>().join(" ")
            ),
        }
    }

    #[test]
    fn arithmetic_between_literals_is_worked_out_while_compiling() {
        assert_eq!(shape("2 + 3 * 4 GT age"), "(GT 14 age)");
        assert_eq!(shape("age GT 60 * 60"), "(GT age 3600)");
        assert_eq!(shape("age GT -(2 ^ 3)"), "(GT age -8)");
    }

    #[test]
    fn comparisons_between_literals_collapse_to_a_boolean() {
        assert_eq!(shape("2 GT 1"), "true");
        assert_eq!(shape("STR(a) IS EQUAL STR(b)"), "false");
        assert_eq!(shape("LEN(STR(admin)) GT 3"), "true");
    }

    #[test]
    fn calls_on_literals_fold() {
        assert_eq!(shape("UPPER(STR(abc)) IS EQUAL name"), "(EQ \"ABC\" name)");
        assert_eq!(shape("MIN(3, 1, 2) LT age"), "(LT 1 age)");
        assert_eq!(shape("LEN([1, 2, 3]) LT age"), "(LT 3 age)");
    }

    #[test]
    fn a_decided_left_operand_removes_the_right_one() {
        assert_eq!(shape("FALSE AND active"), "false");
        assert_eq!(shape("TRUE OR active"), "true");
        assert_eq!(shape("TRUE AND active"), "active");
        assert_eq!(shape("FALSE OR active"), "active");
    }

    /// The right operand of a logical operator cannot decide it, because the
    /// left one is evaluated first and may fail.
    #[test]
    fn a_constant_on_the_right_does_not_collapse_anything() {
        assert_eq!(shape("active AND FALSE"), "(AND active false)");
        assert_eq!(shape("active OR TRUE"), "(OR active true)");
    }

    /// Folding is worth nothing if it changes what an expression means, and the
    /// clearest case is an expression that fails.
    #[test]
    fn a_fold_that_fails_leaves_the_expression_alone() {
        assert_eq!(shape("10 / 0 GT age"), "(GT (DIV 10 0) age)");
        assert_eq!(shape("age GT 10 ^ 400"), "(GT age (POW 10 400))");
    }

    /// And an unreachable failure stays unreachable — it is removed with the
    /// branch that would have skipped it.
    #[test]
    fn an_unreachable_failure_is_removed_with_its_branch() {
        assert_eq!(shape("FALSE AND 10 / 0 GT 1"), "false");
    }

    #[test]
    fn names_are_never_folded_away() {
        assert_eq!(shape("age GT 18"), "(GT age 18)");
        assert_eq!(shape("age AS a; a GT 18"), "(seq (as a age) (GT a 18))");
    }

    /// A binding has to survive even when its value is constant, or the name
    /// would refer to nothing.
    #[test]
    fn a_constant_binding_keeps_its_shape() {
        assert_eq!(shape("2 + 3 AS x; x GT age"), "(seq (as x 5) (GT x age))");
    }

    #[test]
    fn nested_folding_reaches_all_the_way_down() {
        assert_eq!(shape("((2 + 3) * (4 - 1)) GT age"), "(GT 15 age)");
        assert_eq!(shape("NOT (2 GT 1) OR active"), "active");
    }

    /// Whatever the tree becomes, it has to answer the same thing.
    #[test]
    fn folding_never_changes_an_answer() {
        use crate::{Inputs, Value};

        let folding = Engine::new();
        let plain = Engine::new().without_folding();

        let inputs = Inputs::new()
            .with("age", Value::Number(25.0))
            .with("active", Value::Bool(true))
            .with("name", Value::str("kerim"))
            .with("roles", Value::array(vec![Value::str("editor")]));

        for source in [
            "age GT 2 * 9",
            "TRUE AND age GT 18",
            "FALSE AND age GT 18",
            "TRUE OR age GT 99",
            "FALSE OR age GT 99",
            "active AND FALSE",
            "LEN(STR(admin)) GT 3 AND active",
            "NOT (2 GT 1) OR active",
            "MIN(3, 1, 2) LT age",
            "10 / 0 GT age",
            "2 + 3 AS x; x GT age",
        ] {
            let folded = folding.compile(source, schema()).unwrap();
            let unfolded = plain.compile(source, schema()).unwrap();

            assert_eq!(
                format!("{:?}", folded.evaluate(&inputs)),
                format!("{:?}", unfolded.evaluate(&inputs)),
                "`{source}` answers differently once folded"
            );
        }
    }

    #[test]
    fn folding_shrinks_the_tree() {
        let folding = Engine::new();
        let plain = Engine::new().without_folding();

        let source = "age GT 2 * 3 * 4 AND LEN(STR(admin)) GT 3";

        let folded = folding.compile(source, schema()).unwrap();
        let unfolded = plain.compile(source, schema()).unwrap();

        assert!(
            folded.node_count() < unfolded.node_count(),
            "{} nodes folded against {} unfolded",
            folded.node_count(),
            unfolded.node_count()
        );
    }

    /// Folding runs after checking, so a type error is still reported against
    /// the text the author wrote.
    #[test]
    fn a_type_error_is_still_reported_before_anything_is_folded() {
        let source = "name GT 2 * 9";
        let err = Engine::new()
            .compile(source, schema())
            .expect_err("a string does not order against a number");

        assert!(err.to_string().contains("Number"));
    }
}
