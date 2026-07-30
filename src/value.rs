//! Runtime values, and the inputs supplied for one evaluation.
//!
//! The value type deliberately offers no coercion helpers. The previous
//! `num()` turned any non-numeric string into `0.0` and any absent value into
//! `0.0` as well, which meant `age GT 18` always produced an answer — including
//! for inputs where the honest answer is "this question does not typecheck".
//! Accessors here return a [`Result`] instead, and the static checker makes
//! those failures unreachable for a compiled program.
//!
//! There is also no `Error` variant. Errors used to be values that flowed
//! through the tree and coerced to `false` at the end, so an unknown function
//! or a bad field access silently became a denial rather than a diagnostic.
//! Failure is a `Result` throughout.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::error::EvalErrorKind;
use crate::types::{Base, Ty};

/// A string, an array or an object, held so that copying one is free.
///
/// Reading a name is the most common thing an expression does, and every read
/// hands back a value. When these held their contents directly, each read of a
/// string allocated and each read of an array deep-copied it — so a policy
/// mentioning `roles` three times copied the whole array three times per
/// decision. Behind an [`Arc`] a copy is a counter increment, and nothing is
/// ever mutated in place, so nothing can observe the sharing.
pub type Shared<T> = Arc<T>;

/// A value produced by evaluating an expression.
///
/// Objects use a [`BTreeMap`] so iteration order is the sorted key order rather
/// than a hash seed. Positional access such as `NTH(0) OF person` then means
/// the same thing on every run and in every process, which a decidable engine
/// needs and a `HashMap` cannot promise.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Number(f64),
    Str(Arc<str>),
    Bool(bool),
    Array(Arc<[Value]>),
    Object(Arc<BTreeMap<String, Value>>),

    /// An input that was declared optional and not supplied.
    ///
    /// Only reachable for names the schema marks optional; a missing *required*
    /// input is [`EvalErrorKind::MissingInput`], not `Null`.
    Null,
}

impl Value {
    /// Convenience for building string values.
    pub fn str(text: impl Into<Arc<str>>) -> Value {
        Value::Str(text.into())
    }

    /// Convenience for building array values.
    pub fn array(items: impl Into<Arc<[Value]>>) -> Value {
        Value::Array(items.into())
    }

    /// Convenience for building object values.
    pub fn object(fields: BTreeMap<String, Value>) -> Value {
        Value::Object(Arc::new(fields))
    }

    /// The base kind of this value.
    pub fn base(&self) -> Base {
        match self {
            Value::Number(_) => Base::Number,
            Value::Str(_) => Base::String,
            Value::Bool(_) => Base::Bool,
            Value::Array(_) => Base::Array,
            Value::Object(_) => Base::Object,
            Value::Null => Base::Unknown,
        }
    }

    /// The static type this value would have.
    pub fn ty(&self) -> Ty {
        match self {
            Value::Null => Ty::NULL,
            other => Ty::of(other.base()),
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// The number in this value, or the type that was found instead.
    ///
    /// The failure carries only the type, not a message. Describing *which*
    /// operand went wrong costs a string, and these accessors sit on the hot
    /// path of every arithmetic and comparison operator — so the description is
    /// built by the caller, and only once something has actually gone wrong.
    pub fn as_number(&self) -> Result<f64, Ty> {
        match self {
            Value::Number(n) => Ok(*n),
            other => Err(other.ty()),
        }
    }

    pub fn as_str(&self) -> Result<&str, Ty> {
        match self {
            Value::Str(s) => Ok(s),
            other => Err(other.ty()),
        }
    }

    pub fn as_bool(&self) -> Result<bool, Ty> {
        match self {
            Value::Bool(b) => Ok(*b),
            other => Err(other.ty()),
        }
    }

    pub fn as_array(&self) -> Result<&[Value], Ty> {
        match self {
            Value::Array(items) => Ok(items),
            other => Err(other.ty()),
        }
    }

    pub fn as_object(&self) -> Result<&BTreeMap<String, Value>, Ty> {
        match self {
            Value::Object(fields) => Ok(fields),
            other => Err(other.ty()),
        }
    }

    /// Structural equality, with no cross-type comparison.
    ///
    /// `STR(25)` and `25` are not equal; that comparison is rejected by the
    /// checker before it can be asked. Arrays compare element-wise and objects
    /// key-wise, both to any depth.
    pub fn equals(&self, other: &Value) -> bool {
        self == other
    }

    /// A short rendering for diagnostics and for the playground.
    pub fn display(&self) -> String {
        match self {
            Value::Number(n) => format_number(*n),
            Value::Str(s) => s.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Null => "NULL".to_string(),
            Value::Array(items) => {
                let inner: Vec<String> = items.iter().map(Value::display).collect();
                format!("[{}]", inner.join(", "))
            }
            Value::Object(fields) => {
                let inner: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", v.display()))
                    .collect();
                format!("{{{}}}", inner.join(", "))
            }
        }
    }

}

/// Builds the diagnostic for an operand that had the wrong type.
///
/// Called only on the failing path, which is why the accessors above hand back
/// a bare [`Ty`] rather than a finished message.
pub fn mismatch(what: impl Into<String>, expected: impl Into<String>, found: Ty) -> EvalErrorKind {
    EvalErrorKind::TypeMismatch {
        what: what.into(),
        expected: expected.into(),
        found: found.to_string(),
    }
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display())
    }
}

/// Renders a float the way an expression author wrote it: `25` rather than
/// `25.0`, but `3.14` unchanged.
fn format_number(n: f64) -> String {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// The values supplied for one evaluation.
///
/// Separate from the schema: the schema says what a program *may* read, this
/// says what it is being given *now*. Nothing here is carried over between
/// evaluations, which is what keeps a compiled program a pure function of its
/// inputs.
///
/// ```
/// use stellael::value::{Inputs, Value};
///
/// let inputs = Inputs::new()
///     .with("age", Value::Number(25.0))
///     .with("username", Value::str("kerim"));
///
/// assert_eq!(inputs.get("age"), Some(&Value::Number(25.0)));
/// assert_eq!(inputs.get("nope"), None);
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Inputs {
    values: BTreeMap<String, Value>,
}

impl Inputs {
    pub fn new() -> Self {
        Self {
            values: BTreeMap::new(),
        }
    }

    /// Binds a name, replacing any previous binding. Chainable.
    pub fn with(mut self, name: impl Into<String>, value: Value) -> Self {
        self.values.insert(name.into(), value);
        self
    }

    pub fn insert(&mut self, name: impl Into<String>, value: Value) -> Option<Value> {
        self.values.insert(name.into(), value)
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.values.get(name)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.values.contains_key(name)
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.values.iter().map(|(k, v)| (k.as_str(), v))
    }
}

impl FromIterator<(String, Value)> for Inputs {
    fn from_iter<T: IntoIterator<Item = (String, Value)>>(iter: T) -> Self {
        Self {
            values: iter.into_iter().collect(),
        }
    }
}

/// The values for one evaluation, in schema slot order.
///
/// [`Inputs`] is the convenient form: name a value, read it back by name. This
/// is the fast one. A compiled program has already resolved each name it reads
/// to a position, so evaluation indexes a slice instead of searching a map —
/// and a host filling one in never builds the names at all.
///
/// It is the difference between a decision that costs its evaluation and one
/// that costs twice that in rebuilding a map of strings it was about to throw
/// away.
///
/// A slot left unset reads as absent, which is an error for a required input
/// and `NULL` for an optional one — the same rule a missing name follows.
///
/// ```
/// use stellael::{Base, Engine, Row, Schema, Value};
///
/// let engine = Engine::new();
/// let schema = Schema::new()
///     .required("age", Base::Number)
///     .required("username", Base::String);
///
/// let policy = engine.compile_predicate("age GT 18", schema)?;
///
/// // Slots follow the schema's sorted order: age is 0, username is 1.
/// let mut row = policy.row();
/// row.set(0, Value::Number(25.0));
/// row.set(1, Value::str("kerim"));
///
/// assert!(policy.decide_row(&row)?);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    values: Vec<Value>,
}

impl Row {
    /// A row with `width` slots, all absent.
    pub fn new(width: usize) -> Self {
        Self {
            values: vec![Value::Null; width],
        }
    }

    /// Puts a value in a slot. Out-of-range slots are ignored, so a host that
    /// is one release ahead of its schema does not panic.
    pub fn set(&mut self, slot: u32, value: Value) {
        if let Some(existing) = self.values.get_mut(slot as usize) {
            *existing = value;
        }
    }

    /// Chainable form of [`Row::set`].
    pub fn with(mut self, slot: u32, value: Value) -> Self {
        self.set(slot, value);
        self
    }

    pub fn get(&self, slot: u32) -> Option<&Value> {
        self.values.get(slot as usize)
    }

    pub fn width(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Builds a row from named values, for a caller holding [`Inputs`].
    ///
    /// A name the schema does not declare is dropped; the checker has already
    /// refused any program that could read one.
    pub fn from_inputs(schema: &crate::types::Schema, inputs: &Inputs) -> Self {
        let mut row = Row::new(schema.len());

        for (slot, (name, _)) in schema.iter().enumerate() {
            if let Some(value) = inputs.get(name) {
                row.set(slot as u32, value.clone());
            }
        }

        row
    }
}

/// Where an evaluation reads its values from.
///
/// Both forms exist because they are good at different things: naming a value
/// is how a person writes one, and indexing a slot is how a machine should read
/// one. The program decides which it needs when a name is resolved, so nothing
/// downstream has to care.
#[derive(Debug, Clone, Copy)]
pub enum Bindings<'a> {
    Named(&'a Inputs),
    Positional(&'a Row),
}

impl<'a> Bindings<'a> {
    /// The value in `slot`, or by `name` when the bindings are named.
    pub fn read(&self, slot: Option<u32>, name: &str) -> Option<&'a Value> {
        match (self, slot) {
            (Bindings::Positional(row), Some(slot)) => row.get(slot),
            (Bindings::Positional(_), None) => None,
            (Bindings::Named(inputs), _) => inputs.get(name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_and_type_report_what_the_value_is() {
        assert_eq!(Value::Number(1.0).base(), Base::Number);
        assert_eq!(Value::str("x").base(), Base::String);
        assert_eq!(Value::Bool(true).base(), Base::Bool);
        assert_eq!(Value::array(vec![]).base(), Base::Array);
        assert_eq!(Value::object(BTreeMap::new()).base(), Base::Object);

        assert_eq!(Value::Null.ty(), Ty::NULL);
        assert_eq!(Value::Number(1.0).ty(), Ty::NUMBER);
    }

    /// The whole point of dropping `num()`: a non-numeric value reports what it
    /// actually is instead of quietly becoming `0.0`.
    #[test]
    fn accessors_report_the_type_found_instead_of_coercing() {
        assert_eq!(Value::str("abc").as_number(), Err(Ty::STRING));
        assert_eq!(Value::Null.as_number(), Err(Ty::NULL));
        assert_eq!(Value::Bool(true).as_number(), Err(Ty::BOOL));
    }

    #[test]
    fn accessors_return_the_value_when_the_type_matches() {
        assert_eq!(Value::Number(3.5).as_number().unwrap(), 3.5);
        assert_eq!(Value::str("hi").as_str().unwrap(), "hi");
        assert_eq!(Value::Bool(false).as_bool().unwrap(), false);
        assert_eq!(Value::array(vec![Value::Number(1.0)]).as_array().unwrap().len(), 1);
    }

    /// The message naming which operand went wrong is built separately, so the
    /// success path never pays for a string it does not use.
    #[test]
    fn the_diagnostic_is_built_only_from_a_failure() {
        let found = Value::str("abc").as_number().unwrap_err();

        assert_eq!(
            mismatch("the left operand of `GT`", "Number", found),
            EvalErrorKind::TypeMismatch {
                what: "the left operand of `GT`".into(),
                expected: "Number".into(),
                found: "String".into(),
            }
        );
    }

    #[test]
    fn equality_never_crosses_types() {
        assert!(!Value::Number(25.0).equals(&Value::str("25")));
        assert!(!Value::Number(1.0).equals(&Value::Bool(true)));
        assert!(!Value::Null.equals(&Value::Number(0.0)));
    }

    /// An absent value equals another absent value. The old implementation fell
    /// through to `false` here, so `missing IS NOT EQUAL missing` was `true`.
    #[test]
    fn null_equals_null() {
        assert!(Value::Null.equals(&Value::Null));
    }

    #[test]
    fn collections_compare_structurally_to_any_depth() {
        let nested = |n: f64| Value::array(vec![Value::array(vec![Value::Number(n)])]);
        assert!(nested(1.0).equals(&nested(1.0)));
        assert!(!nested(1.0).equals(&nested(2.0)));

        let object = |v: &str| {
            let mut map = BTreeMap::new();
            map.insert("k".to_string(), Value::str(v));
            Value::object(map)
        };
        assert!(object("a").equals(&object("a")));
        assert!(!object("a").equals(&object("b")));
    }

    #[test]
    fn whole_numbers_render_without_a_trailing_zero() {
        assert_eq!(Value::Number(25.0).display(), "25");
        assert_eq!(Value::Number(-3.0).display(), "-3");
        assert_eq!(Value::Number(3.14).display(), "3.14");
        assert_eq!(Value::Null.display(), "NULL");
    }

    #[test]
    fn collections_render_readably() {
        let value = Value::array(vec![Value::Number(1.0), Value::str("two")]);
        assert_eq!(value.display(), "[1, two]");

        let mut map = BTreeMap::new();
        map.insert("b".to_string(), Value::Number(2.0));
        map.insert("a".to_string(), Value::Number(1.0));
        // Sorted, not insertion-ordered.
        assert_eq!(Value::object(map).display(), "{a: 1, b: 2}");
    }

    #[test]
    fn inputs_bind_and_read_back() {
        let inputs = Inputs::new()
            .with("age", Value::Number(25.0))
            .with("name", Value::str("kerim"));

        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs.get("age"), Some(&Value::Number(25.0)));
        assert!(inputs.contains("name"));
        assert!(!inputs.contains("nope"));
    }
}
