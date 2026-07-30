//! Source locations, diagnostics and the error types of the whole pipeline.
//!
//! Every failure in StellaEL is a value, never a `panic!`. This is a hard
//! requirement rather than a style preference: the engine is compiled to
//! WebAssembly, where a panic is a trap that kills the instance without
//! leaving a usable diagnostic behind.
//!
//! The pipeline has two error phases, and they are kept apart on purpose:
//!
//! ```text
//!   source ──lex──> tokens ──parse──> AST ──check──> Program ──evaluate──> Value
//!           └──────────────── CompileError ────────┘         └─ EvalError ─┘
//! ```
//!
//! [`CompileError`] covers everything decidable by looking at the expression
//! and its declared input schema. [`EvalError`] covers the small set of
//! failures that genuinely depend on the values supplied for one evaluation.
//! A policy that compiles cannot fail for a *type* reason later.

use std::fmt;

/// A half-open byte range `[start, end)` into the original source text.
///
/// Byte offsets rather than character offsets, because that is what Rust
/// slicing takes. Use [`Span::line_col`] to get something a human can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// An empty span, for synthesised nodes with no source text behind them.
    pub const EMPTY: Span = Span { start: 0, end: 0 };

    /// The smallest span covering both inputs.
    pub fn merge(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }

    /// The source text this span covers.
    ///
    /// Yields `""` when the span does not land on character boundaries of
    /// `src`, so that rendering a diagnostic can never itself panic.
    pub fn snippet<'a>(&self, src: &'a str) -> &'a str {
        if self.end > src.len()
            || !src.is_char_boundary(self.start)
            || !src.is_char_boundary(self.end)
        {
            return "";
        }
        &src[self.start..self.end]
    }

    /// 1-based `(line, column)` of the span's start, counting columns in
    /// characters rather than bytes.
    pub fn line_col(&self, src: &str) -> (usize, usize) {
        let mut line = 1;
        let mut col = 1;

        for (offset, ch) in src.char_indices() {
            if offset >= self.start {
                break;
            }
            if ch == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }

        (line, col)
    }
}

/// Anything that stops an expression from becoming a runnable program.
#[derive(Debug, Clone, PartialEq)]
pub struct CompileError {
    pub kind: CompileErrorKind,
    pub span: Span,
}

impl CompileError {
    pub fn new(kind: CompileErrorKind, span: Span) -> Self {
        Self { kind, span }
    }

    /// Renders the error with a line/column prefix and the offending text.
    ///
    /// ```text
    /// 1:8: unknown identifier `departement` — did you mean `department`? (at `departement`)
    /// ```
    pub fn render(&self, src: &str) -> String {
        let (line, col) = self.span.line_col(src);
        let snippet = self.span.snippet(src);

        if snippet.is_empty() {
            format!("{line}:{col}: {}", self.kind)
        } else {
            format!("{line}:{col}: {} (at `{snippet}`)", self.kind)
        }
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.kind)
    }
}

impl std::error::Error for CompileError {}

/// The specific reason an expression failed to compile.
///
/// Lexical, syntactic and semantic failures share one enum because a caller
/// almost always wants to report them the same way.
#[derive(Debug, Clone, PartialEq)]
pub enum CompileErrorKind {
    /// A character that cannot begin any token.
    ///
    /// This is an error rather than something to skip. Silently dropping
    /// unrecognised input is how `2 @ 3` quietly evaluates to `2`.
    UnexpectedCharacter(char),

    /// `STR(` was opened but never closed.
    UnterminatedString,

    /// Digits that do not form a number, such as `1e`, `1.` or `1.2.3`.
    MalformedNumber(String),

    /// Input ended while something was still expected.
    UnexpectedEof { expected: &'static str },

    /// A token appeared where a different construct was required.
    UnexpectedToken {
        found: String,
        expected: &'static str,
    },

    /// A complete expression was parsed but tokens were left over.
    ///
    /// Without this check, `age GT 18 garbage` silently answers `true`.
    TrailingTokens { found: String },

    /// Two operators of the same non-associative level were chained, as in
    /// `a GT b GT c`, which has no single obvious reading.
    NonAssociative { op: String },

    /// The expression nests deeper than the configured limit.
    ///
    /// Recursive descent over unbounded nesting overflows the stack, and a
    /// stack overflow aborts the process — `catch_unwind` cannot save it.
    TooDeep { limit: usize },

    /// The expression has more nodes than the configured limit.
    TooLarge { limit: usize },

    /// A name the input schema does not declare.
    ///
    /// This is the check that stops a typo from opening a door. An unresolved
    /// identifier used to evaluate to `Null`, which made
    /// `departement IS NOT EQUAL STR(guest)` answer `true`.
    UnknownIdentifier {
        name: String,
        suggestion: Option<String>,
    },

    /// A call to a function the registry does not know.
    UnknownFunction {
        name: String,
        suggestion: Option<String>,
    },

    /// A function was called with the wrong number of arguments.
    ArityMismatch {
        name: String,
        expected: String,
        found: usize,
    },

    /// An operand had the wrong type. No implicit coercion is attempted.
    ///
    /// `"abc"` used to parse as `0.0`, so `age GT 18` answered rather than
    /// failed. In an authorization language a type error is an error.
    TypeMismatch {
        what: String,
        expected: String,
        found: String,
    },

    /// An operand may be absent and this operator has no meaning on an absent
    /// value. Guard it with `IS NOT NULL`, or use `IS EMPTY` / `NOT EMPTY`,
    /// which are defined on optional values.
    NullableOperand { what: String },

    /// A predicate was required but the expression produces another type.
    NotAPredicate { found: String },

    /// The same name was declared twice in one schema.
    DuplicateDeclaration { name: String },

    /// An alias reused a name already taken by a schema input or an earlier
    /// alias, which would make the expression's meaning depend on evaluation
    /// order.
    ShadowedName { name: String },

    /// A stored program was written by a different version of the format.
    UnsupportedFormat { found: String, expected: u32 },

    /// A stored program was compiled against a different set of functions.
    ///
    /// Rejected rather than reinterpreted: if what `GT` means has changed since
    /// the artifact was produced, evaluating it anyway would silently answer a
    /// different question than the one that was reviewed.
    RegistryMismatch { found: String, expected: String },

    /// A stored program is not shaped like one.
    MalformedArtifact { detail: String },
}

impl fmt::Display for CompileErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use CompileErrorKind::*;

        match self {
            UnexpectedCharacter(c) => write!(f, "unexpected character `{c}`"),
            UnterminatedString => write!(f, "unterminated `STR(` literal"),
            MalformedNumber(text) => write!(f, "malformed number `{text}`"),

            UnexpectedEof { expected } => {
                write!(f, "unexpected end of input, expected {expected}")
            }
            UnexpectedToken { found, expected } => {
                write!(f, "unexpected {found}, expected {expected}")
            }
            TrailingTokens { found } => {
                write!(f, "unexpected {found} after the end of the expression")
            }
            NonAssociative { op } => write!(
                f,
                "`{op}` cannot be chained; add parentheses to say which comparison happens first"
            ),
            TooDeep { limit } => write!(f, "expression nests deeper than {limit} levels"),
            TooLarge { limit } => write!(f, "expression has more than {limit} nodes"),

            UnknownIdentifier { name, suggestion } => {
                write!(f, "unknown identifier `{name}`")?;
                if let Some(s) = suggestion {
                    write!(f, " — did you mean `{s}`?")?;
                }
                Ok(())
            }
            UnknownFunction { name, suggestion } => {
                write!(f, "unknown function `{name}`")?;
                if let Some(s) = suggestion {
                    write!(f, " — did you mean `{s}`?")?;
                }
                Ok(())
            }
            ArityMismatch {
                name,
                expected,
                found,
            } => write!(f, "`{name}` takes {expected}, but {found} were given"),
            TypeMismatch {
                what,
                expected,
                found,
            } => write!(f, "{what} expects {expected}, found {found}"),
            NullableOperand { what } => write!(
                f,
                "{what} may be absent; guard it with `IS NOT NULL`, or use `IS EMPTY` / `NOT EMPTY`"
            ),
            NotAPredicate { found } => write!(
                f,
                "a policy must evaluate to Bool, but this expression is {found}"
            ),
            DuplicateDeclaration { name } => {
                write!(f, "`{name}` is declared more than once in the schema")
            }
            ShadowedName { name } => {
                write!(f, "`{name}` is already bound and cannot be reused as an alias")
            }
            UnsupportedFormat { found, expected } => write!(
                f,
                "this stored program is in format `{found}`, but this engine reads format {expected}"
            ),
            RegistryMismatch { found, expected } => write!(
                f,
                "this stored program was compiled against a different set of functions \
                 ({found}, but this engine has {expected}); recompile it from source"
            ),
            MalformedArtifact { detail } => write!(f, "malformed stored program: {detail}"),
        }
    }
}

/// A failure that depends on the values supplied for a single evaluation.
///
/// The set is deliberately small. Everything decidable from the source text
/// alone is a [`CompileError`] instead, so a compiled policy has only a
/// handful of ways to fail per request.
#[derive(Debug, Clone, PartialEq)]
pub struct EvalError {
    pub kind: EvalErrorKind,
    pub span: Span,
}

impl EvalError {
    pub fn new(kind: EvalErrorKind, span: Span) -> Self {
        Self { kind, span }
    }

    pub fn render(&self, src: &str) -> String {
        let (line, col) = self.span.line_col(src);
        format!("{line}:{col}: {}", self.kind)
    }
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.kind)
    }
}

impl std::error::Error for EvalError {}

/// The specific reason an evaluation failed.
#[derive(Debug, Clone, PartialEq)]
pub enum EvalErrorKind {
    /// The schema declares this input as required, but it was not supplied.
    ///
    /// A stateless engine cannot fetch what it was not given, so this is a
    /// caller error rather than something to paper over with a default.
    MissingInput { name: String },

    /// An input was supplied with a different type than the schema declares.
    InputTypeMismatch {
        name: String,
        expected: String,
        found: String,
    },

    /// Division or remainder by zero.
    ///
    /// Yielding `inf` instead would let a division by zero flow silently into
    /// a comparison and out the other side as an access decision.
    DivisionByZero,

    /// An arithmetic result is not a finite number — overflow, `0/0`, and so on.
    NotFinite { op: String },

    /// A field or index the value does not have.
    NoSuchField { field: String },

    /// An index expression was not a whole, in-range position.
    BadIndex { index: String },

    /// Evaluation recursed deeper than the configured limit.
    TooDeep { limit: usize },

    /// A type error survived to runtime.
    ///
    /// The static checker aims to make this unreachable for compiled programs;
    /// it exists so the evaluator stays total when driven directly.
    TypeMismatch {
        what: String,
        expected: String,
        found: String,
    },
}

impl fmt::Display for EvalErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use EvalErrorKind::*;

        match self {
            MissingInput { name } => write!(f, "required input `{name}` was not supplied"),
            InputTypeMismatch {
                name,
                expected,
                found,
            } => write!(
                f,
                "input `{name}` should be {expected}, but {found} was supplied"
            ),
            DivisionByZero => write!(f, "division by zero"),
            NotFinite { op } => write!(f, "`{op}` produced a value that is not a finite number"),
            NoSuchField { field } => write!(f, "no such field `{field}`"),
            BadIndex { index } => write!(f, "`{index}` is not a valid index"),
            TooDeep { limit } => write!(f, "evaluation nested deeper than {limit} levels"),
            TypeMismatch {
                what,
                expected,
                found,
            } => write!(f, "{what} expects {expected}, found {found}"),
        }
    }
}

/// Picks the closest candidate to `name`, if one is close enough to be worth
/// suggesting.
///
/// Comparison is case-insensitive, and the distance budget grows with the
/// length of the word so that short names do not attract noisy suggestions.
pub fn suggest<'a, I>(name: &str, candidates: I) -> Option<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let needle = name.to_lowercase();
    let budget = match needle.chars().count() {
        0..=3 => 1,
        4..=7 => 2,
        _ => 3,
    };

    let mut best: Option<(usize, &str)> = None;

    for candidate in candidates {
        let distance = edit_distance(&needle, &candidate.to_lowercase());
        if distance > budget {
            continue;
        }
        match best {
            Some((d, _)) if d <= distance => {}
            _ => best = Some((distance, candidate)),
        }
    }

    best.map(|(_, c)| c.to_string())
}

/// Levenshtein distance over `char`s, keeping only two rows in memory.
fn edit_distance(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();

    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr: Vec<usize> = vec![0; b_chars.len() + 1];

    for (i, ac) in a.chars().enumerate() {
        curr[0] = i + 1;

        for (j, bc) in b_chars.iter().enumerate() {
            let substitution = prev[j] + usize::from(ac != *bc);
            let deletion = prev[j + 1] + 1;
            let insertion = curr[j] + 1;

            curr[j + 1] = substitution.min(deletion).min(insertion);
        }

        std::mem::swap(&mut prev, &mut curr);
    }

    prev[b_chars.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_col_counts_lines_from_one() {
        let src = "age GT 18\nAND name NOT EMPTY";

        assert_eq!(Span::new(0, 3).line_col(src), (1, 1));
        assert_eq!(Span::new(4, 6).line_col(src), (1, 5));
        assert_eq!(Span::new(10, 13).line_col(src), (2, 1));
    }

    /// Columns count characters, so a multi-byte name does not shift them.
    #[test]
    fn line_col_counts_characters_not_bytes() {
        let src = "yaş GT 18";
        let gt = src.find("GT").unwrap();

        assert_eq!(Span::new(gt, gt + 2).line_col(src), (1, 5));
    }

    /// Rendering a diagnostic must never panic, even on a nonsensical span.
    /// In `yaş` the final character occupies bytes 2..4, so a span ending at 3
    /// cuts through it — the shape that used to be a slicing panic.
    #[test]
    fn snippet_of_a_bad_span_is_empty_rather_than_a_panic() {
        let src = "yaş";

        assert_eq!(Span::new(2, 3).snippet(src), "");
        assert_eq!(Span::new(3, 4).snippet(src), "");
        assert_eq!(Span::new(0, 999).snippet(src), "");

        // A span that does land on boundaries still works.
        assert_eq!(Span::new(0, 2).snippet(src), "ya");
        assert_eq!(Span::new(2, 4).snippet(src), "ş");
    }

    #[test]
    fn merge_covers_both_spans() {
        assert_eq!(Span::new(2, 5).merge(Span::new(9, 12)), Span::new(2, 12));
    }

    #[test]
    fn suggests_the_closest_declared_name() {
        let got = suggest("departement", ["department", "age", "username"]);
        assert_eq!(got.as_deref(), Some("department"));
    }

    #[test]
    fn suggestion_ignores_case() {
        assert_eq!(suggest("USERNAME", ["username"]).as_deref(), Some("username"));
    }

    /// Nothing plausible nearby yields no suggestion, rather than a wrong one.
    #[test]
    fn no_suggestion_when_nothing_is_close() {
        assert_eq!(suggest("zzzzzzzzzz", ["age", "username"]), None);
    }

    #[test]
    fn short_names_get_a_tight_budget() {
        assert_eq!(suggest("ag", ["age"]).as_deref(), Some("age"));
        assert_eq!(suggest("xyz", ["age"]), None);
    }

    #[test]
    fn edit_distance_basics() {
        assert_eq!(edit_distance("", ""), 0);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("abc", ""), 3);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("yaş", "yas"), 1);
    }

    #[test]
    fn compile_error_renders_position_and_snippet() {
        let src = "age GT departement";
        let err = CompileError::new(
            CompileErrorKind::UnknownIdentifier {
                name: "departement".into(),
                suggestion: Some("department".into()),
            },
            Span::new(7, 18),
        );

        assert_eq!(
            err.render(src),
            "1:8: unknown identifier `departement` — did you mean `department`? (at `departement`)"
        );
    }

    #[test]
    fn eval_error_renders_position() {
        let src = "10 / zero";
        let err = EvalError::new(EvalErrorKind::DivisionByZero, Span::new(0, 9));

        assert_eq!(err.render(src), "1:1: division by zero");
    }
}
