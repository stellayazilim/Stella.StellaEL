use std::collections::HashMap;

/// Runtime value type for the Stella Expression Language.
///
/// An evaluated expression always resolves into one of these types.
/// This enum intentionally mirrors a JavaScript-like dynamic value
/// system, but with **safer and predictable coercion rules**.
///
/// Supported types:
/// - `Number(f64)`  → numeric values
/// - `Str(String)`  → string values
/// - `Bool(bool)`   → boolean values
/// - `Null`         → missing / undefined
///
/// Conversion helpers (`num()` and `bool()`) implement the exact
/// coercion rules used by the evaluator.




#[derive(Debug, Clone)]
pub enum Value {
    /// Numeric value (`f64`). Used for:
    /// - math operations (`+ - * / % ^`)
    /// - numeric comparisons (`GT`, `LT`, …)
    /// - truthiness (`!= 0`)
    Number(f64),

    /// String value (always UTF-8).
    ///
    /// Produced by `STR(...)` or from the evaluation context.
    Str(String),

    /// Boolean (`true` or `false`).
    Bool(bool),

    /// Represents missing, undefined or unbound values.
    ///
    /// Useful for:
    /// - evaluating unknown variables
    /// - defaulting
    /// - boolean coercion (always false)
    Null,

    Array(Vec<Value>),
    Object(HashMap<String, Value>),
    Error(String)
}

/// Variable environment passed into evaluation.
///
/// Example:
/// ```
/// use std::collections::HashMap;
/// use StellaEL::value::{Context, Value};
/// let mut ctx: Context = HashMap::new();
/// ctx.insert("age".into(), Value::Number(25.0));
/// ctx.insert("username".into(), Value::Str("kerim".into()));
/// ```
pub type Context = HashMap<String, Value>;

impl Value {
    /// Converts this value into a numeric (`f64`) representation.
    ///
    /// Conversion rules:
    ///
    /// - `Number(n)`           → `n`
    /// - `Str("3.14")`         → parsed value, or `0.0` on failure
    /// - `Str("hello")`        → `0.0`
    /// - `Bool(true)`          → `1.0`
    /// - `Bool(false)`         → `0.0`
    /// - `Null`                → `0.0`
    ///
    /// These rules match typical DSL expectations: non-numeric strings
    /// collapse to zero, booleans behave as 1/0.
    pub fn num(&self) -> f64 {
        match self {
            Value::Number(n) => *n,
            Value::Bool(b) => if *b { 1.0 } else { 0.0 },
            Value::Str(_) => f64::NAN,
            Value::Array(arr) => arr.len() as f64,
            Value::Object(map) => map.len() as f64,
            Value::Error(_) => f64::NAN,
            Value::Null => 0.0, // <-- EKLENDİ
        }
    }


    /// Converts this value into a boolean (`bool`) representation.
    ///
    /// Conversion rules:
    ///
    /// - `Bool(b)`             → `b`
    /// - `Number(n)`           → `n != 0.0`
    /// - `Str(s)`              → `!s.is_empty()`
    /// - `Null`                → `false`
    ///
    /// These semantics closely match many expression languages
    /// (truthiness rules: empty string → false, non-zero number → true).
    pub fn bool(&self) -> bool {
        match self {
            Value::Bool(b) => *b,
            Value::Number(n) => *n != 0.0,
            Value::Str(s) => !s.is_empty(),
            Value::Array(arr) => !arr.is_empty(),
            Value::Object(map) => !map.is_empty(),
            Value::Error(_) => false,
            Value::Null => false, // <-- EKLENDİ
        }
    }


    /// Strict equality comparison.
    ///
    /// Rules:
    ///
    /// - Number == Number      → numeric equality
    /// - Str == Str            → string equality
    /// - Bool == Bool          → boolean equality
    /// - *Different types*     → always `false`
    ///
    /// This is intentionally strict — no cross-type coercion.
    pub fn equals(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Number(a), Value::Number(b)) => a == b,
            (Value::Str(a),    Value::Str(b))    => a == b,
            (Value::Bool(a),   Value::Bool(b))   => a == b,

            // null == null
            (Value::Null, Value::Null) => true,

            // error == anything => false
            (Value::Error(_), _) => false,
            (_, Value::Error(_)) => false,

            // deep array compare
            (Value::Array(a), Value::Array(b)) => {
                if a.len() != b.len() {
                    return false;
                }
                for (x, y) in a.iter().zip(b) {
                    if !x.equals(y) {
                        return false;
                    }
                }
                true
            }

            // deep object compare (unordered)
            (Value::Object(a), Value::Object(b)) => {
                if a.len() != b.len() {
                    return false;
                }

                for (k, v1) in a.iter() {
                    match b.get(k) {
                        Some(v2) => {
                            if !v1.equals(v2) {
                                return false;
                            }
                        }
                        None => return false,
                    }
                }

                true
            }

            // other -> false
            _ => false,
        }
    }


    pub fn is_truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => *n != 0.0,
            Value::Str(s) => !s.is_empty(),
            Value::Array(arr) => !arr.is_empty(),
            Value::Object(map) => !map.is_empty(),
            Value::Error(_) => false, // veya error propagate edebilirsin
        }
    }
    pub fn to_string_value(&self) -> String {
        match self {
            Value::Str(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Array(_) => "<array>".into(),
            Value::Object(_) => "<object>".into(),
            Value::Error(msg) => format!("<error: {msg}>"),
            Value::Null => "null".into(), // <-- EKLENDİ
        }
    }

}



