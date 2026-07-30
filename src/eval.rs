//! Evaluating a checked expression against supplied inputs.
//!
//! The evaluator is a pure function of the expression and the inputs. It reads
//! nothing else, writes nothing back, and holds no state between calls — which
//! is what lets a compiled program be cached and reused, and what makes a
//! decision reproducible from its inputs alone.
//!
//! Aliases bind into a scope the evaluator owns and discards when it returns.
//! They used to be written into the caller's map, so a value bound by one
//! evaluation was still visible to the next.
//!
//! `AND` and `OR` evaluate their right operand only when the left has not
//! already decided the answer. Beyond avoiding wasted work, this is what makes
//! `is_admin AND (LEN(department) GT 0)` safe to write when `department` is
//! only ever supplied for administrators.

use std::collections::BTreeMap;

use crate::ast::{Expr, ExprKind};
use crate::error::{EvalError, EvalErrorKind, Span};
use crate::function::{Body, FunctionRegistry};
use crate::types::{Base, Schema};
use crate::value::{mismatch, Bindings, Inputs, Row, Value};

/// How deeply evaluation may recurse.
///
/// The parser already caps how deeply an expression can nest, so this is a
/// backstop for trees built directly rather than parsed.
pub const DEFAULT_MAX_DEPTH: usize = 128;

/// Evaluates an expression against one set of inputs.
pub struct Evaluator<'a> {
    schema: &'a Schema,
    registry: &'a FunctionRegistry,
    bindings: Bindings<'a>,

    /// Names bound by `AS`, innermost scope last.
    scopes: Vec<BTreeMap<String, Value>>,

    depth: usize,
    max_depth: usize,
}

impl<'a> Evaluator<'a> {
    pub fn new(schema: &'a Schema, registry: &'a FunctionRegistry, inputs: &'a Inputs) -> Self {
        Self::over(schema, registry, Bindings::Named(inputs))
    }

    /// An evaluator over values supplied in either form.
    pub fn over(
        schema: &'a Schema,
        registry: &'a FunctionRegistry,
        bindings: Bindings<'a>,
    ) -> Self {
        Self {
            schema,
            registry,
            bindings,
            scopes: Vec::new(),
            depth: 0,
            max_depth: DEFAULT_MAX_DEPTH,
        }
    }

    pub fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Evaluates `expr`, yielding its value.
    pub fn eval(&mut self, expr: &Expr) -> Result<Value, EvalError> {
        self.depth += 1;
        if self.depth > self.max_depth {
            self.depth -= 1;
            return Err(EvalError::new(
                EvalErrorKind::TooDeep {
                    limit: self.max_depth,
                },
                expr.span,
            ));
        }

        let result = self.eval_inner(expr);
        self.depth -= 1;
        result
    }

    fn eval_inner(&mut self, expr: &Expr) -> Result<Value, EvalError> {
        match &expr.kind {
            ExprKind::Number(n) => Ok(Value::Number(*n)),
            ExprKind::Str(s) => Ok(Value::Str(s.clone())),
            ExprKind::Bool(b) => Ok(Value::Bool(*b)),
            ExprKind::Null => Ok(Value::Null),

            ExprKind::Ident(name) => self.read(name, None, expr.span),
            ExprKind::Input { name, slot } => self.read(name, Some(*slot), expr.span),

            ExprKind::Array(items) => {
                let mut values = Vec::with_capacity(items.len());
                for item in items {
                    values.push(self.eval(item)?);
                }
                Ok(Value::Array(values.into()))
            }

            ExprKind::Object(fields) => {
                let mut map = BTreeMap::new();
                for (key, value) in fields {
                    let evaluated = self.eval(value)?;
                    map.insert(key.clone(), evaluated);
                }
                Ok(Value::object(map))
            }

            ExprKind::Field { object, field } => {
                let owner = self.eval(object)?;
                select(&owner, field).map_err(|kind| EvalError::new(kind, expr.span))
            }

            ExprKind::Call { name, args, .. } => self.eval_call(name, args, expr.span),

            ExprKind::Alias { name, value } => {
                let evaluated = self.eval(value)?;

                if let Some(scope) = self.scopes.last_mut() {
                    scope.insert(name.clone(), evaluated.clone());
                }

                Ok(evaluated)
            }

            ExprKind::Sequence(steps) => {
                self.scopes.push(BTreeMap::new());

                let mut last = Value::Null;
                for step in steps {
                    match self.eval(step) {
                        Ok(value) => last = value,
                        Err(error) => {
                            self.scopes.pop();
                            return Err(error);
                        }
                    }
                }

                self.scopes.pop();
                Ok(last)
            }
        }
    }

    /// Looks a name up among the aliases in scope, then among the inputs.
    ///
    /// A declared name that was not supplied is an error unless the schema
    /// marks it optional, in which case it is absent rather than missing.
    fn read(&self, name: &str, slot: Option<u32>, span: Span) -> Result<Value, EvalError> {
        // An alias shadows nothing — the checker refuses a name that is both —
        // so a resolved slot means this cannot be one, and the scope walk is
        // skipped entirely.
        if slot.is_none() {
            for scope in self.scopes.iter().rev() {
                if let Some(value) = scope.get(name) {
                    return Ok(value.clone());
                }
            }
        }

        let declared = self.schema.lookup(name);

        match self.bindings.read(slot, name) {
            Some(Value::Null) | None => match declared {
                Some(ty) if ty.nullable => Ok(Value::Null),
                _ => Err(EvalError::new(
                    EvalErrorKind::MissingInput {
                        name: name.to_string(),
                    },
                    span,
                )),
            },

            Some(value) => {
                // The host supplying a different type than it declared is a
                // caller error, and one worth naming precisely.
                if let Some(ty) = declared {
                    if ty.base != Base::Unknown && value.base() != ty.base {
                        return Err(EvalError::new(
                            EvalErrorKind::InputTypeMismatch {
                                name: name.to_string(),
                                expected: ty.to_string(),
                                found: value.ty().to_string(),
                            },
                            span,
                        ));
                    }
                }

                Ok(value.clone())
            }
        }
    }

    fn eval_call(
        &mut self,
        name: &str,
        args: &[Expr],
        span: Span,
    ) -> Result<Value, EvalError> {
        let Some(function) = self.registry.get(name) else {
            // Only reachable for a tree built by hand; the parser resolves
            // every call against this same registry.
            return Err(EvalError::new(
                EvalErrorKind::TypeMismatch {
                    what: format!("the call to `{name}`"),
                    expected: "a registered function".to_string(),
                    found: "nothing".to_string(),
                },
                span,
            ));
        };

        match function.body {
            Body::And => {
                let left = self.eval(&args[0])?;
                if !bool_operand(&left, "AND", 0, span)? {
                    return Ok(Value::Bool(false));
                }

                let right = self.eval(&args[1])?;
                Ok(Value::Bool(bool_operand(&right, "AND", 1, span)?))
            }

            Body::Or => {
                let left = self.eval(&args[0])?;
                if bool_operand(&left, "OR", 0, span)? {
                    return Ok(Value::Bool(true));
                }

                let right = self.eval(&args[1])?;
                Ok(Value::Bool(bool_operand(&right, "OR", 1, span)?))
            }

            // Every operator takes one or two operands, and those cases build
            // their arguments on the stack. Reaching for a `Vec` there would
            // mean one heap allocation per node, on every evaluation.
            Body::Strict(apply) => {
                let result = match args {
                    [only] => apply(&[self.eval(only)?]),
                    [left, right] => {
                        let left = self.eval(left)?;
                        let right = self.eval(right)?;
                        apply(&[left, right])
                    }
                    many => {
                        let mut values = Vec::with_capacity(many.len());
                        for arg in many {
                            values.push(self.eval(arg)?);
                        }
                        apply(&values)
                    }
                };

                result.map_err(|kind| EvalError::new(kind, span))
            }
        }
    }
}

/// Reads one operand of a logical operator, refusing to treat anything other
/// than a boolean as one.
fn bool_operand(
    value: &Value,
    name: &str,
    index: usize,
    span: Span,
) -> Result<bool, EvalError> {
    value.as_bool().map_err(|found| {
        let what = crate::function::describe_operand(name, index, 2);
        EvalError::new(mismatch(what, "Bool", found), span)
    })
}

/// Reads a field from an object, or a position from an array.
fn select(owner: &Value, field: &str) -> Result<Value, EvalErrorKind> {
    match owner {
        Value::Object(fields) => fields
            .get(field)
            .cloned()
            .ok_or_else(|| EvalErrorKind::NoSuchField {
                field: field.to_string(),
            }),

        Value::Array(items) => {
            let index: usize = field
                .parse()
                .map_err(|_| EvalErrorKind::BadIndex {
                    index: field.to_string(),
                })?;

            items
                .get(index)
                .cloned()
                .ok_or_else(|| EvalErrorKind::BadIndex {
                    index: field.to_string(),
                })
        }

        other => Err(EvalErrorKind::TypeMismatch {
            what: format!("the value `.{field}` is read from"),
            expected: "Array or Object".to_string(),
            found: other.ty().to_string(),
        }),
    }
}

/// Evaluates `expr` against named values.
pub fn evaluate(
    expr: &Expr,
    schema: &Schema,
    registry: &FunctionRegistry,
    inputs: &Inputs,
) -> Result<Value, EvalError> {
    Evaluator::new(schema, registry, inputs).eval(expr)
}

/// Evaluates `expr` against values supplied in schema order.
pub fn evaluate_row(
    expr: &Expr,
    schema: &Schema,
    registry: &FunctionRegistry,
    row: &Row,
) -> Result<Value, EvalError> {
    Evaluator::over(schema, registry, Bindings::Positional(row)).eval(expr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;
    use crate::parser::parse;
    use crate::types::Schema;

    fn schema() -> Schema {
        Schema::new()
            .required("age", Base::Number)
            .required("username", Base::String)
            .required("is_admin", Base::Bool)
            .required("roles", Base::Array)
            .required("profile", Base::Object)
            .optional("department", Base::String)
    }

    fn inputs() -> Inputs {
        let mut profile = BTreeMap::new();
        profile.insert("name".to_string(), Value::str("Kerim"));
        profile.insert("level".to_string(), Value::Number(3.0));

        Inputs::new()
            .with("age", Value::Number(25.0))
            .with("username", Value::str("kerim"))
            .with("is_admin", Value::Bool(false))
            .with(
                "roles",
                Value::array(vec![Value::str("editor"), Value::str("viewer")]),
            )
            .with("profile", Value::object(profile))
    }

    fn run_with(src: &str, inputs: &Inputs) -> Result<Value, EvalError> {
        let registry = FunctionRegistry::new();
        let tokens = tokenize(&registry, src).expect("lexes");
        let expr = parse(&registry, &tokens).expect("parses");
        evaluate(&expr, &schema(), &registry, inputs)
    }

    fn run(src: &str) -> Value {
        run_with(src, &inputs()).expect("evaluates")
    }

    fn fail(src: &str) -> EvalError {
        run_with(src, &inputs()).expect_err("this should not evaluate")
    }

    #[test]
    fn arithmetic_works_again() {
        assert_eq!(run("2 + 3"), Value::Number(5.0));
        assert_eq!(run("2 + 3 * 4"), Value::Number(14.0));
        assert_eq!(run("10 - 4 - 3"), Value::Number(3.0));
        assert_eq!(run("(2 + 3) * 4"), Value::Number(20.0));
    }

    /// `2 ^ 3 ^ 2` is 512 and `-2 ^ 2` is -4, matching ordinary notation.
    #[test]
    fn exponentiation_and_negation_group_conventionally() {
        assert_eq!(run("2 ^ 3 ^ 2"), Value::Number(512.0));
        assert_eq!(run("-2 ^ 2"), Value::Number(-4.0));
    }

    /// The grouping defect, evaluated: with `age` 25 this must be false.
    #[test]
    fn and_groups_looser_than_the_comparisons_around_it() {
        assert_eq!(run("age LT 18 AND age LT 30"), Value::Bool(false));
        assert_eq!(run("age GT 18 AND age LT 30"), Value::Bool(true));
        assert_eq!(run("age GT 18 AND age GT 30"), Value::Bool(false));
    }

    #[test]
    fn multi_word_operators_evaluate() {
        assert_eq!(run("username IS NOT EQUAL STR(admin)"), Value::Bool(true));
        assert_eq!(run("username IS EQUAL STR(kerim)"), Value::Bool(true));
        assert_eq!(run("age IS LESS THAN 30"), Value::Bool(true));
    }

    /// `NOT LT` reaches the evaluator as `GTE`, which is implemented. Written
    /// as its own operator it used to parse and then panic.
    #[test]
    fn negated_comparisons_evaluate() {
        assert_eq!(run("age NOT LT 18"), Value::Bool(true));
        assert_eq!(run("age NOT GT 18"), Value::Bool(false));
    }

    #[test]
    fn not_inverts_a_boolean() {
        assert_eq!(run("NOT is_admin"), Value::Bool(true));
        assert_eq!(run("NOT age GT 18"), Value::Bool(false));
    }

    /// The right operand is not touched when the left has settled the answer.
    /// `NTH(9) OF roles` would fail if it were evaluated.
    #[test]
    fn and_short_circuits_on_a_false_left_operand() {
        assert_eq!(
            run("is_admin AND (NTH(9) OF roles) IS EQUAL STR(x)"),
            Value::Bool(false)
        );
    }

    #[test]
    fn or_short_circuits_on_a_true_left_operand() {
        assert_eq!(
            run("age GT 18 OR (NTH(9) OF roles) IS EQUAL STR(x)"),
            Value::Bool(true)
        );
    }

    /// Dividing by zero used to produce `inf`, which then compared as larger
    /// than everything and satisfied whatever it was feeding.
    #[test]
    fn division_by_zero_is_an_error() {
        let err = fail("10 / 0");
        assert_eq!(err.kind, EvalErrorKind::DivisionByZero);
    }

    #[test]
    fn a_required_input_that_was_not_supplied_is_an_error() {
        let partial = Inputs::new().with("age", Value::Number(25.0));
        let err = run_with("username IS EQUAL STR(x)", &partial)
            .expect_err("`username` was not supplied");

        assert_eq!(
            err.kind,
            EvalErrorKind::MissingInput {
                name: "username".to_string()
            }
        );
    }

    /// An optional input that was not supplied is absent, and the operators
    /// that ask about absence answer normally.
    #[test]
    fn an_optional_input_that_was_not_supplied_is_absent() {
        assert_eq!(run("department IS NULL"), Value::Bool(true));
        assert_eq!(run("department NOT EMPTY"), Value::Bool(false));
        assert_eq!(run("department IS EMPTY"), Value::Bool(true));
    }

    #[test]
    fn an_optional_input_that_was_supplied_reads_normally() {
        let supplied = inputs().with("department", Value::str("sales"));

        assert_eq!(
            run_with("department IS EQUAL STR(sales)", &supplied).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            run_with("department NOT EMPTY", &supplied).unwrap(),
            Value::Bool(true)
        );
    }

    /// A host that declares one type and supplies another is told which name
    /// disagrees.
    #[test]
    fn an_input_of_the_wrong_type_is_reported() {
        let wrong = inputs().with("age", Value::str("25"));
        let err = run_with("age GT 18", &wrong).expect_err("`age` was declared Number");

        assert_eq!(
            err.kind,
            EvalErrorKind::InputTypeMismatch {
                name: "age".to_string(),
                expected: "Number".to_string(),
                found: "String".to_string(),
            }
        );
    }

    #[test]
    fn collections_and_field_access_evaluate() {
        assert_eq!(run("profile.name"), Value::str("Kerim"));
        assert_eq!(run("roles.0"), Value::str("editor"));
        assert_eq!(run("LEN(roles)"), Value::Number(2.0));
        assert_eq!(run("STR(editor) IN roles"), Value::Bool(true));
        assert_eq!(run("STR(owner) IN roles"), Value::Bool(false));
        assert_eq!(run("NTH(1) OF roles"), Value::str("viewer"));
    }

    #[test]
    fn reading_a_field_that_is_not_there_is_an_error() {
        let err = fail("profile.nickname");
        assert_eq!(
            err.kind,
            EvalErrorKind::NoSuchField {
                field: "nickname".to_string()
            }
        );

        let err = fail("roles.9");
        assert!(matches!(err.kind, EvalErrorKind::BadIndex { .. }));
    }

    #[test]
    fn aliases_bind_for_the_rest_of_the_sequence() {
        assert_eq!(run("5 AS x; x GT 3"), Value::Bool(true));
        assert_eq!(run("age AS a; a + 5"), Value::Number(30.0));
    }

    /// Aliases used to be written into the caller's map, so one evaluation
    /// left values behind for the next. The inputs handed in are never
    /// modified.
    #[test]
    fn evaluation_does_not_write_back_into_the_inputs() {
        let supplied = inputs();
        let before = supplied.clone();

        assert_eq!(run_with("5 AS x; x", &supplied).unwrap(), Value::Number(5.0));

        assert_eq!(supplied, before);
        assert!(!supplied.contains("x"));
    }

    /// Two evaluations of the same program are independent.
    #[test]
    fn one_evaluation_cannot_see_what_another_bound() {
        let registry = FunctionRegistry::new();
        let schema = schema();

        let tokens = tokenize(&registry, "5 AS x; x").unwrap();
        let bind = parse(&registry, &tokens).unwrap();

        let tokens = tokenize(&registry, "age").unwrap();
        let read = parse(&registry, &tokens).unwrap();

        let supplied = inputs();
        evaluate(&bind, &schema, &registry, &supplied).unwrap();

        // `x` is gone; only the declared inputs remain.
        assert_eq!(
            evaluate(&read, &schema, &registry, &supplied).unwrap(),
            Value::Number(25.0)
        );
        assert!(!supplied.contains("x"));
    }

    #[test]
    fn string_and_collection_functions_evaluate() {
        assert_eq!(run("UPPER(username)"), Value::str("KERIM"));
        assert_eq!(run("LEN(username)"), Value::Number(5.0));
        assert_eq!(run("username STARTS WITH STR(ke)"), Value::Bool(true));
        assert_eq!(run("username CONTAINS STR(zzz)"), Value::Bool(false));
    }

    #[test]
    fn errors_carry_the_position_of_the_offending_expression() {
        let registry = FunctionRegistry::new();
        let src = "age GT 18 AND 1 / 0 GT 2";
        let tokens = tokenize(&registry, src).unwrap();
        let expr = parse(&registry, &tokens).unwrap();

        let err = evaluate(&expr, &schema(), &registry, &inputs())
            .expect_err("dividing by zero should fail");

        assert_eq!(err.kind, EvalErrorKind::DivisionByZero);
        assert_eq!(err.span.snippet(src), "1 / 0");
    }
}
