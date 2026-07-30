//! The type system and the declared input schema.
//!
//! StellaEL is statically checked against a schema that the host supplies
//! alongside the expression. Two properties follow from that, and both are
//! requirements rather than conveniences:
//!
//! * **An unknown name is a compile error.** An unresolved identifier used to
//!   evaluate to `Null`, and because `Null` compares unequal to everything,
//!   `departement IS NOT EQUAL STR(guest)` answered `true` when `department`
//!   was misspelled. A typo must not open a door.
//!
//! * **There is no implicit coercion.** A non-numeric string used to parse as
//!   `0.0`, so `age GT 18` answered instead of failing. Mismatched operands are
//!   now rejected before the policy is ever evaluated.
//!
//! Collections are typed loosely on purpose. What lives inside an array or an
//! object depends on the authorization data model, which is not settled yet, so
//! element and field types are [`Base::Unknown`] and are checked when they are
//! actually used rather than guessed at now.

use std::collections::BTreeMap;

use crate::error::{CompileError, CompileErrorKind, Span};

/// The base kinds a value can have.
///
/// [`Base::Unknown`] is the gradual-typing escape hatch: it means *the checker
/// cannot decide this statically*, which is the honest answer for the element
/// of an array or the field of an object. It is compatible with every
/// expectation, and the corresponding check happens at evaluation time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Base {
    Number,
    String,
    Bool,
    Array,
    Object,
    Unknown,
}

impl Base {
    /// The name used in diagnostics.
    pub fn name(self) -> &'static str {
        match self {
            Base::Number => "Number",
            Base::String => "String",
            Base::Bool => "Bool",
            Base::Array => "Array",
            Base::Object => "Object",
            Base::Unknown => "a value of unknown type",
        }
    }

    /// Whether a value of this kind can stand where `expected` is required.
    ///
    /// [`Base::Unknown`] satisfies anything, in either direction, because the
    /// decision is deferred rather than made wrongly.
    pub fn satisfies(self, expected: Base) -> bool {
        self == expected || self == Base::Unknown || expected == Base::Unknown
    }
}

impl std::fmt::Display for Base {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// A base kind plus whether the value may be absent.
///
/// Nullability is tracked separately from the base kind so that an optional
/// input keeps its type: `department` declared as an optional string is
/// `String?`, not "unknown". Only operators that are meaningful on an absent
/// value — `IS NULL`, `IS NOT NULL`, `IS EMPTY`, `NOT EMPTY`, and equality —
/// accept a nullable operand. Everything else rejects it at compile time, so a
/// missing value can never quietly become `0` or `false` inside a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ty {
    pub base: Base,
    pub nullable: bool,
}

impl Ty {
    pub const fn new(base: Base, nullable: bool) -> Self {
        Self { base, nullable }
    }

    /// A value of `base` that is always present.
    pub const fn of(base: Base) -> Self {
        Self::new(base, false)
    }

    /// A value of `base` that may be absent.
    pub const fn optional(base: Base) -> Self {
        Self::new(base, true)
    }

    pub const NUMBER: Ty = Ty::of(Base::Number);
    pub const STRING: Ty = Ty::of(Base::String);
    pub const BOOL: Ty = Ty::of(Base::Bool);
    pub const ARRAY: Ty = Ty::of(Base::Array);
    pub const OBJECT: Ty = Ty::of(Base::Object);

    /// The type of an expression the checker could not pin down.
    ///
    /// Not nullable: *unknown* and *possibly absent* are different claims, and
    /// conflating them would reject every use of a field read. Whether such a
    /// value is really there is settled when it is used, by the evaluator.
    pub const UNKNOWN: Ty = Ty::new(Base::Unknown, false);

    /// The type of the `NULL` literal — known to be absent.
    pub const NULL: Ty = Ty::new(Base::Unknown, true);

    /// Same base kind, but known to be present.
    pub fn required(self) -> Ty {
        Ty::new(self.base, false)
    }

    /// Whether this type can stand where `expected` is required, ignoring
    /// nullability — callers check that separately so they can produce the
    /// more specific "may be absent" diagnostic.
    pub fn satisfies(self, expected: Base) -> bool {
        self.base.satisfies(expected)
    }
}

impl std::fmt::Display for Ty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.nullable && self.base != Base::Unknown {
            write!(f, "optional {}", self.base)
        } else {
            write!(f, "{}", self.base)
        }
    }
}

/// The inputs a program is allowed to read, and their types.
///
/// This is the contract between the host and the expression. A stateless
/// engine cannot fetch what it was not given, so everything a policy needs has
/// to be declared here and supplied per evaluation.
///
/// ```
/// use stellael::types::{Base, Schema};
///
/// let schema = Schema::new()
///     .required("age", Base::Number)
///     .required("username", Base::String)
///     .optional("department", Base::String);
///
/// assert_eq!(schema.len(), 3);
/// assert!(schema.lookup("age").is_some());
/// assert!(schema.lookup("nope").is_none());
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Schema {
    entries: BTreeMap<String, Ty>,
}

impl Schema {
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Declares a required input, replacing any earlier declaration of the
    /// same name.
    pub fn required(mut self, name: impl Into<String>, base: Base) -> Self {
        self.entries.insert(name.into(), Ty::of(base));
        self
    }

    /// Declares an input that may be absent at evaluation time.
    pub fn optional(mut self, name: impl Into<String>, base: Base) -> Self {
        self.entries.insert(name.into(), Ty::optional(base));
        self
    }

    /// The position of `name` among the declared inputs.
    ///
    /// Declarations are held in sorted order, so a name's slot depends only on
    /// the set of names and not on the order they were declared in. That is
    /// what lets a host hand its values over positionally — the expensive part
    /// of a decision is otherwise rebuilding a map of names on every call.
    pub fn slot(&self, name: &str) -> Option<u32> {
        self.entries
            .keys()
            .position(|declared| declared == name)
            .map(|index| index as u32)
    }

    /// The name and type at `slot`.
    pub fn at(&self, slot: u32) -> Option<(&str, Ty)> {
        self.entries
            .iter()
            .nth(slot as usize)
            .map(|(name, ty)| (name.as_str(), *ty))
    }

    /// Declares an input, refusing to overwrite an existing name.
    ///
    /// Used by hosts that build a schema from external data — a duplicate
    /// there is a mistake worth reporting, whereas the builder methods above
    /// follow the usual last-one-wins convention.
    pub fn declare(
        &mut self,
        name: impl Into<String>,
        ty: Ty,
        span: Span,
    ) -> Result<(), CompileError> {
        let name = name.into();

        if self.entries.contains_key(&name) {
            return Err(CompileError::new(
                CompileErrorKind::DuplicateDeclaration { name },
                span,
            ));
        }

        self.entries.insert(name, ty);
        Ok(())
    }

    pub fn lookup(&self, name: &str) -> Option<Ty> {
        self.entries.get(name).copied()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every declared name, in slot order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(|s| s.as_str())
    }

    /// Every declared name and type, in slot order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, Ty)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), *v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_satisfies_every_expectation_in_both_directions() {
        assert!(Base::Unknown.satisfies(Base::Number));
        assert!(Base::Number.satisfies(Base::Unknown));
        assert!(Base::Unknown.satisfies(Base::Unknown));
    }

    #[test]
    fn distinct_known_kinds_do_not_satisfy_one_another() {
        assert!(!Base::String.satisfies(Base::Number));
        assert!(!Base::Bool.satisfies(Base::Number));
        assert!(Base::Number.satisfies(Base::Number));
    }

    #[test]
    fn optional_types_render_readably() {
        assert_eq!(Ty::NUMBER.to_string(), "Number");
        assert_eq!(Ty::optional(Base::String).to_string(), "optional String");
        assert_eq!(Ty::UNKNOWN.to_string(), "a value of unknown type");
    }

    #[test]
    fn builder_records_required_and_optional_inputs() {
        let schema = Schema::new()
            .required("age", Base::Number)
            .optional("department", Base::String);

        assert_eq!(schema.lookup("age"), Some(Ty::of(Base::Number)));
        assert_eq!(
            schema.lookup("department"),
            Some(Ty::optional(Base::String))
        );
        assert_eq!(schema.lookup("missing"), None);
    }

    #[test]
    fn declare_rejects_a_duplicate_name() {
        let mut schema = Schema::new();
        schema.declare("age", Ty::NUMBER, Span::EMPTY).unwrap();

        let err = schema
            .declare("age", Ty::STRING, Span::EMPTY)
            .expect_err("second declaration of `age` should fail");

        assert_eq!(
            err.kind,
            CompileErrorKind::DuplicateDeclaration { name: "age".into() }
        );
    }

    /// The builder follows last-one-wins, unlike `declare`.
    #[test]
    fn builder_overwrites_rather_than_failing() {
        let schema = Schema::new()
            .required("age", Base::Number)
            .required("age", Base::String);

        assert_eq!(schema.lookup("age"), Some(Ty::of(Base::String)));
        assert_eq!(schema.len(), 1);
    }
}
