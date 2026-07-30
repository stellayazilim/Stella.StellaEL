//! The boundary a host calls across.
//!
//! Everything here takes and returns JSON text, so one surface serves the
//! browser playground, a WebAssembly host and a test harness without any of
//! them agreeing on a Rust ABI.
//!
//! Every entry point answers with a JSON object, never by trapping:
//!
//! ```json
//! {"ok": true,  "value": true, "type": "Bool"}
//! {"ok": false, "error": {"phase": "compile", "message": "...", "line": 1, "column": 15}}
//! ```
//!
//! Batch evaluation is the shape that matters in practice — rendering one page
//! can need twenty decisions, and one crossing should serve all of them. A
//! failure in one set of inputs does not cost the others their answers.

use std::collections::BTreeMap;

use wasm_bindgen::prelude::*;

use crate::error::{CompileError, EvalError};
use crate::json::{parse as parse_json, Json};
use crate::program::Engine;
use crate::types::{Base, Schema, Ty};
use crate::value::{Inputs, Value};

/// Compiles `source` against `schema_json` and reports the type it produces.
///
/// Useful on its own for validating a policy as it is being written, without
/// having to supply values for it.
#[wasm_bindgen]
pub fn stella_check(source: &str, schema_json: &str) -> String {
    let schema = match schema_from_json(schema_json) {
        Ok(schema) => schema,
        Err(message) => return input_error(&message),
    };

    match Engine::new().compile(source, schema) {
        Ok(program) => Json::object([
            ("ok".to_string(), Json::Bool(true)),
            ("type".to_string(), Json::string(program.result_type().to_string())),
            ("nodes".to_string(), Json::Number(program.node_count() as f64)),
        ])
        .to_json(),
        Err(error) => compile_error(&error, source),
    }
}

/// Compiles and evaluates `source` against one set of inputs.
///
/// The schema is taken from the inputs themselves: each supplied name is
/// declared with the type of its value, and a name supplied as `null` is
/// declared optional. That makes the call self-contained, which is what a
/// playground wants; a host that already knows its schema should use
/// [`stella_evaluate_batch`] with an explicit one.
#[wasm_bindgen]
pub fn stella_evaluate(source: &str, inputs_json: &str) -> String {
    let json = match parse_json(inputs_json) {
        Ok(json) => json,
        Err(error) => return input_error(&format!("inputs are not valid JSON: {error}")),
    };

    let Some(fields) = json.as_object() else {
        return input_error("inputs must be a JSON object");
    };

    let schema = infer_schema(std::iter::once(fields));
    let inputs = inputs_from_json(fields);

    let program = match Engine::new().compile(source, schema) {
        Ok(program) => program,
        Err(error) => return compile_error(&error, source),
    };

    match program.evaluate(&inputs) {
        Ok(value) => success(&value, program.result_type()),
        Err(error) => eval_error(&error, source),
    }
}

/// Compiles once and evaluates against many sets of inputs.
///
/// `batch_json` is an array of objects. When `schema_json` is empty the schema
/// is inferred from every set together, so a name absent from some of them is
/// declared optional.
///
/// Answers with `{"ok": true, "results": [...]}`, one entry per set, each
/// either `{"ok": true, "value": ...}` or `{"ok": false, "error": {...}}`.
#[wasm_bindgen]
pub fn stella_evaluate_batch(source: &str, schema_json: &str, batch_json: &str) -> String {
    let json = match parse_json(batch_json) {
        Ok(json) => json,
        Err(error) => return input_error(&format!("the batch is not valid JSON: {error}")),
    };

    let Some(items) = json.as_array() else {
        return input_error("the batch must be a JSON array of objects");
    };

    let mut sets = Vec::with_capacity(items.len());
    for item in items {
        let Some(fields) = item.as_object() else {
            return input_error("every entry in the batch must be a JSON object");
        };
        sets.push(fields);
    }

    let schema = if schema_json.trim().is_empty() {
        infer_schema(sets.iter().copied())
    } else {
        match schema_from_json(schema_json) {
            Ok(schema) => schema,
            Err(message) => return input_error(&message),
        }
    };

    let program = match Engine::new().compile(source, schema) {
        Ok(program) => program,
        Err(error) => return compile_error(&error, source),
    };

    let batch: Vec<Inputs> = sets.iter().map(|fields| inputs_from_json(fields)).collect();

    let results: Vec<Json> = program
        .evaluate_batch(&batch)
        .iter()
        .map(|result| match result {
            Ok(value) => Json::object([
                ("ok".to_string(), Json::Bool(true)),
                ("value".to_string(), Json::from(value)),
            ]),
            Err(error) => Json::object([
                ("ok".to_string(), Json::Bool(false)),
                ("error".to_string(), error_json("evaluate", &error.render(source), error.span, source)),
            ]),
        })
        .collect();

    Json::object([
        ("ok".to_string(), Json::Bool(true)),
        ("type".to_string(), Json::string(program.result_type().to_string())),
        ("results".to_string(), Json::Array(results)),
    ])
    .to_json()
}

/// Evaluates `source` with no inputs.
///
/// Kept for the playground, which lets an expression be tried on its own.
#[wasm_bindgen]
pub fn exec_wasm(source: &str) -> String {
    stella_evaluate(source, "{}")
}

/// Reads a schema written as `{"age": "Number", "department": "String?"}`.
///
/// A trailing `?` marks an input that may be absent.
pub fn schema_from_json(text: &str) -> Result<Schema, String> {
    if text.trim().is_empty() {
        return Ok(Schema::new());
    }

    let json = parse_json(text).map_err(|e| format!("the schema is not valid JSON: {e}"))?;

    let Some(fields) = json.as_object() else {
        return Err("the schema must be a JSON object".to_string());
    };

    let mut schema = Schema::new();

    for (name, declared) in fields {
        let Some(text) = declared.as_str() else {
            return Err(format!("the type of `{name}` must be given as a string"));
        };

        let optional = text.ends_with('?');
        let base = match text.trim_end_matches('?') {
            "Number" => Base::Number,
            "String" => Base::String,
            "Bool" => Base::Bool,
            "Array" => Base::Array,
            "Object" => Base::Object,
            other => {
                return Err(format!(
                    "`{other}` is not a type; use Number, String, Bool, Array or Object"
                ))
            }
        };

        schema = if optional {
            schema.optional(name.clone(), base)
        } else {
            schema.required(name.clone(), base)
        };
    }

    Ok(schema)
}

/// Builds a schema from the values actually supplied.
///
/// A name that is absent from any set, or supplied as `null` in any of them, is
/// declared optional — the honest reading of what the host has provided.
fn infer_schema<'a>(sets: impl Iterator<Item = &'a BTreeMap<String, Json>> + Clone) -> Schema {
    let mut declared: BTreeMap<&str, Ty> = BTreeMap::new();
    let mut set_count = 0usize;
    let mut appearances: BTreeMap<&str, usize> = BTreeMap::new();

    for fields in sets {
        set_count += 1;

        for (name, value) in fields {
            *appearances.entry(name.as_str()).or_insert(0) += 1;

            let ty = match value {
                Json::Null => Ty::optional(Base::Unknown),
                Json::Bool(_) => Ty::BOOL,
                Json::Number(_) => Ty::NUMBER,
                Json::String(_) => Ty::STRING,
                Json::Array(_) => Ty::ARRAY,
                Json::Object(_) => Ty::OBJECT,
            };

            declared
                .entry(name.as_str())
                .and_modify(|existing| *existing = widen(*existing, ty))
                .or_insert(ty);
        }
    }

    let mut schema = Schema::new();
    for (name, ty) in declared {
        let missing_somewhere = appearances.get(name).copied().unwrap_or(0) < set_count;
        let nullable = ty.nullable || missing_somewhere;

        schema = if nullable {
            schema.optional(name, ty.base)
        } else {
            schema.required(name, ty.base)
        };
    }

    schema
}

/// Combines two observations of the same name across a batch.
///
/// Disagreeing kinds widen to unknown rather than picking one, so a checked
/// program does not depend on which set happened to be read first.
fn widen(a: Ty, b: Ty) -> Ty {
    let nullable = a.nullable || b.nullable;

    let base = if a.base == b.base {
        a.base
    } else if a.base == Base::Unknown {
        b.base
    } else if b.base == Base::Unknown {
        a.base
    } else {
        Base::Unknown
    };

    Ty::new(base, nullable)
}

fn inputs_from_json(fields: &BTreeMap<String, Json>) -> Inputs {
    fields
        .iter()
        .map(|(name, value)| (name.clone(), Value::from(value)))
        .collect()
}

fn success(value: &Value, ty: Ty) -> String {
    Json::object([
        ("ok".to_string(), Json::Bool(true)),
        ("value".to_string(), Json::from(value)),
        ("type".to_string(), Json::string(ty.to_string())),
    ])
    .to_json()
}

fn error_json(phase: &str, message: &str, span: crate::error::Span, source: &str) -> Json {
    let (line, column) = span.line_col(source);

    Json::object([
        ("phase".to_string(), Json::string(phase)),
        ("message".to_string(), Json::string(message)),
        ("line".to_string(), Json::Number(line as f64)),
        ("column".to_string(), Json::Number(column as f64)),
        ("start".to_string(), Json::Number(span.start as f64)),
        ("end".to_string(), Json::Number(span.end as f64)),
    ])
}

fn compile_error(error: &CompileError, source: &str) -> String {
    failure(error_json("compile", &error.render(source), error.span, source))
}

fn eval_error(error: &EvalError, source: &str) -> String {
    failure(error_json("evaluate", &error.render(source), error.span, source))
}

fn input_error(message: &str) -> String {
    failure(Json::object([
        ("phase".to_string(), Json::string("input")),
        ("message".to_string(), Json::string(message)),
    ]))
}

fn failure(error: Json) -> String {
    Json::object([
        ("ok".to_string(), Json::Bool(false)),
        ("error".to_string(), error),
    ])
    .to_json()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(json: &str, name: &str) -> Json {
        parse_json(json).unwrap().as_object().unwrap()[name].clone()
    }

    #[test]
    fn evaluates_against_inferred_inputs() {
        let out = stella_evaluate("age GT 18", r#"{"age": 25}"#);

        assert_eq!(field(&out, "ok"), Json::Bool(true));
        assert_eq!(field(&out, "value"), Json::Bool(true));
        assert_eq!(field(&out, "type"), Json::string("Bool"));
    }

    #[test]
    fn infers_every_scalar_kind() {
        let out = stella_evaluate(
            "username IS EQUAL STR(kerim) AND is_admin AND age GT 18",
            r#"{"age": 25, "username": "kerim", "is_admin": true}"#,
        );

        assert_eq!(field(&out, "value"), Json::Bool(true));
    }

    /// A value supplied as null declares an optional input, which the presence
    /// operators can then ask about.
    #[test]
    fn a_null_input_is_declared_optional() {
        let out = stella_evaluate("department IS NULL", r#"{"department": null}"#);
        assert_eq!(field(&out, "value"), Json::Bool(true));

        let out = stella_evaluate("department NOT EMPTY", r#"{"department": null}"#);
        assert_eq!(field(&out, "value"), Json::Bool(false));
    }

    #[test]
    fn a_compile_error_reports_its_position() {
        let out = stella_evaluate("age GT departement", r#"{"age": 25, "department": "x"}"#);

        assert_eq!(field(&out, "ok"), Json::Bool(false));

        let error = field(&out, "error");
        let fields = error.as_object().unwrap();
        assert_eq!(fields["phase"], Json::string("compile"));
        assert_eq!(fields["line"], Json::Number(1.0));
        assert_eq!(fields["column"], Json::Number(8.0));
        assert!(fields["message"].as_str().unwrap().contains("did you mean"));
    }

    #[test]
    fn an_evaluation_error_is_reported_rather_than_trapping() {
        let out = stella_evaluate("age / 0 GT 1", r#"{"age": 25}"#);

        assert_eq!(field(&out, "ok"), Json::Bool(false));
        let fields = field(&out, "error");
        let fields = fields.as_object().unwrap();
        assert_eq!(fields["phase"], Json::string("evaluate"));
        assert!(fields["message"].as_str().unwrap().contains("division by zero"));
    }

    /// Every shape of bad input answers with an object, never by trapping.
    #[test]
    fn malformed_requests_answer_with_an_error_object() {
        for (source, inputs) in [
            ("age GT 18", "not json"),
            ("age GT 18", "[1,2]"),
            ("", "{}"),
            ("(((", "{}"),
            ("2 @ 3", "{}"),
        ] {
            let out = stella_evaluate(source, inputs);
            assert_eq!(field(&out, "ok"), Json::Bool(false), "`{source}` / `{inputs}`");
        }
    }

    #[test]
    fn checks_a_policy_against_an_explicit_schema() {
        let out = stella_check("age GT 18", r#"{"age": "Number"}"#);

        assert_eq!(field(&out, "ok"), Json::Bool(true));
        assert_eq!(field(&out, "type"), Json::string("Bool"));
    }

    #[test]
    fn an_optional_input_is_written_with_a_question_mark() {
        let out = stella_check("department NOT EMPTY", r#"{"department": "String?"}"#);
        assert_eq!(field(&out, "ok"), Json::Bool(true));

        // Without the marker the same policy still checks, since a required
        // string can be empty too.
        let out = stella_check("department NOT EMPTY", r#"{"department": "String"}"#);
        assert_eq!(field(&out, "ok"), Json::Bool(true));

        // But ordering an optional value is refused.
        let out = stella_check("department GT STR(a)", r#"{"department": "String?"}"#);
        assert_eq!(field(&out, "ok"), Json::Bool(false));
    }

    #[test]
    fn an_unknown_type_name_in_a_schema_is_reported() {
        let out = stella_check("age GT 18", r#"{"age": "Integer"}"#);

        assert_eq!(field(&out, "ok"), Json::Bool(false));
        let fields = field(&out, "error");
        let fields = fields.as_object().unwrap();
        assert_eq!(fields["phase"], Json::string("input"));
    }

    #[test]
    fn a_batch_yields_one_result_per_entry() {
        let out = stella_evaluate_batch(
            "age GT 18",
            r#"{"age": "Number"}"#,
            r#"[{"age": 25}, {"age": 12}, {"age": 19}]"#,
        );

        assert_eq!(field(&out, "ok"), Json::Bool(true));

        let results = field(&out, "results");
        let results = results.as_array().unwrap();
        assert_eq!(results.len(), 3);

        let value = |i: usize| results[i].as_object().unwrap()["value"].clone();
        assert_eq!(value(0), Json::Bool(true));
        assert_eq!(value(1), Json::Bool(false));
        assert_eq!(value(2), Json::Bool(true));
    }

    /// One failing entry leaves the others answered.
    #[test]
    fn a_failure_in_one_entry_does_not_discard_the_others() {
        let out = stella_evaluate_batch(
            "age GT 18",
            r#"{"age": "Number"}"#,
            r#"[{"age": 25}, {}, {"age": 30}]"#,
        );

        let results = field(&out, "results");
        let results = results.as_array().unwrap();

        assert_eq!(results[0].as_object().unwrap()["ok"], Json::Bool(true));
        assert_eq!(results[1].as_object().unwrap()["ok"], Json::Bool(false));
        assert_eq!(results[2].as_object().unwrap()["ok"], Json::Bool(true));
    }

    /// A name missing from some entries is optional across the batch, so the
    /// policy is checked against what the host can actually supply.
    #[test]
    fn an_inferred_batch_schema_makes_partial_names_optional() {
        let out = stella_evaluate_batch(
            "department IS NULL",
            "",
            r#"[{"department": "sales"}, {}]"#,
        );

        let results = field(&out, "results");
        let results = results.as_array().unwrap();

        assert_eq!(results[0].as_object().unwrap()["value"], Json::Bool(false));
        assert_eq!(results[1].as_object().unwrap()["value"], Json::Bool(true));
    }

    #[test]
    fn collections_survive_the_boundary() {
        let out = stella_evaluate(
            "STR(editor) IN roles",
            r#"{"roles": ["editor", "viewer"]}"#,
        );
        assert_eq!(field(&out, "value"), Json::Bool(true));

        let out = stella_evaluate("profile.name", r#"{"profile": {"name": "Kerim"}}"#);
        assert_eq!(field(&out, "value"), Json::string("Kerim"));
    }

    #[test]
    fn widening_keeps_a_shared_kind_and_gives_up_on_a_conflict() {
        assert_eq!(widen(Ty::NUMBER, Ty::NUMBER), Ty::NUMBER);
        assert_eq!(widen(Ty::NUMBER, Ty::STRING).base, Base::Unknown);
        assert_eq!(
            widen(Ty::NUMBER, Ty::optional(Base::Unknown)),
            Ty::optional(Base::Number)
        );
    }
}
