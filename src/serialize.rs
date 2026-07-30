//! Storing a compiled program, and loading one back.
//!
//! A [`Program`] is a checked syntax tree plus the schema it was checked
//! against. Both are plain data, so a program can be written out, kept in a
//! database or shipped to another machine, and evaluated later without ever
//! seeing the source text again:
//!
//! ```text
//!   AGE GT 18 AND GENDER EQ STR(m)      ──compile──> artifact  (once)
//!   artifact ──load──> Program ──evaluate──> decision          (many times)
//! ```
//!
//! # This is not a speed optimisation
//!
//! Loading does skip lexing and parsing, which are about 83% of what compiling
//! costs. It does not come out ahead, because the JSON decode that replaces
//! them costs more than they did — a node becomes a map of owned strings, where
//! the lexer and parser barely allocate at all. Measured end to end, loading a
//! stored program is roughly **half the speed** of compiling the same policy
//! from source.
//!
//! [`crate::binary`] is the form to reach for when that matters: it loads about
//! three times faster than compiling, and six times faster than this. Use this
//! one when being able to read and diff the artifact is worth more than the
//! microseconds — and for the reasons to store a program at all, which do not
//! depend on speed either way:
//!
//! * **Distribution.** Compiled policies can be shipped to servers and to the
//!   browser as a bundle, without sending source or a compiler.
//! * **Auditability.** An artifact is exactly what was reviewed and approved.
//!   It can be hashed, signed, and logged next to the decision it produced.
//! * **Authoring without text.** A policy can be built as a tree by an editor
//!   that never emits source at all — which is what makes the tree, rather than
//!   the text, the thing the system actually stores.
//!
//! # What loading does not assume
//!
//! An artifact is data from outside, so loading treats it as a claim rather
//! than a fact. Names are resolved against the registry again, arity and types
//! are checked again, and the size and depth limits are applied again. Only
//! then does it become a `Program`.
//!
//! That matters because the parser is no longer the only thing that can produce
//! a tree. When a tree can also arrive from an editor or a file, the checker —
//! not the parser — is what guarantees the tree is sound.
//!
//! # Version fences
//!
//! Every artifact records the format version and a fingerprint of the function
//! set it was compiled against. A mismatch is refused rather than reinterpreted:
//! if what `GT` means has changed, evaluating an old artifact anyway would
//! silently answer a different question than the one that was approved.
//!
//! Precedence deliberately does not appear in the fingerprint. Binding powers
//! are already baked into the shape of the tree, so an artifact is immune to
//! later changes in them.

use crate::ast::{Expr, ExprKind};
use crate::error::{CompileError, CompileErrorKind, Span};
use crate::function::FunctionRegistry;
use crate::json::{parse as parse_json, Json};
use crate::program::{Engine, Program};
use crate::types::{Base, Schema, Ty};

/// The artifact format this engine reads and writes.
pub const FORMAT_VERSION: u32 = 1;

/// How deeply a stored tree may nest while being decoded.
///
/// Applied during decoding, before the program's own limits, so a hand-written
/// artifact cannot overflow the stack on the way in.
///
/// Sits between the two limits that surround it: comfortably above the depth a
/// program is allowed to have, and comfortably below what the JSON reader
/// accepts — otherwise whichever guard fired first would make this one
/// unreachable.
const MAX_DECODE_DEPTH: usize = 128;

impl Program {
    /// Writes this program out as a self-contained artifact.
    pub fn to_artifact(&self) -> String {
        self.to_artifact_json().to_json()
    }

    fn to_artifact_json(&self) -> Json {
        Json::object([
            ("stellael".to_string(), Json::Number(FORMAT_VERSION as f64)),
            ("registry".to_string(), Json::string(self.registry_fingerprint())),
            ("source".to_string(), Json::string(self.source())),
            ("type".to_string(), Json::string(self.result_type().to_string())),
            ("schema".to_string(), encode_schema(self.schema())),
            ("ast".to_string(), encode(self.expr())),
        ])
    }
}

impl Engine {
    /// Reads an artifact written by [`Program::to_artifact`].
    ///
    /// The tree is checked against its schema again before it becomes a
    /// program, so an artifact that has been edited or produced by something
    /// other than the parser cannot smuggle an unsound tree into the evaluator.
    pub fn load_artifact(&self, artifact: &str) -> Result<Program, CompileError> {
        let json = parse_json(artifact).map_err(|e| malformed(format!("{e}")))?;

        let fields = json
            .as_object()
            .ok_or_else(|| malformed("expected a JSON object"))?;

        match fields.get("stellael") {
            Some(Json::Number(n)) if *n == FORMAT_VERSION as f64 => {}
            Some(other) => {
                return Err(CompileError::new(
                    CompileErrorKind::UnsupportedFormat {
                        found: other.to_json(),
                        expected: FORMAT_VERSION,
                    },
                    Span::EMPTY,
                ))
            }
            None => return Err(malformed("no `stellael` format version")),
        }

        let expected = fingerprint(self.registry());
        match fields.get("registry").and_then(Json::as_str) {
            Some(found) if found == expected => {}
            Some(found) => {
                return Err(CompileError::new(
                    CompileErrorKind::RegistryMismatch {
                        found: found.to_string(),
                        expected,
                    },
                    Span::EMPTY,
                ))
            }
            None => return Err(malformed("no `registry` fingerprint")),
        }

        let schema = fields
            .get("schema")
            .ok_or_else(|| malformed("no `schema`"))
            .and_then(decode_schema)?;

        let ast = fields
            .get("ast")
            .ok_or_else(|| malformed("no `ast`"))
            .and_then(|json| decode(json, self.registry(), 0))?;

        let source = fields
            .get("source")
            .and_then(Json::as_str)
            .unwrap_or_default();

        self.adopt(source, ast, schema)
    }
}

/// A short fingerprint of the functions an engine knows.
///
/// Only the set of canonical names, since that is what an artifact refers to.
/// Not a security measure — loading re-checks the tree regardless — but a fence
/// against evaluating a tree whose names no longer mean what they did.
pub fn fingerprint(registry: &FunctionRegistry) -> String {
    let mut names: Vec<&str> = registry.names().collect();
    names.sort_unstable();

    // FNV-1a, which is plenty for telling one function set from another.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in names.join(",").bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }

    format!("{hash:016x}")
}

fn malformed(detail: impl Into<String>) -> CompileError {
    CompileError::new(
        CompileErrorKind::MalformedArtifact {
            detail: detail.into(),
        },
        Span::EMPTY,
    )
}

fn encode_schema(schema: &Schema) -> Json {
    let mut entries: Vec<(String, Json)> = schema
        .iter()
        .map(|(name, ty)| {
            let text = format!("{}{}", base_name(ty.base), if ty.nullable { "?" } else { "" });
            (name.to_string(), Json::string(text))
        })
        .collect();

    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Json::object(entries)
}

fn decode_schema(json: &Json) -> Result<Schema, CompileError> {
    let fields = json
        .as_object()
        .ok_or_else(|| malformed("`schema` must be an object"))?;

    let mut schema = Schema::new();

    for (name, declared) in fields {
        let text = declared
            .as_str()
            .ok_or_else(|| malformed(format!("the type of `{name}` must be a string")))?;

        let nullable = text.ends_with('?');
        let base = base_from_name(text.trim_end_matches('?'))
            .ok_or_else(|| malformed(format!("`{text}` is not a type")))?;

        schema.declare(name.clone(), Ty::new(base, nullable), Span::EMPTY)?;
    }

    Ok(schema)
}

fn base_name(base: Base) -> &'static str {
    match base {
        Base::Number => "Number",
        Base::String => "String",
        Base::Bool => "Bool",
        Base::Array => "Array",
        Base::Object => "Object",
        Base::Unknown => "Unknown",
    }
}

fn base_from_name(name: &str) -> Option<Base> {
    match name {
        "Number" => Some(Base::Number),
        "String" => Some(Base::String),
        "Bool" => Some(Base::Bool),
        "Array" => Some(Base::Array),
        "Object" => Some(Base::Object),
        "Unknown" => Some(Base::Unknown),
        _ => None,
    }
}

/// Writes one node.
///
/// Keys are short because an artifact is stored and shipped rather than read:
/// `k` is the kind, `v` the value, `s` the source span.
fn encode(expr: &Expr) -> Json {
    let mut fields: Vec<(String, Json)> = match &expr.kind {
        ExprKind::Number(n) => vec![
            ("k".into(), Json::string("num")),
            ("v".into(), Json::Number(*n)),
        ],
        ExprKind::Str(s) => vec![
            ("k".into(), Json::string("str")),
            ("v".into(), Json::string(s.as_ref())),
        ],
        ExprKind::Bool(b) => vec![
            ("k".into(), Json::string("bool")),
            ("v".into(), Json::Bool(*b)),
        ],
        ExprKind::Null => vec![("k".into(), Json::string("null"))],
        ExprKind::Ident(name) | ExprKind::Input { name, .. } => vec![
            ("k".into(), Json::string("id")),
            ("v".into(), Json::string(name)),
        ],
        ExprKind::Array(items) => vec![
            ("k".into(), Json::string("arr")),
            ("v".into(), Json::Array(items.iter().map(encode).collect())),
        ],
        ExprKind::Object(entries) => vec![
            ("k".into(), Json::string("obj")),
            (
                "v".into(),
                Json::Array(
                    entries
                        .iter()
                        .map(|(key, value)| {
                            Json::Array(vec![Json::string(key), encode(value)])
                        })
                        .collect(),
                ),
            ),
        ],
        ExprKind::Field { object, field } => vec![
            ("k".into(), Json::string("field")),
            ("o".into(), encode(object)),
            ("f".into(), Json::string(field)),
        ],
        ExprKind::Call { name, spelling, args } => vec![
            ("k".into(), Json::string("call")),
            ("n".into(), Json::string(*name)),
            ("sp".into(), Json::string(spelling)),
            ("a".into(), Json::Array(args.iter().map(encode).collect())),
        ],
        ExprKind::Alias { name, value } => vec![
            ("k".into(), Json::string("alias")),
            ("n".into(), Json::string(name)),
            ("v".into(), encode(value)),
        ],
        ExprKind::Sequence(steps) => vec![
            ("k".into(), Json::string("seq")),
            ("v".into(), Json::Array(steps.iter().map(encode).collect())),
        ],
    };

    // Spans are only worth storing when there is source text to point into.
    if expr.span != Span::EMPTY {
        fields.push((
            "s".into(),
            Json::Array(vec![
                Json::Number(expr.span.start as f64),
                Json::Number(expr.span.end as f64),
            ]),
        ));
    }

    Json::object(fields)
}

/// Reads one node, resolving every call against `registry`.
///
/// A tree that names a function this engine does not have is refused here,
/// which is what keeps `ExprKind::Call::name` a name the evaluator can rely on.
fn decode(json: &Json, registry: &FunctionRegistry, depth: usize) -> Result<Expr, CompileError> {
    if depth > MAX_DECODE_DEPTH {
        return Err(CompileError::new(
            CompileErrorKind::TooDeep {
                limit: MAX_DECODE_DEPTH,
            },
            Span::EMPTY,
        ));
    }

    let fields = json
        .as_object()
        .ok_or_else(|| malformed("every node must be an object"))?;

    let kind = fields
        .get("k")
        .and_then(Json::as_str)
        .ok_or_else(|| malformed("a node without a `k` kind"))?;

    let span = match fields.get("s") {
        Some(Json::Array(bounds)) if bounds.len() == 2 => match (&bounds[0], &bounds[1]) {
            (Json::Number(start), Json::Number(end)) => Span::new(*start as usize, *end as usize),
            _ => Span::EMPTY,
        },
        _ => Span::EMPTY,
    };

    let value = || {
        fields
            .get("v")
            .ok_or_else(|| malformed(format!("a `{kind}` node without a `v` value")))
    };

    let text = |key: &str| -> Result<String, CompileError> {
        fields
            .get(key)
            .and_then(Json::as_str)
            .map(str::to_string)
            .ok_or_else(|| malformed(format!("a `{kind}` node without a `{key}` string")))
    };

    let expr_kind = match kind {
        "num" => match value()? {
            Json::Number(n) => ExprKind::Number(*n),
            _ => return Err(malformed("`num` needs a number")),
        },
        "str" => ExprKind::Str(text("v")?.into()),
        "bool" => match value()? {
            Json::Bool(b) => ExprKind::Bool(*b),
            _ => return Err(malformed("`bool` needs a boolean")),
        },
        "null" => ExprKind::Null,
        "id" => ExprKind::Ident(text("v")?),

        "arr" => {
            let items = value()?
                .as_array()
                .ok_or_else(|| malformed("`arr` needs an array"))?;
            ExprKind::Array(decode_all(items, registry, depth)?)
        }

        "obj" => {
            let entries = value()?
                .as_array()
                .ok_or_else(|| malformed("`obj` needs an array of pairs"))?;

            let mut decoded = Vec::with_capacity(entries.len());
            for entry in entries {
                let pair = entry
                    .as_array()
                    .filter(|pair| pair.len() == 2)
                    .ok_or_else(|| malformed("every object entry must be a [key, value] pair"))?;

                let key = pair[0]
                    .as_str()
                    .ok_or_else(|| malformed("an object key must be a string"))?;

                decoded.push((key.to_string(), decode(&pair[1], registry, depth + 1)?));
            }

            ExprKind::Object(decoded)
        }

        "field" => {
            let object = fields
                .get("o")
                .ok_or_else(|| malformed("`field` needs an `o` object"))?;

            ExprKind::Field {
                object: Box::new(decode(object, registry, depth + 1)?),
                field: text("f")?,
            }
        }

        "call" => {
            let name = text("n")?;

            let function = registry.get(&name).ok_or_else(|| {
                CompileError::new(
                    CompileErrorKind::UnknownFunction {
                        suggestion: crate::error::suggest(&name, registry.names()),
                        name,
                    },
                    span,
                )
            })?;

            let args = fields
                .get("a")
                .and_then(Json::as_array)
                .ok_or_else(|| malformed("`call` needs an `a` argument list"))?;

            ExprKind::Call {
                name: function.canonical,
                spelling: text("sp").unwrap_or_else(|_| function.canonical.to_string()),
                args: decode_all(args, registry, depth)?,
            }
        }

        "alias" => ExprKind::Alias {
            name: text("n")?,
            value: Box::new(decode(value()?, registry, depth + 1)?),
        },

        "seq" => {
            let steps = value()?
                .as_array()
                .ok_or_else(|| malformed("`seq` needs an array"))?;
            ExprKind::Sequence(decode_all(steps, registry, depth)?)
        }

        other => return Err(malformed(format!("`{other}` is not a node kind"))),
    };

    Ok(Expr::new(expr_kind, span))
}

fn decode_all(
    items: &[Json],
    registry: &FunctionRegistry,
    depth: usize,
) -> Result<Vec<Expr>, CompileError> {
    items
        .iter()
        .map(|item| decode(item, registry, depth + 1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{Inputs, Value};

    fn schema() -> Schema {
        Schema::new()
            .required("AGE", Base::Number)
            .required("GENDER", Base::String)
    }

    fn inputs(age: f64, gender: &str) -> Inputs {
        Inputs::new()
            .with("AGE", Value::Number(age))
            .with("GENDER", Value::str(gender))
    }

    const POLICY: &str = "AGE GT 18 AND GENDER EQ STR(m)";

    #[test]
    fn a_stored_program_decides_the_same_way_as_the_one_it_came_from() {
        let engine = Engine::new();
        let original = engine.compile_predicate(POLICY, schema()).unwrap();

        let artifact = original.to_artifact();
        let loaded = engine.load_artifact(&artifact).unwrap();

        for (age, gender, expected) in [
            (25.0, "m", true),
            (25.0, "f", false),
            (12.0, "m", false),
            (19.0, "m", true),
        ] {
            let supplied = inputs(age, gender);
            assert_eq!(loaded.decide(&supplied).unwrap(), expected);
            assert_eq!(
                loaded.decide(&supplied).unwrap(),
                original.decide(&supplied).unwrap()
            );
        }
    }

    #[test]
    fn an_artifact_round_trips_unchanged() {
        let engine = Engine::new();
        let program = engine.compile_predicate(POLICY, schema()).unwrap();

        let once = program.to_artifact();
        let twice = engine.load_artifact(&once).unwrap().to_artifact();

        assert_eq!(once, twice);
    }

    #[test]
    fn an_artifact_carries_its_schema_and_result_type() {
        let engine = Engine::new();
        let program = engine.compile_predicate(POLICY, schema()).unwrap();
        let loaded = engine.load_artifact(&program.to_artifact()).unwrap();

        assert_eq!(loaded.result_type(), Ty::BOOL);
        assert_eq!(loaded.schema().lookup("AGE"), Some(Ty::NUMBER));
        assert_eq!(loaded.schema().lookup("GENDER"), Some(Ty::STRING));
    }

    #[test]
    fn optional_inputs_survive_the_round_trip() {
        let engine = Engine::new();
        let schema = Schema::new().optional("department", Base::String);
        let program = engine
            .compile_predicate("department NOT EMPTY", schema)
            .unwrap();

        let loaded = engine.load_artifact(&program.to_artifact()).unwrap();

        assert_eq!(
            loaded.schema().lookup("department"),
            Some(Ty::optional(Base::String))
        );
        assert_eq!(loaded.decide(&Inputs::new()).unwrap(), false);
    }

    /// Every shape the language can express has to survive being written out.
    #[test]
    fn every_kind_of_node_round_trips() {
        let engine = Engine::new();
        let schema = Schema::new()
            .required("age", Base::Number)
            .required("roles", Base::Array)
            .required("profile", Base::Object);

        for source in [
            "age GT 18",
            "NOT (age GT 18)",
            "-age + 2 * 3 ^ 2",
            "age NOT LT 18",
            "STR(a) IN roles",
            "profile.name IS EQUAL STR(x)",
            "roles.0 IS EQUAL STR(x)",
            "[1, 2, 3] IS EQUAL roles",
            "{k: 1} IS EQUAL profile",
            "NTH(1) OF roles IS EQUAL STR(x)",
            "LEN(roles) AS n; n GT 0",
            "TRUE AND FALSE",
            "age IS NOT NULL",
        ] {
            let program = engine
                .compile(source, schema.clone())
                .unwrap_or_else(|e| panic!("`{source}` should compile: {e}"));

            let loaded = engine
                .load_artifact(&program.to_artifact())
                .unwrap_or_else(|e| panic!("`{source}` should load: {e}"));

            assert_eq!(
                loaded.to_artifact(),
                program.to_artifact(),
                "`{source}` changed on the way through"
            );
        }
    }

    /// Spans survive, so a diagnostic from a loaded program still points at the
    /// text the policy was written as.
    #[test]
    fn diagnostics_still_point_at_the_original_source() {
        let engine = Engine::new();
        let source = "AGE GT 18 AND 1 / 0 GT 2";
        let program = engine.compile_predicate(source, schema()).unwrap();

        let loaded = engine.load_artifact(&program.to_artifact()).unwrap();
        let err = loaded.decide(&inputs(25.0, "m")).unwrap_err();

        assert_eq!(err.span.snippet(loaded.source()), "1 / 0");
        assert_eq!(err.render(loaded.source()), "1:15: division by zero");
    }

    /// The tree is checked again on the way in, so an artifact that has been
    /// edited into something unsound is refused rather than evaluated.
    #[test]
    fn a_tampered_artifact_is_rejected_by_the_checker() {
        let engine = Engine::new();
        let program = engine.compile_predicate(POLICY, schema()).unwrap();

        // Compare the string `GENDER` against the number 18.
        let tampered = program
            .to_artifact()
            .replace(r#"{"k":"num","s":[7,9],"v":18}"#, r#"{"k":"id","v":"GENDER"}"#);
        assert_ne!(tampered, program.to_artifact(), "the edit should apply");

        let err = engine
            .load_artifact(&tampered)
            .expect_err("a string does not order against a number");
        assert!(matches!(err.kind, CompileErrorKind::TypeMismatch { .. }));
    }

    #[test]
    fn an_artifact_naming_an_undeclared_input_is_rejected() {
        let engine = Engine::new();
        let program = engine.compile_predicate(POLICY, schema()).unwrap();

        let tampered = program.to_artifact().replace(r#""v":"AGE""#, r#""v":"AGEE""#);
        let err = engine.load_artifact(&tampered).expect_err("`AGEE` is undeclared");

        assert!(matches!(
            err.kind,
            CompileErrorKind::UnknownIdentifier { .. }
        ));
    }

    #[test]
    fn an_artifact_naming_an_unknown_function_is_rejected() {
        let engine = Engine::new();
        let program = engine.compile_predicate(POLICY, schema()).unwrap();

        let tampered = program.to_artifact().replace(r#""n":"GT""#, r#""n":"NOPE""#);
        let err = engine.load_artifact(&tampered).expect_err("`NOPE` is not a function");

        assert!(matches!(err.kind, CompileErrorKind::UnknownFunction { .. }));
    }

    #[test]
    fn an_artifact_with_the_wrong_arity_is_rejected() {
        let engine = Engine::new();
        let program = engine.compile_predicate(POLICY, schema()).unwrap();

        // Drop an argument from the `GT` call.
        let tampered = program.to_artifact().replace(
            r#""a":[{"k":"id","s":[0,3],"v":"AGE"},{"k":"num","s":[7,9],"v":18}]"#,
            r#""a":[{"k":"id","s":[0,3],"v":"AGE"}]"#,
        );
        assert_ne!(tampered, program.to_artifact(), "the edit should apply");

        let err = engine.load_artifact(&tampered).expect_err("`GT` takes two operands");
        assert!(matches!(err.kind, CompileErrorKind::ArityMismatch { .. }));
    }

    #[test]
    fn an_artifact_from_another_format_version_is_refused() {
        let engine = Engine::new();
        let program = engine.compile_predicate(POLICY, schema()).unwrap();

        let tampered = program.to_artifact().replace(r#""stellael":1"#, r#""stellael":99"#);
        let err = engine.load_artifact(&tampered).expect_err("format 99 is not this one");

        assert!(matches!(err.kind, CompileErrorKind::UnsupportedFormat { .. }));
    }

    /// If what the names mean has changed, an old artifact is refused rather
    /// than quietly answering a different question.
    #[test]
    fn an_artifact_from_another_function_set_is_refused() {
        let engine = Engine::new();
        let program = engine.compile_predicate(POLICY, schema()).unwrap();

        let tampered = program
            .to_artifact()
            .replace(&fingerprint(engine.registry()), "0000000000000000");

        let err = engine.load_artifact(&tampered).expect_err("the fingerprint disagrees");
        assert!(matches!(err.kind, CompileErrorKind::RegistryMismatch { .. }));
    }

    #[test]
    fn the_fingerprint_follows_the_function_set() {
        let full = FunctionRegistry::new();
        let empty = FunctionRegistry::empty();

        assert_eq!(fingerprint(&full), fingerprint(&FunctionRegistry::new()));
        assert_ne!(fingerprint(&full), fingerprint(&empty));
    }

    #[test]
    fn malformed_artifacts_are_reported_rather_than_panicking() {
        let engine = Engine::new();

        for artifact in [
            "",
            "null",
            "{}",
            r#"{"stellael":1}"#,
            r#"{"stellael":1,"registry":"x"}"#,
            r#"{"stellael":1,"registry":"x","schema":{},"ast":{}}"#,
            r#"{"stellael":1,"registry":"x","schema":[],"ast":{"k":"num","v":1}}"#,
        ] {
            let err = engine.load_artifact(artifact);
            assert!(err.is_err(), "`{artifact}` should not load");
        }
    }

    /// A tree nested past the decoder's own guard is refused before it can
    /// overflow the stack on the way in.
    #[test]
    fn a_deeply_nested_artifact_is_refused_while_decoding() {
        let engine = Engine::new();
        let registry = fingerprint(engine.registry());

        // Deeper than the decoder allows, but still shallow enough that the
        // JSON reader hands the tree over rather than refusing it first.
        let mut ast = r#"{"k":"num","v":1}"#.to_string();
        for _ in 0..200 {
            ast = format!(r#"{{"k":"call","n":"NEG","sp":"-","a":[{ast}]}}"#);
        }

        let artifact = format!(
            r#"{{"stellael":1,"registry":"{registry}","source":"","schema":{{}},"ast":{ast}}}"#
        );

        let err = engine.load_artifact(&artifact).expect_err("400 levels is too deep");
        assert!(matches!(err.kind, CompileErrorKind::TooDeep { .. }));
    }

    /// The point of storing a tree: a policy can be authored as one, with no
    /// source text anywhere.
    #[test]
    fn a_tree_written_by_hand_loads_without_any_source_text() {
        let engine = Engine::new();
        let registry = fingerprint(engine.registry());

        // AGE GT 18 AND GENDER EQ STR(m), as an editor might emit it.
        let artifact = format!(
            r#"{{
                "stellael": 1,
                "registry": "{registry}",
                "schema": {{"AGE": "Number", "GENDER": "String"}},
                "ast": {{
                    "k": "call", "n": "AND", "sp": "AND", "a": [
                        {{"k": "call", "n": "GT", "sp": "GT", "a": [
                            {{"k": "id", "v": "AGE"}},
                            {{"k": "num", "v": 18}}
                        ]}},
                        {{"k": "call", "n": "EQ", "sp": "EQ", "a": [
                            {{"k": "id", "v": "GENDER"}},
                            {{"k": "str", "v": "m"}}
                        ]}}
                    ]
                }}
            }}"#
        );

        let program = engine.load_artifact(&artifact).unwrap();

        assert_eq!(program.result_type(), Ty::BOOL);
        assert_eq!(program.decide(&inputs(25.0, "m")).unwrap(), true);
        assert_eq!(program.decide(&inputs(25.0, "f")).unwrap(), false);
        assert_eq!(program.decide(&inputs(12.0, "m")).unwrap(), false);
    }

    /// A program at the engine's maximum depth has to survive being written
    /// out and read back, which needs the JSON reader's own nesting limit to
    /// clear roughly three levels per tree level.
    #[test]
    fn a_program_at_the_depth_limit_still_round_trips() {
        let engine = Engine::new();
        let depth = engine.limits().max_depth;

        // Each `NOT (...)` adds two levels, so stay just inside the limit.
        let levels = depth / 2 - 2;
        let source = format!("{}age GT 18{}", "NOT (".repeat(levels), ")".repeat(levels));

        let schema = Schema::new().required("age", Base::Number);
        let program = engine.compile(&source, schema).unwrap();

        let loaded = engine.load_artifact(&program.to_artifact()).unwrap();
        assert_eq!(loaded.to_artifact(), program.to_artifact());
    }
}
