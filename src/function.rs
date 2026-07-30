//! The function and operator registry.
//!
//! Everything the language can *do* lives here. Operators are not a separate
//! concept from functions: `a EQ b`, `NOT x`, `email NOT EMPTY` and `LEN(name)`
//! are all calls, differing only in how they are written.
//!
//! Each entry carries three things the rest of the pipeline needs:
//!
//! * **Fixity and binding power**, so the parser knows how to read it.
//! * **A type rule**, so the checker can reject `age GT STR(abc)` before the
//!   policy is ever evaluated.
//! * **A body**, so the evaluator can run it.
//!
//! Keeping the three together is what stops them drifting apart. The previous
//! design declared `NOT LT` in the precedence table but never implemented it,
//! so `price NOT LT 100` parsed happily and then panicked inside the evaluator.
//!
//! # Resolving a spelling
//!
//! A spelling is resolved together with the position it was found in, because
//! the same characters can name two different operators: `-` is subtraction
//! between two operands and negation before one. The registry therefore keeps
//! prefix-position and infix-position spellings in separate tables, and the
//! parser asks for whichever matches where it currently is.
//!
//! Multi-word spellings are matched by maximal munch at whole-word boundaries.
//! Because a matcher has to pass *through* incomplete phrases to reach a
//! complete one, the registry also publishes every proper prefix through
//! [`FunctionRegistry::is_prefix`]. Without that, matching stops at `IS NOT` —
//! which is not itself a name — and never reaches `IS NOT EQUAL`.

use std::collections::{HashMap, HashSet};

use crate::error::{CompileError, CompileErrorKind, EvalErrorKind, Span};
use crate::types::{Base, Ty};
use crate::value::Value;

/// How a call is written in source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fixity {
    /// Written before its operand: `NOT active`, `-age`.
    Prefix,

    /// Written between its operands: `age GT 18`.
    Infix,

    /// Written after its operand: `email NOT EMPTY`.
    Postfix,

    /// Written with parentheses: `LEN(name)`. May also be applied to an owner
    /// with `OF`, as in `NTH(2) OF items`.
    Call,
}

impl Fixity {
    /// Whether this form is looked for where an expression may start.
    fn starts_an_expression(self) -> bool {
        matches!(self, Fixity::Prefix | Fixity::Call)
    }
}

/// How operators of equal binding power group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assoc {
    /// `a - b - c` reads as `(a - b) - c`.
    Left,

    /// `a ^ b ^ c` reads as `a ^ (b ^ c)`.
    Right,

    /// `a GT b GT c` is rejected; the author must parenthesise. A chained
    /// comparison has no single obvious reading, and quietly picking one
    /// produces a policy that does not say what it appears to say.
    None,
}

/// How many arguments a call accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arity {
    Exact(usize),
    AtLeast(usize),
}

impl Arity {
    pub fn accepts(self, count: usize) -> bool {
        match self {
            Arity::Exact(n) => count == n,
            Arity::AtLeast(n) => count >= n,
        }
    }

    /// Describes the requirement for an error message.
    pub fn describe(self) -> String {
        match self {
            Arity::Exact(1) => "1 argument".to_string(),
            Arity::Exact(n) => format!("{n} arguments"),
            Arity::AtLeast(1) => "at least 1 argument".to_string(),
            Arity::AtLeast(n) => format!("at least {n} arguments"),
        }
    }
}

/// The compile-time rule for one function.
///
/// Receives the canonical name, the argument types in order, and the span of
/// the whole call, and answers with the result type or a diagnostic.
///
/// A function pointer rather than a fixed list of parameter types, because
/// several operators are genuinely polymorphic: `EQ` relates any two values of
/// the same kind, and `GT` orders numbers or strings but nothing else.
pub type TypeRule = fn(name: &str, args: &[Ty], span: Span) -> Result<Ty, CompileError>;

/// What the evaluator does with a call.
///
/// An enum rather than an optional function pointer, so the evaluator's match
/// is exhaustive. Adding a form is then a compile error at every site that has
/// to handle it, instead of a panic on some untested input.
#[derive(Clone)]
pub enum Body {
    /// Arguments are evaluated left to right, then handed over.
    Strict(fn(&[Value]) -> Result<Value, EvalErrorKind>),

    /// Logical conjunction. The right operand is evaluated only when the left
    /// is `true`, so `is_admin AND (age GT 18)` never touches `age` for a
    /// non-admin.
    And,

    /// Logical disjunction, short-circuiting on a `true` left operand.
    Or,
}

/// One registered function or operator.
#[derive(Clone)]
pub struct Function {
    /// The name this entry is stored under, and the one used in diagnostics.
    pub canonical: &'static str,

    pub fixity: Fixity,

    /// Binding power. Higher binds tighter.
    ///
    /// Only meaningful for prefix, infix and postfix forms; a `Call` is
    /// delimited by its own parentheses and never competes for operands.
    pub bp: u8,

    pub assoc: Assoc,

    pub arity: Arity,

    pub check: TypeRule,

    pub body: Body,
}

impl Function {
    /// The minimum binding power the right operand of an infix operator is
    /// parsed with.
    ///
    /// Left- and non-associative operators exclude their own level so the left
    /// operand wins; right-associative ones include it. Deriving this from
    /// `assoc` rather than storing a second number is deliberate — the two used
    /// to be stored separately, and drifted.
    pub fn right_bp(&self) -> u8 {
        match self.assoc {
            Assoc::Right => self.bp,
            Assoc::Left | Assoc::None => self.bp.saturating_add(1),
        }
    }
}

impl std::fmt::Debug for Function {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Function")
            .field("canonical", &self.canonical)
            .field("fixity", &self.fixity)
            .field("bp", &self.bp)
            .field("assoc", &self.assoc)
            .field("arity", &self.arity)
            .finish_non_exhaustive()
    }
}

/// Every function and operator the language knows, indexed for lexing,
/// parsing, checking and evaluation.
#[derive(Clone)]
pub struct FunctionRegistry {
    /// Canonical name to definition.
    functions: HashMap<&'static str, Function>,

    /// Spellings valid where an expression may start — prefix operators and
    /// calls. Normalized (uppercase, single-spaced) to canonical name.
    leading: HashMap<String, &'static str>,

    /// Spellings valid after an operand — infix and postfix operators.
    ///
    /// Separate from `leading` so that `-` can be negation in one position and
    /// subtraction in the other.
    trailing: HashMap<String, &'static str>,

    /// Every proper prefix of a multi-word spelling.
    ///
    /// Holds `IS` and `IS NOT` for the spelling `IS NOT EQUAL`.
    prefixes: HashSet<String>,

    /// Word count of the longest registered spelling, bounding lookahead.
    max_words: usize,
}

impl FunctionRegistry {
    /// A registry holding the standard library.
    pub fn new() -> Self {
        let mut registry = Self::empty();
        crate::std_lib::install(&mut registry);
        registry
    }

    /// A registry with nothing in it, for hosts that want to choose exactly
    /// which functions a policy may call.
    pub fn empty() -> Self {
        Self {
            functions: HashMap::new(),
            leading: HashMap::new(),
            trailing: HashMap::new(),
            prefixes: HashSet::new(),
            max_words: 1,
        }
    }

    /// Registers `function` under its canonical name plus any alternative
    /// spellings.
    ///
    /// The canonical name is always accepted, so it does not need repeating in
    /// `spellings`. Which lookup table the spellings land in follows the
    /// function's fixity.
    pub fn register(&mut self, function: Function, spellings: &[&str]) {
        let canonical = function.canonical;
        let table_is_leading = function.fixity.starts_an_expression();

        for spelling in std::iter::once(&canonical).chain(spellings.iter()) {
            let words: Vec<String> = spelling.split_whitespace().map(|w| w.to_uppercase()).collect();
            if words.is_empty() {
                continue;
            }

            self.max_words = self.max_words.max(words.len());

            // Every proper prefix, so a matcher can walk through incomplete
            // phrases such as `IS NOT` on the way to `IS NOT EQUAL`.
            for end in 1..words.len() {
                self.prefixes.insert(words[..end].join(" "));
            }

            let normalized = words.join(" ");
            if table_is_leading {
                self.leading.insert(normalized, canonical);
            } else {
                self.trailing.insert(normalized, canonical);
            }
        }

        self.functions.insert(canonical, function);
    }

    /// Resolves a spelling found where an expression may start.
    pub fn resolve_leading(&self, spelling: &str) -> Option<&'static str> {
        self.leading.get(&normalize(spelling)).copied()
    }

    /// Resolves a spelling found after an operand.
    pub fn resolve_trailing(&self, spelling: &str) -> Option<&'static str> {
        self.trailing.get(&normalize(spelling)).copied()
    }

    /// The definition found where an expression may start.
    pub fn leading(&self, spelling: &str) -> Option<&Function> {
        self.resolve_leading(spelling).and_then(|c| self.get(c))
    }

    /// The definition found after an operand.
    pub fn trailing(&self, spelling: &str) -> Option<&Function> {
        self.resolve_trailing(spelling).and_then(|c| self.get(c))
    }

    pub fn get(&self, canonical: &str) -> Option<&Function> {
        self.functions.get(canonical)
    }

    /// Whether `phrase` names something in either position.
    ///
    /// Used by the lexer, which decides where a word ends before the parser
    /// knows what position it is in.
    pub fn is_spelling(&self, phrase: &str) -> bool {
        let normalized = normalize(phrase);
        self.leading.contains_key(&normalized) || self.trailing.contains_key(&normalized)
    }

    /// Whether `phrase` is an incomplete beginning of some registered spelling.
    pub fn is_prefix(&self, phrase: &str) -> bool {
        self.prefixes.contains(&normalize(phrase))
    }

    /// The word count of the longest registered spelling.
    pub fn max_words(&self) -> usize {
        self.max_words
    }

    /// Every canonical name, for "did you mean" suggestions.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.functions.keys().copied()
    }

    /// Every accepted spelling, for suggestions and for tooling.
    pub fn spellings(&self) -> impl Iterator<Item = &str> {
        self.leading
            .keys()
            .chain(self.trailing.keys())
            .map(|s| s.as_str())
    }

    pub fn len(&self) -> usize {
        self.functions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.functions.is_empty()
    }
}

impl Default for FunctionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for FunctionRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FunctionRegistry")
            .field("functions", &self.functions.len())
            .field("leading", &self.leading.len())
            .field("trailing", &self.trailing.len())
            .field("max_words", &self.max_words)
            .finish()
    }
}

/// Uppercases and collapses internal whitespace, so `is  not\nequal` and
/// `IS NOT EQUAL` are the same spelling.
fn normalize(spelling: &str) -> String {
    spelling
        .split_whitespace()
        .map(|w| w.to_uppercase())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Reports that an operand of a call had the wrong type.
pub fn type_error(
    what: impl Into<String>,
    expected: impl Into<String>,
    found: Ty,
    span: Span,
) -> CompileError {
    CompileError::new(
        CompileErrorKind::TypeMismatch {
            what: what.into(),
            expected: expected.into(),
            found: found.to_string(),
        },
        span,
    )
}

/// Reports that an operand may be absent where the operator has no meaning for
/// an absent value.
pub fn nullable_error(what: impl Into<String>, span: Span) -> CompileError {
    CompileError::new(
        CompileErrorKind::NullableOperand { what: what.into() },
        span,
    )
}

/// Checks that every argument is present and of base kind `expected`.
///
/// Shared by the arithmetic and logical rules, which all have the shape
/// "n operands, all of one known kind, none of them absent".
pub fn expect_all(name: &str, args: &[Ty], expected: Base, span: Span) -> Result<(), CompileError> {
    for (index, arg) in args.iter().enumerate() {
        let what = describe_operand(name, index, args.len());

        if arg.nullable {
            return Err(nullable_error(what, span));
        }
        if !arg.satisfies(expected) {
            return Err(type_error(what, expected.name(), *arg, span));
        }
    }

    Ok(())
}

/// Names an operand the way an author would think of it.
pub fn describe_operand(name: &str, index: usize, total: usize) -> String {
    match (total, index) {
        (1, _) => format!("the operand of `{name}`"),
        (2, 0) => format!("the left operand of `{name}`"),
        (2, 1) => format!("the right operand of `{name}`"),
        (_, i) => format!("argument {} of `{name}`", i + 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_rule(_: &str, _: &[Ty], _: Span) -> Result<Ty, CompileError> {
        Ok(Ty::BOOL)
    }

    fn dummy(canonical: &'static str, fixity: Fixity, bp: u8, assoc: Assoc) -> Function {
        Function {
            canonical,
            fixity,
            bp,
            assoc,
            arity: Arity::Exact(2),
            check: dummy_rule,
            body: Body::Strict(|_| Ok(Value::Bool(true))),
        }
    }

    #[test]
    fn resolves_every_registered_spelling_to_one_canonical_name() {
        let mut registry = FunctionRegistry::empty();
        registry.register(
            dummy("NEQ", Fixity::Infix, 40, Assoc::None),
            &["NOT EQ", "IS NOT EQUAL"],
        );

        assert_eq!(registry.resolve_trailing("NEQ"), Some("NEQ"));
        assert_eq!(registry.resolve_trailing("NOT EQ"), Some("NEQ"));
        assert_eq!(registry.resolve_trailing("IS NOT EQUAL"), Some("NEQ"));
    }

    #[test]
    fn spellings_are_case_and_whitespace_insensitive() {
        let mut registry = FunctionRegistry::empty();
        registry.register(dummy("NEQ", Fixity::Infix, 40, Assoc::None), &["IS NOT EQUAL"]);

        assert_eq!(registry.resolve_trailing("is not equal"), Some("NEQ"));
        assert_eq!(registry.resolve_trailing("Is  Not\tEqual"), Some("NEQ"));
    }

    /// The same characters can name two operators, told apart by position.
    /// This is why the tables are split: `-` is negation before an operand and
    /// subtraction between two.
    #[test]
    fn one_spelling_can_name_a_prefix_and_an_infix_operator() {
        let mut registry = FunctionRegistry::empty();
        registry.register(dummy("NEG", Fixity::Prefix, 75, Assoc::Right), &["-"]);
        registry.register(dummy("SUB", Fixity::Infix, 60, Assoc::Left), &["-"]);

        assert_eq!(registry.resolve_leading("-"), Some("NEG"));
        assert_eq!(registry.resolve_trailing("-"), Some("SUB"));
    }

    /// A postfix operator is only valid after an operand, never at the start.
    #[test]
    fn postfix_operators_are_not_valid_where_an_expression_starts() {
        let mut registry = FunctionRegistry::empty();
        registry.register(dummy("NOT_EMPTY", Fixity::Postfix, 90, Assoc::Left), &["NOT EMPTY"]);

        assert_eq!(registry.resolve_trailing("NOT EMPTY"), Some("NOT_EMPTY"));
        assert_eq!(registry.resolve_leading("NOT EMPTY"), None);
    }

    /// `IS NOT` is what a maximal-munch matcher must walk through to reach
    /// `IS NOT EQUAL`. Requiring a complete name at every step is why
    /// three-word operators used to be unreachable.
    #[test]
    fn partial_phrases_are_recorded_as_prefixes() {
        let mut registry = FunctionRegistry::empty();
        registry.register(dummy("NEQ", Fixity::Infix, 40, Assoc::None), &["IS NOT EQUAL"]);

        assert!(registry.is_prefix("IS"));
        assert!(registry.is_prefix("IS NOT"));

        // A complete name is not itself a proper prefix.
        assert!(!registry.is_prefix("IS NOT EQUAL"));

        // And a prefix does not resolve on its own.
        assert_eq!(registry.resolve_trailing("IS NOT"), None);
        assert!(!registry.is_spelling("IS NOT"));
        assert!(registry.is_spelling("IS NOT EQUAL"));
    }

    #[test]
    fn max_words_bounds_lookahead() {
        let mut registry = FunctionRegistry::empty();
        assert_eq!(registry.max_words(), 1);

        registry.register(dummy("NEQ", Fixity::Infix, 40, Assoc::None), &["IS NOT EQUAL"]);
        assert_eq!(registry.max_words(), 3);
    }

    #[test]
    fn right_binding_power_follows_associativity() {
        assert_eq!(dummy("SUB", Fixity::Infix, 60, Assoc::Left).right_bp(), 61);
        assert_eq!(dummy("POW", Fixity::Infix, 80, Assoc::Right).right_bp(), 80);
        assert_eq!(dummy("GT", Fixity::Infix, 40, Assoc::None).right_bp(), 41);
    }

    #[test]
    fn arity_describes_itself_for_diagnostics() {
        assert_eq!(Arity::Exact(1).describe(), "1 argument");
        assert_eq!(Arity::Exact(2).describe(), "2 arguments");
        assert_eq!(Arity::AtLeast(2).describe(), "at least 2 arguments");

        assert!(Arity::Exact(2).accepts(2));
        assert!(!Arity::Exact(2).accepts(3));
        assert!(Arity::AtLeast(1).accepts(9));
        assert!(!Arity::AtLeast(1).accepts(0));
    }

    #[test]
    fn operands_are_described_from_the_authors_point_of_view() {
        assert_eq!(describe_operand("GT", 0, 2), "the left operand of `GT`");
        assert_eq!(describe_operand("GT", 1, 2), "the right operand of `GT`");
        assert_eq!(describe_operand("NOT", 0, 1), "the operand of `NOT`");
        assert_eq!(describe_operand("MIN", 2, 3), "argument 3 of `MIN`");
    }

    #[test]
    fn expect_all_rejects_wrong_kinds_and_absent_values() {
        let ok = expect_all("ADD", &[Ty::NUMBER, Ty::NUMBER], Base::Number, Span::EMPTY);
        assert!(ok.is_ok());

        let wrong_kind = expect_all("ADD", &[Ty::NUMBER, Ty::STRING], Base::Number, Span::EMPTY)
            .expect_err("a string operand should be rejected");
        assert!(matches!(
            wrong_kind.kind,
            CompileErrorKind::TypeMismatch { .. }
        ));

        let nullable = expect_all(
            "ADD",
            &[Ty::optional(Base::Number), Ty::NUMBER],
            Base::Number,
            Span::EMPTY,
        )
        .expect_err("an optional operand should be rejected");
        assert!(matches!(
            nullable.kind,
            CompileErrorKind::NullableOperand { .. }
        ));

        // Unknown defers to runtime rather than failing here.
        assert!(expect_all("ADD", &[Ty::of(Base::Unknown), Ty::NUMBER], Base::Number, Span::EMPTY).is_ok());
    }
}
