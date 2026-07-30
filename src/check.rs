//! Static checking of a parsed expression against a declared schema.
//!
//! This is the pass that makes the two most dangerous defects impossible
//! rather than merely unlikely.
//!
//! **A name that is not declared is an error.** It used to evaluate to `Null`,
//! and since `Null` compared unequal to everything, a misspelled
//! `departement IS NOT EQUAL STR(guest)` answered `true` and granted access.
//! The numeric path failed the same way in the other direction: `Null` became
//! `0.0`, so a missing `age` satisfied `age LT 18`.
//!
//! **A type mismatch is an error.** Comparing a string against a number used to
//! answer `false`, and ordering a string against a number used to answer at all
//! — `"abc"` became `0.0`. Both are now refused before the policy runs.
//!
//! What survives this pass can still fail at evaluation, but only for reasons
//! that genuinely depend on the values supplied: a required input missing, a
//! division by zero, an index out of range.

use std::collections::HashMap;

use crate::ast::{Expr, ExprKind};
use crate::error::{suggest, CompileError, CompileErrorKind};
use crate::function::FunctionRegistry;
use crate::types::{Base, Schema, Ty};

/// Walks an expression, resolving names and checking types.
struct Checker<'a> {
    schema: &'a Schema,
    registry: &'a FunctionRegistry,

    /// Names bound by `AS`, innermost scope last.
    ///
    /// A parenthesised sequence gets its own scope, so a binding made inside
    /// one does not escape into the expression that contains it.
    scopes: Vec<HashMap<String, Ty>>,
}

impl<'a> Checker<'a> {
    fn new(schema: &'a Schema, registry: &'a FunctionRegistry) -> Self {
        Self {
            schema,
            registry,
            scopes: Vec::new(),
        }
    }

    fn check(&mut self, expr: &Expr) -> Result<Ty, CompileError> {
        match &expr.kind {
            ExprKind::Number(_) => Ok(Ty::NUMBER),
            ExprKind::Str(_) => Ok(Ty::STRING),
            ExprKind::Bool(_) => Ok(Ty::BOOL),
            ExprKind::Null => Ok(Ty::NULL),

            ExprKind::Ident(name) | ExprKind::Input { name, .. } => {
                self.check_ident(name, expr)
            }
            ExprKind::Array(items) => self.check_array(items),
            ExprKind::Object(fields) => self.check_object(fields),
            ExprKind::Field { object, field } => self.check_field(object, field, expr),
            ExprKind::Call { name, spelling, args } => self.check_call(name, spelling, args, expr),
            ExprKind::Alias { name, value } => self.check_alias(name, value, expr),
            ExprKind::Sequence(steps) => self.check_sequence(steps),
        }
    }

    /// Resolves a name against the aliases in scope, then the schema.
    fn check_ident(&mut self, name: &str, expr: &Expr) -> Result<Ty, CompileError> {
        for scope in self.scopes.iter().rev() {
            if let Some(ty) = scope.get(name) {
                return Ok(*ty);
            }
        }

        if let Some(ty) = self.schema.lookup(name) {
            return Ok(ty);
        }

        let candidates: Vec<&str> = self
            .schema
            .names()
            .chain(self.scopes.iter().flat_map(|s| s.keys().map(|k| k.as_str())))
            .collect();

        Err(CompileError::new(
            CompileErrorKind::UnknownIdentifier {
                name: name.to_string(),
                suggestion: suggest(name, candidates),
            },
            expr.span,
        ))
    }

    fn check_array(&mut self, items: &[Expr]) -> Result<Ty, CompileError> {
        for item in items {
            self.check(item)?;
        }
        Ok(Ty::ARRAY)
    }

    fn check_object(&mut self, fields: &[(String, Expr)]) -> Result<Ty, CompileError> {
        for (_, value) in fields {
            self.check(value)?;
        }
        Ok(Ty::OBJECT)
    }

    /// Selecting from a value.
    ///
    /// What comes back is [`Ty::UNKNOWN`]: the schema describes the inputs, not
    /// what lives inside a collection, so the type of a field is settled when
    /// it is used rather than guessed at here.
    fn check_field(
        &mut self,
        object: &Expr,
        field: &str,
        expr: &Expr,
    ) -> Result<Ty, CompileError> {
        let owner = self.check(object)?;

        if owner.nullable {
            return Err(CompileError::new(
                CompileErrorKind::NullableOperand {
                    what: format!("the value `.{field}` is read from"),
                },
                expr.span,
            ));
        }

        if !matches!(owner.base, Base::Object | Base::Array | Base::Unknown) {
            return Err(CompileError::new(
                CompileErrorKind::TypeMismatch {
                    what: format!("the value `.{field}` is read from"),
                    expected: "Array or Object".to_string(),
                    found: owner.to_string(),
                },
                expr.span,
            ));
        }

        Ok(Ty::UNKNOWN)
    }

    /// Checks arity, then hands the argument types to the function's own rule.
    fn check_call(
        &mut self,
        name: &str,
        spelling: &str,
        args: &[Expr],
        expr: &Expr,
    ) -> Result<Ty, CompileError> {
        let Some(function) = self.registry.get(name) else {
            return Err(CompileError::new(
                CompileErrorKind::UnknownFunction {
                    name: spelling.to_string(),
                    suggestion: suggest(spelling, self.registry.names()),
                },
                expr.span,
            ));
        };

        if !function.arity.accepts(args.len()) {
            return Err(CompileError::new(
                CompileErrorKind::ArityMismatch {
                    name: spelling.to_string(),
                    expected: function.arity.describe(),
                    found: args.len(),
                },
                expr.span,
            ));
        }

        let mut types = Vec::with_capacity(args.len());
        for arg in args {
            types.push(self.check(arg)?);
        }

        (function.check)(function.canonical, &types, expr.span)
    }

    /// Binds a name for the rest of the enclosing sequence.
    ///
    /// Reusing a name already taken by an input or an earlier alias is refused,
    /// because then what the name refers to would depend on where the reader
    /// happens to be looking.
    fn check_alias(
        &mut self,
        name: &str,
        value: &Expr,
        expr: &Expr,
    ) -> Result<Ty, CompileError> {
        let ty = self.check(value)?;

        let taken = self.schema.contains(name)
            || self.scopes.iter().any(|scope| scope.contains_key(name));

        if taken {
            return Err(CompileError::new(
                CompileErrorKind::ShadowedName {
                    name: name.to_string(),
                },
                expr.span,
            ));
        }

        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), ty);
        }

        Ok(ty)
    }

    fn check_sequence(&mut self, steps: &[Expr]) -> Result<Ty, CompileError> {
        self.scopes.push(HashMap::new());

        let mut last = Ty::NULL;
        for step in steps {
            last = match self.check(step) {
                Ok(ty) => ty,
                Err(error) => {
                    self.scopes.pop();
                    return Err(error);
                }
            };
        }

        self.scopes.pop();
        Ok(last)
    }
}

/// Checks `expr` against `schema`, yielding the type it produces.
pub fn check(
    expr: &Expr,
    schema: &Schema,
    registry: &FunctionRegistry,
) -> Result<Ty, CompileError> {
    Checker::new(schema, registry).check(expr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;
    use crate::parser::parse;

    fn schema() -> Schema {
        Schema::new()
            .required("age", Base::Number)
            .required("username", Base::String)
            .required("is_admin", Base::Bool)
            .required("roles", Base::Array)
            .required("profile", Base::Object)
            .optional("department", Base::String)
    }

    fn type_of(src: &str) -> Result<Ty, CompileError> {
        let registry = FunctionRegistry::new();
        let tokens = tokenize(&registry, src)?;
        let expr = parse(&registry, &tokens)?;
        check(&expr, &schema(), &registry)
    }

    fn error(src: &str) -> CompileError {
        type_of(src).expect_err("this should not typecheck")
    }

    #[test]
    fn literals_have_the_obvious_types() {
        assert_eq!(type_of("42").unwrap(), Ty::NUMBER);
        assert_eq!(type_of("STR(a)").unwrap(), Ty::STRING);
        assert_eq!(type_of("TRUE").unwrap(), Ty::BOOL);
        assert_eq!(type_of("NULL").unwrap(), Ty::NULL);
    }

    #[test]
    fn declared_inputs_take_their_declared_types() {
        assert_eq!(type_of("age").unwrap(), Ty::NUMBER);
        assert_eq!(type_of("username").unwrap(), Ty::STRING);
        assert_eq!(type_of("department").unwrap(), Ty::optional(Base::String));
    }

    /// The defect this pass exists for: a misspelled name used to become
    /// `Null`, and `Null IS NOT EQUAL STR(guest)` answered `true`.
    #[test]
    fn a_misspelled_name_is_rejected_rather_than_becoming_null() {
        let err = error("departement IS NOT EQUAL STR(guest)");

        assert_eq!(
            err.kind,
            CompileErrorKind::UnknownIdentifier {
                name: "departement".to_string(),
                suggestion: Some("department".to_string()),
            }
        );
    }

    #[test]
    fn an_undeclared_name_is_rejected_in_numeric_position_too() {
        let err = error("missing_age LT 18");
        assert!(matches!(
            err.kind,
            CompileErrorKind::UnknownIdentifier { .. }
        ));
    }

    #[test]
    fn arithmetic_requires_numbers() {
        assert_eq!(type_of("age + 1").unwrap(), Ty::NUMBER);

        let err = error("username + 1");
        assert_eq!(
            err.to_string(),
            "the left operand of `ADD` expects Number, found String"
        );
    }

    /// `age GT 18` against a non-numeric value used to answer instead of
    /// failing, because `"abc"` parsed as `0.0`.
    #[test]
    fn ordering_a_string_against_a_number_is_rejected() {
        let err = error("username GT 18");
        assert!(matches!(err.kind, CompileErrorKind::TypeMismatch { .. }));
    }

    #[test]
    fn ordering_two_strings_is_fine() {
        assert_eq!(type_of("username GT STR(m)").unwrap(), Ty::BOOL);
    }

    /// This used to be a silent `false`, which reads as "they differ" rather
    /// than "this question is a mistake".
    #[test]
    fn comparing_across_types_is_rejected() {
        let err = error("STR(25) IS EQUAL 25");
        assert!(matches!(err.kind, CompileErrorKind::TypeMismatch { .. }));
    }

    #[test]
    fn logic_requires_booleans() {
        assert_eq!(type_of("is_admin AND age GT 18").unwrap(), Ty::BOOL);

        let err = error("age AND is_admin");
        assert_eq!(
            err.to_string(),
            "the left operand of `AND` expects Bool, found Number"
        );
    }

    /// `NOT` inverts a boolean, so applying it to a number is a mistake worth
    /// reporting. It used to produce `Null`, which then counted as false.
    #[test]
    fn not_requires_a_boolean() {
        assert_eq!(type_of("NOT is_admin").unwrap(), Ty::BOOL);

        let err = error("NOT age");
        assert_eq!(
            err.to_string(),
            "the operand of `NOT` expects Bool, found Number"
        );
    }

    #[test]
    fn an_optional_input_cannot_be_ordered_or_added() {
        let err = error("department GT STR(a)");
        assert!(matches!(err.kind, CompileErrorKind::NullableOperand { .. }));
        assert!(err.to_string().contains("IS NOT NULL"));
    }

    /// Asking whether an optional value is present or empty is exactly what
    /// these operators are for.
    #[test]
    fn an_optional_input_can_be_tested_for_presence_and_emptiness() {
        assert_eq!(type_of("department NOT EMPTY").unwrap(), Ty::BOOL);
        assert_eq!(type_of("department IS NULL").unwrap(), Ty::BOOL);
        assert_eq!(type_of("department IS NOT NULL").unwrap(), Ty::BOOL);
        assert_eq!(type_of("department IS EQUAL STR(sales)").unwrap(), Ty::BOOL);
    }

    #[test]
    fn arity_is_checked_against_the_registry() {
        let err = error("LEN(username, age)");
        assert_eq!(
            err.kind,
            CompileErrorKind::ArityMismatch {
                name: "LEN".to_string(),
                expected: "1 argument".to_string(),
                found: 2,
            }
        );
    }

    #[test]
    fn calls_take_their_declared_result_type() {
        assert_eq!(type_of("LEN(username)").unwrap(), Ty::NUMBER);
        assert_eq!(type_of("LOWER(username)").unwrap(), Ty::STRING);
        assert_eq!(type_of("username CONTAINS STR(ke)").unwrap(), Ty::BOOL);
    }

    #[test]
    fn membership_needs_an_array_on_the_right() {
        assert_eq!(type_of("STR(admin) IN roles").unwrap(), Ty::BOOL);

        let err = error("STR(admin) IN username");
        assert!(matches!(err.kind, CompileErrorKind::TypeMismatch { .. }));
    }

    /// What lives inside a collection is not described by the schema, so a
    /// field read is deferred to evaluation rather than guessed at.
    #[test]
    fn reading_a_field_yields_an_unknown_type() {
        assert_eq!(type_of("profile.name").unwrap(), Ty::UNKNOWN);
        assert_eq!(type_of("roles.0").unwrap(), Ty::UNKNOWN);

        // And an unknown value is accepted wherever a type is expected.
        assert_eq!(type_of("profile.age GT 18").unwrap(), Ty::BOOL);
    }

    #[test]
    fn reading_a_field_from_a_scalar_is_rejected() {
        let err = error("age.name");
        assert!(matches!(err.kind, CompileErrorKind::TypeMismatch { .. }));
    }

    #[test]
    fn aliases_are_visible_to_later_steps() {
        assert_eq!(type_of("age AS a; a GT 18").unwrap(), Ty::BOOL);
        assert_eq!(type_of("STR(x) AS s; s").unwrap(), Ty::STRING);
    }

    #[test]
    fn an_alias_is_type_checked_where_it_is_used() {
        let err = error("username AS u; u GT 18");
        assert!(matches!(err.kind, CompileErrorKind::TypeMismatch { .. }));
    }

    /// Reusing a declared name would make the meaning of that name depend on
    /// position in the sequence.
    #[test]
    fn an_alias_cannot_shadow_an_input_or_another_alias() {
        let err = error("1 AS age; age");
        assert_eq!(
            err.kind,
            CompileErrorKind::ShadowedName {
                name: "age".to_string()
            }
        );

        let err = error("1 AS x; 2 AS x; x");
        assert!(matches!(err.kind, CompileErrorKind::ShadowedName { .. }));
    }

    /// A binding made inside a group does not escape it.
    #[test]
    fn alias_scope_ends_with_its_group() {
        assert!(type_of("(1 AS x; x) GT 0").is_ok());

        let err = error("(1 AS x; x) GT 0 AND x GT 0");
        assert!(matches!(
            err.kind,
            CompileErrorKind::UnknownIdentifier { .. }
        ));
    }

    #[test]
    fn a_sequence_takes_the_type_of_its_last_step() {
        assert_eq!(type_of("1 AS x; STR(a)").unwrap(), Ty::STRING);
        assert_eq!(type_of("1 AS x; x GT 0").unwrap(), Ty::BOOL);
    }

    #[test]
    fn errors_point_at_the_text_that_caused_them() {
        let registry = FunctionRegistry::new();
        let src = "is_admin AND departement";
        let tokens = tokenize(&registry, src).unwrap();
        let expr = parse(&registry, &tokens).unwrap();

        let err = check(&expr, &schema(), &registry).expect_err("`departement` is undeclared");
        assert_eq!(err.span.snippet(src), "departement");
        assert_eq!(err.span.line_col(src), (1, 14));
    }
}
