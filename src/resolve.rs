//! Turning names into positions.
//!
//! After checking, every name in an expression is known to be either a declared
//! input or an alias. This pass rewrites the first kind into
//! [`ExprKind::Input`], carrying the slot the schema gives it.
//!
//! It exists because of where a decision's time actually goes. Evaluating a
//! five-condition policy takes a few hundred nanoseconds; handing it its values
//! as a map of names costs twice that, in building strings that are looked up
//! once and thrown away. With names resolved to positions, a host can pass a
//! [`crate::value::Row`] — values in schema order, no names at all — and
//! reading one becomes a slice index.
//!
//! Aliases stay as [`ExprKind::Ident`]. They are bound while evaluating, in a
//! scope the evaluator owns, so they have no fixed position to resolve to. A
//! name cannot be both: an alias that reuses a declared name is refused while
//! checking, which is what makes this pass unambiguous.

use crate::ast::{Expr, ExprKind};
use crate::types::Schema;

/// Rewrites every reference to a declared input as a slot.
pub fn resolve(expr: &Expr, schema: &Schema) -> Expr {
    let kind = match &expr.kind {
        ExprKind::Ident(name) => match schema.slot(name) {
            Some(slot) => ExprKind::Input {
                name: name.clone(),
                slot,
            },
            // An alias. It has no slot, and the evaluator will find it in scope.
            None => ExprKind::Ident(name.clone()),
        },

        ExprKind::Number(_)
        | ExprKind::Str(_)
        | ExprKind::Bool(_)
        | ExprKind::Null
        | ExprKind::Input { .. } => expr.kind.clone(),

        ExprKind::Array(items) => {
            ExprKind::Array(items.iter().map(|item| resolve(item, schema)).collect())
        }

        ExprKind::Object(fields) => ExprKind::Object(
            fields
                .iter()
                .map(|(key, value)| (key.clone(), resolve(value, schema)))
                .collect(),
        ),

        ExprKind::Field { object, field } => ExprKind::Field {
            object: Box::new(resolve(object, schema)),
            field: field.clone(),
        },

        ExprKind::Call { name, spelling, args } => ExprKind::Call {
            name,
            spelling: spelling.clone(),
            args: args.iter().map(|arg| resolve(arg, schema)).collect(),
        },

        ExprKind::Alias { name, value } => ExprKind::Alias {
            name: name.clone(),
            value: Box::new(resolve(value, schema)),
        },

        ExprKind::Sequence(steps) => {
            ExprKind::Sequence(steps.iter().map(|step| resolve(step, schema)).collect())
        }
    };

    Expr::new(kind, expr.span)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Base;
    use crate::{Engine, Schema};

    fn schema() -> Schema {
        Schema::new()
            .required("age", Base::Number)
            .required("username", Base::String)
            .optional("department", Base::String)
    }

    /// Collects every name reference, saying whether it resolved to a slot.
    fn references(expr: &Expr, found: &mut Vec<(String, Option<u32>)>) {
        match &expr.kind {
            ExprKind::Ident(name) => found.push((name.clone(), None)),
            ExprKind::Input { name, slot } => found.push((name.clone(), Some(*slot))),
            _ => {
                for child in expr.children() {
                    references(child, found);
                }
            }
        }
    }

    fn resolved(source: &str) -> Vec<(String, Option<u32>)> {
        let program = Engine::new()
            .without_folding()
            .compile(source, schema())
            .unwrap_or_else(|e| panic!("`{source}` should compile: {e}"));

        let mut found = Vec::new();
        references(program.expr(), &mut found);
        found
    }

    /// Slots follow the schema's sorted order, not the order names were
    /// declared in, so a host and an engine agree without exchanging anything.
    #[test]
    fn slots_follow_sorted_order() {
        let schema = schema();

        assert_eq!(schema.slot("age"), Some(0));
        assert_eq!(schema.slot("department"), Some(1));
        assert_eq!(schema.slot("username"), Some(2));
        assert_eq!(schema.slot("nope"), None);
    }

    #[test]
    fn declaration_order_does_not_change_a_slot() {
        let one = Schema::new()
            .required("age", Base::Number)
            .required("username", Base::String);
        let other = Schema::new()
            .required("username", Base::String)
            .required("age", Base::Number);

        assert_eq!(one.slot("age"), other.slot("age"));
        assert_eq!(one.slot("username"), other.slot("username"));
    }

    #[test]
    fn declared_inputs_become_slots() {
        assert_eq!(
            resolved("age GT 18 AND username IS EQUAL STR(kerim)"),
            vec![("age".into(), Some(0)), ("username".into(), Some(2))]
        );
    }

    /// An alias is bound while evaluating, so it keeps its name.
    #[test]
    fn aliases_keep_their_names() {
        assert_eq!(
            resolved("age AS a; a GT 18"),
            vec![("age".into(), Some(0)), ("a".into(), None)]
        );
    }

    #[test]
    fn resolving_reaches_into_every_kind_of_node() {
        for (source, expected) in [
            ("[age] IS EQUAL [1]", 1),
            ("{k: age} IS EQUAL {k: 1}", 1),
            ("LEN(username) GT age", 2),
            ("NOT (age GT 1)", 1),
        ] {
            let found = resolved(source);
            assert_eq!(found.len(), expected, "`{source}` found {found:?}");
            assert!(found.iter().all(|(_, slot)| slot.is_some()));
        }
    }

    #[test]
    fn the_schema_can_name_the_input_at_a_slot() {
        let schema = schema();

        assert_eq!(schema.at(0).map(|(name, _)| name), Some("age"));
        assert_eq!(schema.at(2).map(|(name, _)| name), Some("username"));
        assert_eq!(schema.at(9), None);
    }
}
