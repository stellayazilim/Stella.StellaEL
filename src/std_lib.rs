//! The standard library: every operator and built-in function.
//!
//! # Binding powers
//!
//! Higher binds tighter. The ordering below is the whole precedence table, and
//! it is worth reading as one piece because several past defects were really
//! disagreements between two halves of it.
//!
//! ```text
//!   90  postfix     IS EMPTY, NOT EMPTY, IS NULL, IS NOT NULL
//!   80  infix       ^                                        (right-associative)
//!   75  prefix      -x, +x
//!   70  infix       * / %
//!   60  infix       + -
//!   40  infix       EQ NEQ GT LT GTE LTE IN CONTAINS ...      (non-associative)
//!   30  prefix      NOT
//!   20  infix       AND
//!   10  infix       OR
//! ```
//!
//! Three consequences are deliberate:
//!
//! * `AND` binds looser than any comparison, so `age LT 18 AND age LT 30`
//!   groups as `(age LT 18) AND (age LT 30)`. When `AND` shared a level with
//!   the comparisons it grouped as `((age LT 18) AND age) LT 30`, which
//!   answered `true` for a 25-year-old — a policy granting what it appears to
//!   deny.
//!
//! * `NOT` binds looser than the comparisons, so `NOT age GT 18` reads as
//!   `NOT (age GT 18)` rather than negating `age` and comparing the result.
//!
//! * Negation binds looser than `^`, so `-2 ^ 2` is `-(2 ^ 2)` = `-4`, and `^`
//!   is right-associative, so `2 ^ 3 ^ 2` is `2 ^ (3 ^ 2)` = `512`.
//!
//! # Types
//!
//! Nothing coerces. Arithmetic wants numbers, logic wants booleans, and
//! ordering compares two numbers or two strings but never one of each. An
//! operand that may be absent is rejected outright, except by the handful of
//! operators that exist precisely to ask about absence.

use std::cmp::Ordering;

use crate::error::{CompileError, EvalErrorKind, Span};
use crate::function::{
    describe_operand, expect_all, nullable_error, type_error, Arity, Assoc, Body, Fixity, Function,
    FunctionRegistry, TypeRule,
};
use crate::types::{Base, Ty};
use crate::value::{mismatch, Value};

/// Binding power of the postfix questions about presence and emptiness.
const BP_POSTFIX: u8 = 90;
/// Binding power of exponentiation.
const BP_POWER: u8 = 80;
/// Binding power of the unary sign operators.
pub(crate) const BP_UNARY_SIGN: u8 = 75;
/// Binding power of multiplication, division and remainder.
const BP_PRODUCT: u8 = 70;
/// Binding power of addition and subtraction.
const BP_SUM: u8 = 60;
/// Binding power of every comparison.
const BP_COMPARISON: u8 = 40;
/// Binding power of prefix `NOT`.
pub(crate) const BP_NOT: u8 = 30;
/// Binding power of `AND`.
const BP_AND: u8 = 20;
/// Binding power of `OR`.
const BP_OR: u8 = 10;

/// Installs every standard operator and function into `registry`.
pub fn install(registry: &mut FunctionRegistry) {
    install_arithmetic(registry);
    install_comparisons(registry);
    install_logic(registry);
    install_presence(registry);
    install_strings(registry);
    install_collections(registry);
}

fn infix(
    canonical: &'static str,
    bp: u8,
    assoc: Assoc,
    check: TypeRule,
    body: fn(&[Value]) -> Result<Value, EvalErrorKind>,
) -> Function {
    Function {
        canonical,
        fixity: Fixity::Infix,
        bp,
        assoc,
        arity: Arity::Exact(2),
        check,
        body: Body::Strict(body),
    }
}

fn prefix(
    canonical: &'static str,
    bp: u8,
    check: TypeRule,
    body: fn(&[Value]) -> Result<Value, EvalErrorKind>,
) -> Function {
    Function {
        canonical,
        fixity: Fixity::Prefix,
        bp,
        assoc: Assoc::Right,
        arity: Arity::Exact(1),
        check,
        body: Body::Strict(body),
    }
}

fn postfix(
    canonical: &'static str,
    check: TypeRule,
    body: fn(&[Value]) -> Result<Value, EvalErrorKind>,
) -> Function {
    Function {
        canonical,
        fixity: Fixity::Postfix,
        bp: BP_POSTFIX,
        assoc: Assoc::Left,
        arity: Arity::Exact(1),
        check,
        body: Body::Strict(body),
    }
}

fn call(
    canonical: &'static str,
    arity: Arity,
    check: TypeRule,
    body: fn(&[Value]) -> Result<Value, EvalErrorKind>,
) -> Function {
    Function {
        canonical,
        fixity: Fixity::Call,
        bp: 0,
        assoc: Assoc::Left,
        arity,
        check,
        body: Body::Strict(body),
    }
}

fn install_arithmetic(registry: &mut FunctionRegistry) {
    registry.register(infix("ADD", BP_SUM, Assoc::Left, rule_arithmetic, eval_add), &["+"]);
    registry.register(infix("SUB", BP_SUM, Assoc::Left, rule_arithmetic, eval_sub), &["-"]);
    registry.register(infix("MUL", BP_PRODUCT, Assoc::Left, rule_arithmetic, eval_mul), &["*"]);
    registry.register(infix("DIV", BP_PRODUCT, Assoc::Left, rule_arithmetic, eval_div), &["/"]);
    registry.register(infix("MOD", BP_PRODUCT, Assoc::Left, rule_arithmetic, eval_mod), &["%"]);
    registry.register(infix("POW", BP_POWER, Assoc::Right, rule_arithmetic, eval_pow), &["^"]);

    registry.register(prefix("NEG", BP_UNARY_SIGN, rule_arithmetic, eval_neg), &["-"]);
    registry.register(prefix("POS", BP_UNARY_SIGN, rule_arithmetic, eval_pos), &["+"]);

    registry.register(call("ABS", Arity::Exact(1), rule_arithmetic, eval_abs), &[]);
    registry.register(call("FLOOR", Arity::Exact(1), rule_arithmetic, eval_floor), &[]);
    registry.register(call("CEIL", Arity::Exact(1), rule_arithmetic, eval_ceil), &[]);
    registry.register(call("ROUND", Arity::Exact(1), rule_arithmetic, eval_round), &[]);
    registry.register(call("MIN", Arity::AtLeast(1), rule_arithmetic, eval_min), &[]);
    registry.register(call("MAX", Arity::AtLeast(1), rule_arithmetic, eval_max), &[]);
}

fn install_comparisons(registry: &mut FunctionRegistry) {
    let none = Assoc::None;

    registry.register(
        infix("EQ", BP_COMPARISON, none, rule_equality, eval_eq),
        &["IS EQUAL"],
    );
    registry.register(
        infix("NEQ", BP_COMPARISON, none, rule_equality, eval_neq),
        &["NOT EQ", "IS NOT EQUAL"],
    );

    // `NOT GT` is registered as a spelling of `LTE` rather than as an operator
    // of its own. Every negated comparison therefore reaches the evaluator as
    // one of the four it actually implements — the arrangement that used to
    // let `NOT LT` parse and then panic.
    registry.register(
        infix("GT", BP_COMPARISON, none, rule_ordering, eval_gt),
        &["IS GREATER THAN", "NOT LTE"],
    );
    registry.register(
        infix("LT", BP_COMPARISON, none, rule_ordering, eval_lt),
        &["IS LESS THAN", "NOT GTE"],
    );
    registry.register(
        infix("GTE", BP_COMPARISON, none, rule_ordering, eval_gte),
        &["NOT LT"],
    );
    registry.register(
        infix("LTE", BP_COMPARISON, none, rule_ordering, eval_lte),
        &["NOT GT"],
    );
}

fn install_logic(registry: &mut FunctionRegistry) {
    registry.register(prefix("NOT", BP_NOT, rule_logical, eval_not), &[]);

    registry.register(
        Function {
            canonical: "AND",
            fixity: Fixity::Infix,
            bp: BP_AND,
            assoc: Assoc::Left,
            arity: Arity::Exact(2),
            check: rule_logical,
            body: Body::And,
        },
        &[],
    );

    registry.register(
        Function {
            canonical: "OR",
            fixity: Fixity::Infix,
            bp: BP_OR,
            assoc: Assoc::Left,
            arity: Arity::Exact(2),
            check: rule_logical,
            body: Body::Or,
        },
        &[],
    );
}

/// The operators that ask whether a value is there, and whether it holds
/// anything.
///
/// These are the only ones that accept an operand which may be absent —
/// asking "is this empty" about a value that might not exist is the whole
/// point of them.
fn install_presence(registry: &mut FunctionRegistry) {
    registry.register(postfix("IS_EMPTY", rule_emptiness, eval_is_empty), &["IS EMPTY"]);
    registry.register(
        postfix("NOT_EMPTY", rule_emptiness, eval_not_empty),
        &["NOT EMPTY", "IS NOT EMPTY"],
    );
    registry.register(postfix("IS_NULL", rule_presence, eval_is_null), &["IS NULL"]);
    registry.register(
        postfix("IS_NOT_NULL", rule_presence, eval_is_not_null),
        &["IS NOT NULL"],
    );
}

fn install_strings(registry: &mut FunctionRegistry) {
    registry.register(call("LOWER", Arity::Exact(1), rule_string_to_string, eval_lower), &[]);
    registry.register(call("UPPER", Arity::Exact(1), rule_string_to_string, eval_upper), &[]);
    registry.register(call("TRIM", Arity::Exact(1), rule_string_to_string, eval_trim), &[]);

    registry.register(
        infix("CONTAINS", BP_COMPARISON, Assoc::None, rule_substring, eval_contains),
        &[],
    );
    registry.register(
        infix("STARTS_WITH", BP_COMPARISON, Assoc::None, rule_substring, eval_starts_with),
        &["STARTS WITH"],
    );
    registry.register(
        infix("ENDS_WITH", BP_COMPARISON, Assoc::None, rule_substring, eval_ends_with),
        &["ENDS WITH"],
    );
}

fn install_collections(registry: &mut FunctionRegistry) {
    registry.register(call("LEN", Arity::Exact(1), rule_length, eval_len), &["COUNT"]);
    registry.register(
        infix("IN", BP_COMPARISON, Assoc::None, rule_membership, eval_in),
        &[],
    );

    // `NTH(2) OF items` and `NTH(items, 2)` are the same call: `OF` supplies
    // the first argument.
    registry.register(call("NTH", Arity::Exact(2), rule_nth, eval_nth), &[]);
}

/// Every operand must be a number that is definitely present.
fn rule_arithmetic(name: &str, args: &[Ty], span: Span) -> Result<Ty, CompileError> {
    expect_all(name, args, Base::Number, span)?;
    Ok(Ty::NUMBER)
}

/// Every operand must be a boolean that is definitely present.
fn rule_logical(name: &str, args: &[Ty], span: Span) -> Result<Ty, CompileError> {
    expect_all(name, args, Base::Bool, span)?;
    Ok(Ty::BOOL)
}

/// Both operands must be the same kind of thing.
///
/// Absence is allowed here — comparing an optional value for equality is
/// meaningful, and an absent value equals only another absent value. What is
/// not allowed is comparing across kinds: `STR(25) IS EQUAL 25` is a mistake
/// worth reporting rather than a quiet `false`.
fn rule_equality(name: &str, args: &[Ty], span: Span) -> Result<Ty, CompileError> {
    let (left, right) = (args[0], args[1]);

    if !left.satisfies(right.base) {
        return Err(type_error(
            describe_operand(name, 1, 2),
            format!("{} to match the left operand", left.base),
            right,
            span,
        ));
    }

    Ok(Ty::BOOL)
}

/// Both operands must be present, of the same kind, and orderable.
///
/// Numbers compare numerically and strings compare by code point. Nothing else
/// has an ordering the language is willing to guess at.
fn rule_ordering(name: &str, args: &[Ty], span: Span) -> Result<Ty, CompileError> {
    for (index, arg) in args.iter().enumerate() {
        let what = describe_operand(name, index, 2);

        if arg.nullable {
            return Err(nullable_error(what, span));
        }
        if !matches!(arg.base, Base::Number | Base::String | Base::Unknown) {
            return Err(type_error(what, "Number or String", *arg, span));
        }
    }

    if !args[0].satisfies(args[1].base) {
        return Err(type_error(
            describe_operand(name, 1, 2),
            format!("{} to match the left operand", args[0].base),
            args[1],
            span,
        ));
    }

    Ok(Ty::BOOL)
}

/// The operand must be something that can hold nothing: a string, an array or
/// an object. It is allowed to be absent, which counts as empty.
fn rule_emptiness(name: &str, args: &[Ty], span: Span) -> Result<Ty, CompileError> {
    let arg = args[0];

    if !matches!(
        arg.base,
        Base::String | Base::Array | Base::Object | Base::Unknown
    ) {
        return Err(type_error(
            describe_operand(name, 0, 1),
            "String, Array or Object",
            arg,
            span,
        ));
    }

    Ok(Ty::BOOL)
}

/// Asking whether a value is there is meaningful for any value.
fn rule_presence(_name: &str, _args: &[Ty], _span: Span) -> Result<Ty, CompileError> {
    Ok(Ty::BOOL)
}

fn rule_string_to_string(name: &str, args: &[Ty], span: Span) -> Result<Ty, CompileError> {
    expect_all(name, args, Base::String, span)?;
    Ok(Ty::STRING)
}

fn rule_substring(name: &str, args: &[Ty], span: Span) -> Result<Ty, CompileError> {
    expect_all(name, args, Base::String, span)?;
    Ok(Ty::BOOL)
}

/// Anything may be looked for, but only inside an array.
fn rule_membership(name: &str, args: &[Ty], span: Span) -> Result<Ty, CompileError> {
    let haystack = args[1];
    let what = describe_operand(name, 1, 2);

    if haystack.nullable {
        return Err(nullable_error(what, span));
    }
    if !haystack.satisfies(Base::Array) {
        return Err(type_error(what, "Array", haystack, span));
    }

    Ok(Ty::BOOL)
}

fn rule_length(name: &str, args: &[Ty], span: Span) -> Result<Ty, CompileError> {
    let arg = args[0];
    let what = describe_operand(name, 0, 1);

    if arg.nullable {
        return Err(nullable_error(what, span));
    }
    if !matches!(
        arg.base,
        Base::String | Base::Array | Base::Object | Base::Unknown
    ) {
        return Err(type_error(what, "String, Array or Object", arg, span));
    }

    Ok(Ty::NUMBER)
}

/// Indexing yields a value whose type depends on what is stored, which the
/// schema does not describe yet — so it is checked when it is used.
fn rule_nth(name: &str, args: &[Ty], span: Span) -> Result<Ty, CompileError> {
    let owner = args[0];
    let owner_what = describe_operand(name, 0, 2);

    if owner.nullable {
        return Err(nullable_error(owner_what, span));
    }
    if !matches!(owner.base, Base::Array | Base::Object | Base::Unknown) {
        return Err(type_error(owner_what, "Array or Object", owner, span));
    }

    let index = args[1];
    if index.nullable {
        return Err(nullable_error(describe_operand(name, 1, 2), span));
    }
    if !index.satisfies(Base::Number) {
        return Err(type_error(describe_operand(name, 1, 2), "Number", index, span));
    }

    Ok(Ty::UNKNOWN)
}

/// Reads a numeric operand, building the description of *which* operand it is
/// only if it turns out to be the wrong type.
fn number_at(name: &str, args: &[Value], index: usize) -> Result<f64, EvalErrorKind> {
    args[index].as_number().map_err(|found| {
        mismatch(describe_operand(name, index, args.len()), "Number", found)
    })
}

fn string_at<'a>(name: &str, args: &'a [Value], index: usize) -> Result<&'a str, EvalErrorKind> {
    args[index].as_str().map_err(|found| {
        mismatch(describe_operand(name, index, args.len()), "String", found)
    })
}

/// Reads the two numeric operands of a binary arithmetic operator.
fn two_numbers(name: &str, args: &[Value]) -> Result<(f64, f64), EvalErrorKind> {
    Ok((number_at(name, args, 0)?, number_at(name, args, 1)?))
}

/// Rejects a result that is not a finite number.
///
/// Overflow used to leak out as `inf`, which then compared as larger than
/// everything and quietly satisfied whatever condition it was feeding.
fn finite(op: &str, value: f64) -> Result<Value, EvalErrorKind> {
    if value.is_finite() {
        Ok(Value::Number(value))
    } else {
        Err(EvalErrorKind::NotFinite { op: op.to_string() })
    }
}

fn eval_add(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let (a, b) = two_numbers("ADD", args)?;
    finite("ADD", a + b)
}

fn eval_sub(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let (a, b) = two_numbers("SUB", args)?;
    finite("SUB", a - b)
}

fn eval_mul(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let (a, b) = two_numbers("MUL", args)?;
    finite("MUL", a * b)
}

fn eval_div(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let (a, b) = two_numbers("DIV", args)?;
    if b == 0.0 {
        return Err(EvalErrorKind::DivisionByZero);
    }
    finite("DIV", a / b)
}

fn eval_mod(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let (a, b) = two_numbers("MOD", args)?;
    if b == 0.0 {
        return Err(EvalErrorKind::DivisionByZero);
    }
    finite("MOD", a % b)
}

fn eval_pow(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let (a, b) = two_numbers("POW", args)?;
    finite("POW", a.powf(b))
}

fn eval_neg(args: &[Value]) -> Result<Value, EvalErrorKind> {
    finite("NEG", -number_at("NEG", args, 0)?)
}

fn eval_pos(args: &[Value]) -> Result<Value, EvalErrorKind> {
    finite("POS", number_at("POS", args, 0)?)
}

fn eval_abs(args: &[Value]) -> Result<Value, EvalErrorKind> {
    finite("ABS", number_at("ABS", args, 0)?.abs())
}

fn eval_floor(args: &[Value]) -> Result<Value, EvalErrorKind> {
    finite("FLOOR", number_at("FLOOR", args, 0)?.floor())
}

fn eval_ceil(args: &[Value]) -> Result<Value, EvalErrorKind> {
    finite("CEIL", number_at("CEIL", args, 0)?.ceil())
}

fn eval_round(args: &[Value]) -> Result<Value, EvalErrorKind> {
    finite("ROUND", number_at("ROUND", args, 0)?.round())
}

fn eval_min(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let mut best = f64::INFINITY;
    for index in 0..args.len() {
        best = best.min(number_at("MIN", args, index)?);
    }
    finite("MIN", best)
}

fn eval_max(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let mut best = f64::NEG_INFINITY;
    for index in 0..args.len() {
        best = best.max(number_at("MAX", args, index)?);
    }
    finite("MAX", best)
}

fn eval_eq(args: &[Value]) -> Result<Value, EvalErrorKind> {
    Ok(Value::Bool(args[0].equals(&args[1])))
}

fn eval_neq(args: &[Value]) -> Result<Value, EvalErrorKind> {
    Ok(Value::Bool(!args[0].equals(&args[1])))
}

/// Orders two numbers or two strings, refusing any other pairing.
fn ordering_of(name: &str, args: &[Value]) -> Result<Ordering, EvalErrorKind> {
    match (&args[0], &args[1]) {
        (Value::Number(a), Value::Number(b)) => a.partial_cmp(b).ok_or(EvalErrorKind::NotFinite {
            op: name.to_string(),
        }),
        (Value::Str(a), Value::Str(b)) => Ok(a.cmp(b)),

        // The operands disagree, or neither has an ordering. Name whichever
        // side is at fault: a mismatched right operand is the common typo.
        (Value::Number(_) | Value::Str(_), right) => Err(mismatch(
            describe_operand(name, 1, 2),
            format!("{} to match the left operand", args[0].base()),
            right.ty(),
        )),

        (left, _) => Err(mismatch(
            describe_operand(name, 0, 2),
            "Number or String",
            left.ty(),
        )),
    }
}

fn eval_gt(args: &[Value]) -> Result<Value, EvalErrorKind> {
    Ok(Value::Bool(ordering_of("GT", args)? == Ordering::Greater))
}

fn eval_lt(args: &[Value]) -> Result<Value, EvalErrorKind> {
    Ok(Value::Bool(ordering_of("LT", args)? == Ordering::Less))
}

fn eval_gte(args: &[Value]) -> Result<Value, EvalErrorKind> {
    Ok(Value::Bool(ordering_of("GTE", args)? != Ordering::Less))
}

fn eval_lte(args: &[Value]) -> Result<Value, EvalErrorKind> {
    Ok(Value::Bool(ordering_of("LTE", args)? != Ordering::Greater))
}

fn eval_not(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let operand = args[0]
        .as_bool()
        .map_err(|found| mismatch(describe_operand("NOT", 0, 1), "Bool", found))?;

    Ok(Value::Bool(!operand))
}

/// Whether a value holds nothing. An absent value is empty.
fn is_empty_value(name: &str, value: &Value) -> Result<bool, EvalErrorKind> {
    match value {
        Value::Null => Ok(true),
        Value::Str(s) => Ok(s.is_empty()),
        Value::Array(items) => Ok(items.is_empty()),
        Value::Object(fields) => Ok(fields.is_empty()),
        other => Err(mismatch(
            describe_operand(name, 0, 1),
            "String, Array or Object",
            other.ty(),
        )),
    }
}

fn eval_is_empty(args: &[Value]) -> Result<Value, EvalErrorKind> {
    Ok(Value::Bool(is_empty_value("IS_EMPTY", &args[0])?))
}

fn eval_not_empty(args: &[Value]) -> Result<Value, EvalErrorKind> {
    Ok(Value::Bool(!is_empty_value("NOT_EMPTY", &args[0])?))
}

fn eval_is_null(args: &[Value]) -> Result<Value, EvalErrorKind> {
    Ok(Value::Bool(args[0].is_null()))
}

fn eval_is_not_null(args: &[Value]) -> Result<Value, EvalErrorKind> {
    Ok(Value::Bool(!args[0].is_null()))
}

fn eval_lower(args: &[Value]) -> Result<Value, EvalErrorKind> {
    Ok(Value::str(string_at("LOWER", args, 0)?.to_lowercase()))
}

fn eval_upper(args: &[Value]) -> Result<Value, EvalErrorKind> {
    Ok(Value::str(string_at("UPPER", args, 0)?.to_uppercase()))
}

fn eval_trim(args: &[Value]) -> Result<Value, EvalErrorKind> {
    Ok(Value::str(string_at("TRIM", args, 0)?.trim()))
}

/// Reads the two string operands of a substring test.
fn two_strings<'a>(name: &str, args: &'a [Value]) -> Result<(&'a str, &'a str), EvalErrorKind> {
    Ok((string_at(name, args, 0)?, string_at(name, args, 1)?))
}

fn eval_contains(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let (haystack, needle) = two_strings("CONTAINS", args)?;
    Ok(Value::Bool(haystack.contains(needle)))
}

fn eval_starts_with(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let (haystack, needle) = two_strings("STARTS_WITH", args)?;
    Ok(Value::Bool(haystack.starts_with(needle)))
}

fn eval_ends_with(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let (haystack, needle) = two_strings("ENDS_WITH", args)?;
    Ok(Value::Bool(haystack.ends_with(needle)))
}

fn eval_in(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let haystack = args[1]
        .as_array()
        .map_err(|found| mismatch(describe_operand("IN", 1, 2), "Array", found))?;

    Ok(Value::Bool(haystack.iter().any(|item| item.equals(&args[0]))))
}

fn eval_len(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let length = match &args[0] {
        Value::Str(s) => s.chars().count(),
        Value::Array(items) => items.len(),
        Value::Object(fields) => fields.len(),
        other => {
            return Err(mismatch(
                describe_operand("LEN", 0, 1),
                "String, Array or Object",
                other.ty(),
            ))
        }
    };

    Ok(Value::Number(length as f64))
}

/// Positional access into an array, or into an object's keys in sorted order.
fn eval_nth(args: &[Value]) -> Result<Value, EvalErrorKind> {
    let position = number_at("NTH", args, 1)?;

    if position < 0.0 || position.fract() != 0.0 {
        return Err(EvalErrorKind::BadIndex {
            index: Value::Number(position).display(),
        });
    }
    let index = position as usize;

    let found = match &args[0] {
        Value::Array(items) => items.get(index).cloned(),
        Value::Object(fields) => fields.values().nth(index).cloned(),
        other => {
            return Err(EvalErrorKind::TypeMismatch {
                what: describe_operand("NTH", 0, 2),
                expected: "Array or Object".to_string(),
                found: other.ty().to_string(),
            })
        }
    };

    found.ok_or(EvalErrorKind::BadIndex {
        index: index.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> FunctionRegistry {
        FunctionRegistry::new()
    }

    #[test]
    fn and_binds_looser_than_every_comparison() {
        let registry = registry();

        let and = registry.trailing("AND").unwrap().bp;
        for comparison in ["EQ", "NEQ", "GT", "LT", "GTE", "LTE", "IN", "CONTAINS"] {
            let bp = registry.trailing(comparison).unwrap().bp;
            assert!(
                and < bp,
                "`AND` (bp {and}) must bind looser than `{comparison}` (bp {bp})"
            );
        }
    }

    #[test]
    fn or_binds_looser_than_and() {
        let registry = registry();
        assert!(registry.trailing("OR").unwrap().bp < registry.trailing("AND").unwrap().bp);
    }

    /// `NOT age GT 18` has to negate the comparison, not the age.
    #[test]
    fn not_binds_looser_than_comparisons_but_tighter_than_and() {
        let registry = registry();

        let not = registry.leading("NOT").unwrap().bp;
        assert!(not < registry.trailing("GT").unwrap().bp);
        assert!(not > registry.trailing("AND").unwrap().bp);
    }

    /// `-2 ^ 2` is `-(2 ^ 2)`, so negation must bind looser than `^`.
    #[test]
    fn negation_binds_looser_than_exponentiation() {
        let registry = registry();
        assert!(registry.leading("-").unwrap().bp < registry.trailing("^").unwrap().bp);
    }

    #[test]
    fn exponentiation_is_right_associative_and_the_rest_is_left() {
        let registry = registry();

        assert_eq!(registry.trailing("^").unwrap().assoc, Assoc::Right);
        assert_eq!(registry.trailing("+").unwrap().assoc, Assoc::Left);
        assert_eq!(registry.trailing("*").unwrap().assoc, Assoc::Left);
    }

    #[test]
    fn comparisons_do_not_chain() {
        let registry = registry();

        for comparison in ["EQ", "NEQ", "GT", "LT", "GTE", "LTE"] {
            assert_eq!(
                registry.trailing(comparison).unwrap().assoc,
                Assoc::None,
                "`{comparison}` should refuse to chain"
            );
        }
    }

    /// Every negated spelling resolves to one of the four orderings that are
    /// actually implemented, so none can parse and then fail at runtime.
    #[test]
    fn negated_comparisons_resolve_to_their_opposites() {
        let registry = registry();

        assert_eq!(registry.resolve_trailing("NOT GT"), Some("LTE"));
        assert_eq!(registry.resolve_trailing("NOT LT"), Some("GTE"));
        assert_eq!(registry.resolve_trailing("NOT GTE"), Some("LT"));
        assert_eq!(registry.resolve_trailing("NOT LTE"), Some("GT"));
        assert_eq!(registry.resolve_trailing("NOT EQ"), Some("NEQ"));
        assert_eq!(registry.resolve_trailing("IS NOT EQUAL"), Some("NEQ"));
    }

    #[test]
    fn every_registered_spelling_has_a_definition() {
        let registry = registry();

        for spelling in registry.spellings() {
            let found = registry
                .leading(spelling)
                .or_else(|| registry.trailing(spelling));
            assert!(found.is_some(), "`{spelling}` resolves to nothing");
        }
    }

    #[test]
    fn arithmetic_rejects_non_numbers_at_compile_time() {
        let err = rule_arithmetic("ADD", &[Ty::NUMBER, Ty::STRING], Span::EMPTY)
            .expect_err("adding a string should not typecheck");

        assert_eq!(
            err.to_string(),
            "the right operand of `ADD` expects Number, found String"
        );
    }

    #[test]
    fn ordering_rejects_mixed_kinds() {
        assert!(rule_ordering("GT", &[Ty::NUMBER, Ty::NUMBER], Span::EMPTY).is_ok());
        assert!(rule_ordering("GT", &[Ty::STRING, Ty::STRING], Span::EMPTY).is_ok());

        let mixed = rule_ordering("GT", &[Ty::NUMBER, Ty::STRING], Span::EMPTY)
            .expect_err("a number does not order against a string");
        assert!(mixed.to_string().contains("to match the left operand"));

        let wrong = rule_ordering("GT", &[Ty::BOOL, Ty::BOOL], Span::EMPTY)
            .expect_err("booleans have no ordering here");
        assert!(wrong.to_string().contains("Number or String"));
    }

    /// The old behaviour was a silent `false`, which read as "these differ"
    /// rather than "this comparison is a mistake".
    #[test]
    fn equality_across_kinds_is_a_compile_error() {
        let err = rule_equality("EQ", &[Ty::STRING, Ty::NUMBER], Span::EMPTY)
            .expect_err("a string never equals a number");

        assert!(err.to_string().contains("to match the left operand"));
    }

    #[test]
    fn equality_accepts_values_that_may_be_absent() {
        let optional = Ty::optional(Base::String);
        assert!(rule_equality("EQ", &[optional, Ty::STRING], Span::EMPTY).is_ok());
    }

    /// Ordering an absent value has no meaning, so it is refused rather than
    /// treated as zero.
    #[test]
    fn ordering_rejects_values_that_may_be_absent() {
        let err = rule_ordering(
            "LT",
            &[Ty::optional(Base::Number), Ty::NUMBER],
            Span::EMPTY,
        )
        .expect_err("an optional operand should be rejected");

        assert!(err.to_string().contains("may be absent"));
    }

    #[test]
    fn emptiness_accepts_optional_operands() {
        assert!(rule_emptiness("NOT_EMPTY", &[Ty::optional(Base::String)], Span::EMPTY).is_ok());
        assert!(rule_emptiness("NOT_EMPTY", &[Ty::ARRAY], Span::EMPTY).is_ok());

        let err = rule_emptiness("NOT_EMPTY", &[Ty::NUMBER], Span::EMPTY)
            .expect_err("a number is never empty");
        assert!(err.to_string().contains("String, Array or Object"));
    }

    #[test]
    fn division_by_zero_is_an_error_not_infinity() {
        let err = eval_div(&[Value::Number(10.0), Value::Number(0.0)])
            .expect_err("dividing by zero should fail");
        assert_eq!(err, EvalErrorKind::DivisionByZero);

        let err = eval_mod(&[Value::Number(10.0), Value::Number(0.0)])
            .expect_err("remainder by zero should fail");
        assert_eq!(err, EvalErrorKind::DivisionByZero);
    }

    #[test]
    fn overflow_is_reported_rather_than_returned_as_infinity() {
        let err = eval_pow(&[Value::Number(10.0), Value::Number(400.0)])
            .expect_err("10^400 does not fit in an f64");
        assert_eq!(
            err,
            EvalErrorKind::NotFinite {
                op: "POW".to_string()
            }
        );
    }

    #[test]
    fn arithmetic_evaluates() {
        assert_eq!(eval_add(&[Value::Number(2.0), Value::Number(3.0)]).unwrap(), Value::Number(5.0));
        assert_eq!(eval_sub(&[Value::Number(2.0), Value::Number(3.0)]).unwrap(), Value::Number(-1.0));
        assert_eq!(eval_mul(&[Value::Number(2.0), Value::Number(3.0)]).unwrap(), Value::Number(6.0));
        assert_eq!(eval_div(&[Value::Number(6.0), Value::Number(3.0)]).unwrap(), Value::Number(2.0));
        assert_eq!(eval_pow(&[Value::Number(2.0), Value::Number(10.0)]).unwrap(), Value::Number(1024.0));
        assert_eq!(eval_neg(&[Value::Number(5.0)]).unwrap(), Value::Number(-5.0));
    }

    #[test]
    fn strings_order_by_code_point() {
        let apple_banana = [Value::str("apple"), Value::str("banana")];
        assert_eq!(eval_lt(&apple_banana).unwrap(), Value::Bool(true));
        assert_eq!(eval_gt(&apple_banana).unwrap(), Value::Bool(false));
        assert_eq!(eval_lte(&apple_banana).unwrap(), Value::Bool(true));
    }

    #[test]
    fn absent_values_count_as_empty() {
        assert_eq!(eval_is_empty(&[Value::Null]).unwrap(), Value::Bool(true));
        assert_eq!(eval_not_empty(&[Value::Null]).unwrap(), Value::Bool(false));
        assert_eq!(eval_not_empty(&[Value::str("x")]).unwrap(), Value::Bool(true));
        assert_eq!(eval_is_empty(&[Value::str("")]).unwrap(), Value::Bool(true));
    }

    #[test]
    fn presence_tests_distinguish_absent_from_empty() {
        assert_eq!(eval_is_null(&[Value::Null]).unwrap(), Value::Bool(true));
        assert_eq!(eval_is_null(&[Value::str("")]).unwrap(), Value::Bool(false));
        assert_eq!(eval_is_not_null(&[Value::str("")]).unwrap(), Value::Bool(true));
    }

    #[test]
    fn membership_uses_structural_equality() {
        let haystack = Value::Array(vec![Value::str("admin"), Value::str("editor")]);

        assert_eq!(
            eval_in(&[Value::str("editor"), haystack.clone()]).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            eval_in(&[Value::str("viewer"), haystack]).unwrap(),
            Value::Bool(false)
        );
    }

    #[test]
    fn length_counts_characters_not_bytes() {
        assert_eq!(eval_len(&[Value::str("yaş")]).unwrap(), Value::Number(3.0));
        assert_eq!(
            eval_len(&[Value::Array(vec![Value::Null, Value::Null])]).unwrap(),
            Value::Number(2.0)
        );
    }

    #[test]
    fn nth_rejects_indexes_that_are_not_whole_positions() {
        let items = Value::Array(vec![Value::str("a"), Value::str("b")]);

        assert_eq!(
            eval_nth(&[items.clone(), Value::Number(1.0)]).unwrap(),
            Value::str("b")
        );
        assert!(eval_nth(&[items.clone(), Value::Number(-1.0)]).is_err());
        assert!(eval_nth(&[items.clone(), Value::Number(0.5)]).is_err());
        assert!(eval_nth(&[items, Value::Number(9.0)]).is_err());
    }

    #[test]
    fn string_helpers_evaluate() {
        assert_eq!(eval_lower(&[Value::str("ABC")]).unwrap(), Value::str("abc"));
        assert_eq!(eval_upper(&[Value::str("abc")]).unwrap(), Value::str("ABC"));
        assert_eq!(eval_trim(&[Value::str("  x  ")]).unwrap(), Value::str("x"));
        assert_eq!(
            eval_starts_with(&[Value::str("kerim"), Value::str("ke")]).unwrap(),
            Value::Bool(true)
        );
    }
}
