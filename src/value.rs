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
}

/// Variable environment passed into evaluation.
///
/// Example:
/// ```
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
            Value::Str(s) => s.parse::<f64>().unwrap_or(0.0),
            Value::Bool(b) => if *b { 1.0 } else { 0.0 },
            Value::Null => 0.0,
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
            Value::Null => false,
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
            _ => false,
        }
    }
}



#[cfg(test)]
mod tests {
    use super::*;


    // region num() TESTS


    /// Ensures `num()` returns the same numeric value for `Value::Number`.
    #[test]
    fn test_num_from_number() {
        let v = Value::Number(42.5);
        assert_eq!(v.num(), 42.5);
    }

    /// Confirms that numeric strings are parsed into floating-point numbers.
    ///
    /// `"3.14"` → `3.14`
    #[test]
    fn test_num_from_string_parse_success() {
        let v = Value::Str("3.14".into());
        assert_eq!(v.num(), 3.14);
    }

    /// Ensures non-numeric strings default to `0.0` when parsed as numbers.
    ///
    /// `"abc"` → `0.0`
    #[test]
    fn test_num_from_string_parse_fail() {
        let v = Value::Str("abc".into());
        assert_eq!(v.num(), 0.0);
    }

    /// Verifies that `Bool(true)` is coerced into `1.0`.
    #[test]
    fn test_num_from_bool_true() {
        let v = Value::Bool(true);
        assert_eq!(v.num(), 1.0);
    }

    /// Verifies that `Bool(false)` is coerced into `0.0`.
    #[test]
    fn test_num_from_bool_false() {
        let v = Value::Bool(false);
        assert_eq!(v.num(), 0.0);
    }

    /// Ensures `Null` always coerces to the numeric value `0.0`.
    #[test]
    fn test_num_from_null() {
        let v = Value::Null;
        assert_eq!(v.num(), 0.0);
    }

    // endregion

    // region bool() TESTS


    /// Ensures `Bool(true)` evaluates to `true`.
    #[test]
    fn test_bool_from_bool_true() {
        let v = Value::Bool(true);
        assert_eq!(v.bool(), true);
    }

    /// Ensures `Bool(false)` evaluates to `false`.
    #[test]
    fn test_bool_from_bool_false() {
        let v = Value::Bool(false);
        assert_eq!(v.bool(), false);
    }

    /// Confirms that non-zero numbers evaluate as `true`.
    #[test]
    fn test_bool_from_number_nonzero() {
        let v = Value::Number(10.0);
        assert_eq!(v.bool(), true);
    }

    /// Confirms that the number `0.0` evaluates as `false`.
    #[test]
    fn test_bool_from_number_zero() {
        let v = Value::Number(0.0);
        assert_eq!(v.bool(), false);
    }

    /// Ensures non-empty strings always evaluate as `true`.
    #[test]
    fn test_bool_from_string_nonempty() {
        let v = Value::Str("hello".into());
        assert_eq!(v.bool(), true);
    }

    /// Ensures empty strings always evaluate as `false`.
    #[test]
    fn test_bool_from_string_empty() {
        let v = Value::Str("".into());
        assert_eq!(v.bool(), false);
    }

    /// Ensures `Null` evaluates as `false`.
    #[test]
    fn test_bool_from_null() {
        let v = Value::Null;
        assert_eq!(v.bool(), false);
    }

    // endregion

    // region equals() TESTS


    /// Verifies strict equality for numeric values.
    #[test]
    fn test_equals_numbers() {
        let a = Value::Number(10.0);
        let b = Value::Number(10.0);
        let c = Value::Number(11.0);
        assert_eq!(a.equals(&b), true);
        assert_eq!(a.equals(&c), false);
    }

    /// Verifies strict equality for string values.
    #[test]
    fn test_equals_strings() {
        let a = Value::Str("hi".into());
        let b = Value::Str("hi".into());
        let c = Value::Str("bye".into());
        assert_eq!(a.equals(&b), true);
        assert_eq!(a.equals(&c), false);
    }

    /// Verifies strict equality for boolean values.
    #[test]
    fn test_equals_bools() {
        let a = Value::Bool(true);
        let b = Value::Bool(true);
        let c = Value::Bool(false);
        assert_eq!(a.equals(&b), true);
        assert_eq!(a.equals(&c), false);
    }

    /// Ensures no cross-type comparisons ever evaluate as equal.
    ///
    /// Example:
    /// - Number vs String → false
    /// - Number vs Bool   → false
    /// - String vs Bool   → false
    #[test]
    fn test_equals_mixed_types() {
        let num = Value::Number(10.0);
        let str_num = Value::Str("10".into());
        let boolean = Value::Bool(true);

        assert_eq!(num.equals(&str_num), false);
        assert_eq!(num.equals(&boolean), false);
        assert_eq!(str_num.equals(&boolean), false);
    }

    // endregion
}
