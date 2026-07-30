//! The abstract syntax tree.
//!
//! Every operator is a call. `age GT 18`, `NOT active`, `email NOT EMPTY` and
//! `LEN(name)` all become [`ExprKind::Call`], differing only in how they were
//! written. The parser resolves the spelling to a canonical name while
//! building the node, so nothing downstream has to know that `IS NOT EQUAL`
//! and `NEQ` are the same operator.
//!
//! Every node carries a [`Span`], so a diagnostic from the type checker or the
//! evaluator can point at the text responsible rather than at the expression
//! as a whole.
//!
//! # Aliases and sequences
//!
//! `5 AS x; x GT 3` binds a name for the rest of the sequence. Binding happens
//! in a scope the evaluator owns, not in the caller's inputs. When aliases
//! wrote into the caller's map, a value bound by one evaluation was still
//! visible to the next, which quietly made a compiled program depend on what
//! had been evaluated before it.

use std::sync::Arc;

use crate::error::Span;

/// A parsed expression together with the source range it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

impl Expr {
    pub fn new(kind: ExprKind, span: Span) -> Self {
        Self { kind, span }
    }

    /// Total number of nodes in this subtree.
    ///
    /// Used to bound how much work one program can be, so an evaluation can be
    /// given a worst case rather than merely being expected to finish.
    pub fn node_count(&self) -> usize {
        1 + self.children().map(Expr::node_count).sum::<usize>()
    }

    /// Length of the longest path from here to a leaf.
    pub fn depth(&self) -> usize {
        1 + self.children().map(Expr::depth).max().unwrap_or(0)
    }

    /// The direct subexpressions of this node, in evaluation order.
    pub fn children(&self) -> impl Iterator<Item = &Expr> {
        let slice: Vec<&Expr> = match &self.kind {
            ExprKind::Number(_)
            | ExprKind::Str(_)
            | ExprKind::Bool(_)
            | ExprKind::Null
            | ExprKind::Ident(_)
            | ExprKind::Input { .. } => Vec::new(),

            ExprKind::Array(items) => items.iter().collect(),
            ExprKind::Object(fields) => fields.iter().map(|(_, value)| value).collect(),
            ExprKind::Field { object, .. } => vec![object.as_ref()],
            ExprKind::Call { args, .. } => args.iter().collect(),
            ExprKind::Alias { value, .. } => vec![value.as_ref()],
            ExprKind::Sequence(steps) => steps.iter().collect(),
        };

        slice.into_iter()
    }
}

/// What kind of expression a node is.
#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    /// A numeric literal, always `f64`.
    Number(f64),

    /// A string literal, from `STR(...)`.
    ///
    /// Shared rather than owned, so evaluating the literal hands back a
    /// counter increment instead of allocating a fresh copy each time.
    Str(Arc<str>),

    /// `TRUE` or `FALSE`.
    Bool(bool),

    /// The `NULL` literal.
    Null,

    /// A name, before it has been resolved.
    ///
    /// What the parser produces, and what an alias stays as — an alias is
    /// looked up in a scope the evaluator owns, which has no fixed positions.
    Ident(String),

    /// A schema input, resolved to its position.
    ///
    /// Produced by [`crate::resolve`] once the checker has confirmed the name
    /// is declared. Reading one is a slice index rather than a map lookup, and
    /// the name is kept only so diagnostics can still say which input it was.
    Input { name: String, slot: u32 },

    /// `[a, b, c]`.
    Array(Vec<Expr>),

    /// `{name: value, ...}`, keeping the order the author wrote.
    Object(Vec<(String, Expr)>),

    /// `object.field`, or `items.0` for a position.
    Field { object: Box<Expr>, field: String },

    /// An operator or function applied to arguments.
    ///
    /// `name` is the registry's canonical name, already resolved from whatever
    /// spelling appeared in source. `spelling` keeps what the author actually
    /// wrote, so diagnostics can quote it back to them.
    Call {
        name: &'static str,
        spelling: String,
        args: Vec<Expr>,
    },

    /// `value AS name`, binding `name` for the rest of the enclosing sequence
    /// and evaluating to `value`.
    Alias { name: String, value: Box<Expr> },

    /// `a; b; c`, evaluated in order, yielding the last.
    Sequence(Vec<Expr>),
}

impl ExprKind {
    /// A short description for diagnostics.
    pub fn describe(&self) -> &'static str {
        match self {
            ExprKind::Number(_) => "a number",
            ExprKind::Str(_) => "a string",
            ExprKind::Bool(_) => "a boolean",
            ExprKind::Null => "NULL",
            ExprKind::Ident(_) | ExprKind::Input { .. } => "a name",
            ExprKind::Array(_) => "an array",
            ExprKind::Object(_) => "an object",
            ExprKind::Field { .. } => "a field access",
            ExprKind::Call { .. } => "a call",
            ExprKind::Alias { .. } => "an alias",
            ExprKind::Sequence(_) => "a sequence",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(n: f64) -> Expr {
        Expr::new(ExprKind::Number(n), Span::EMPTY)
    }

    fn call(name: &'static str, args: Vec<Expr>) -> Expr {
        Expr::new(
            ExprKind::Call {
                name,
                spelling: name.to_string(),
                args,
            },
            Span::EMPTY,
        )
    }

    #[test]
    fn a_leaf_is_one_node_one_level_deep() {
        assert_eq!(leaf(1.0).node_count(), 1);
        assert_eq!(leaf(1.0).depth(), 1);
    }

    #[test]
    fn counts_every_node_in_the_tree() {
        // ADD(1, MUL(2, 3)) — five nodes.
        let tree = call("ADD", vec![leaf(1.0), call("MUL", vec![leaf(2.0), leaf(3.0)])]);

        assert_eq!(tree.node_count(), 5);
        assert_eq!(tree.depth(), 3);
    }

    #[test]
    fn collections_and_fields_count_their_children() {
        let array = Expr::new(ExprKind::Array(vec![leaf(1.0), leaf(2.0)]), Span::EMPTY);
        assert_eq!(array.node_count(), 3);

        let object = Expr::new(
            ExprKind::Object(vec![("k".to_string(), leaf(1.0))]),
            Span::EMPTY,
        );
        assert_eq!(object.node_count(), 2);

        let field = Expr::new(
            ExprKind::Field {
                object: Box::new(object),
                field: "k".to_string(),
            },
            Span::EMPTY,
        );
        assert_eq!(field.node_count(), 3);
        assert_eq!(field.depth(), 3);
    }

    #[test]
    fn sequences_and_aliases_count_their_children() {
        let alias = Expr::new(
            ExprKind::Alias {
                name: "x".to_string(),
                value: Box::new(leaf(5.0)),
            },
            Span::EMPTY,
        );
        let sequence = Expr::new(
            ExprKind::Sequence(vec![alias, Expr::new(ExprKind::Ident("x".into()), Span::EMPTY)]),
            Span::EMPTY,
        );

        assert_eq!(sequence.node_count(), 4);
        assert_eq!(sequence.depth(), 3);
    }
}
