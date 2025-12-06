use crate::ast::Expr;
use crate::value::{Value, Context};
use crate::function::FunctionRegistry;

// ==========================================================
// MAIN EVALUATOR ENTRY
// ==========================================================
pub fn evaluate(expr: &Expr, reg: &FunctionRegistry, ctx: &mut Context) -> Value {
    match expr {
        // ------------------------------------------
        // IDENTIFIER
        // ------------------------------------------
        Expr::Ident(name) => {
            ctx.get(name).cloned().unwrap_or(Value::Null)
        }

        // ------------------------------------------
        // LITERALS
        // ------------------------------------------
        Expr::LiteralNumber(n) => Value::Number(*n),
        Expr::LiteralString(s) => Value::Str(s.clone()),

        // ------------------------------------------
        // ARRAY
        // ------------------------------------------
        Expr::ArrayLiteral(items) => {
            let vals = items
                .iter()
                .map(|e| evaluate(e, reg, ctx))
                .collect();

            Value::Array(vals)
        }

        // ------------------------------------------
        // OBJECT
        // ------------------------------------------
        Expr::ObjectLiteral(fields) => {
            let mut map = std::collections::HashMap::new();

            for (key, val_expr) in fields {
                let v = evaluate(val_expr, reg, ctx);
                map.insert(key.clone(), v);
            }

            Value::Object(map)
        }

        // ------------------------------------------
        // FIELD ACCESS: obj.field or arr.2
        // ------------------------------------------
        Expr::FieldAccess { object, field } => {
            let obj_val = evaluate(object, reg, ctx);
            eval_field_access(obj_val, field)
        }

        // ------------------------------------------
        // FUNCTION CALL
        // ------------------------------------------
        Expr::FuncCall { name, params, owned } => {
            match name.as_str() {
                "NOT" => {
                    let v = evaluate(&params[0], reg, ctx);
                    return Value::Bool(!v.is_truthy());
                }

                "AND" => {
                    let lhs = evaluate(&params[0], reg, ctx);
                    if !lhs.is_truthy() {
                        return Value::Bool(false); // short-circuit
                    }
                    let rhs = evaluate(&params[1], reg, ctx);
                    return Value::Bool(rhs.is_truthy());
                }

                "OR" => {
                    let lhs = evaluate(&params[0], reg, ctx);
                    if lhs.is_truthy() {
                        return Value::Bool(true); // short-circuit
                    }
                    let rhs = evaluate(&params[1], reg, ctx);
                    return Value::Bool(rhs.is_truthy());
                }

                _ => {}
            }

            eval_func_call(name, params, owned, reg, ctx)
        }


        // ------------------------------------------
        // ALIAS: NOOP (expr AS alias)
        // ------------------------------------------
        Expr::Alias { alias, expr } => {
            let val = evaluate(expr, reg, ctx);
            ctx.insert(alias.clone(), val.clone());
            val
        }

        // ------------------------------------------
        // MULTI-STATEMENT: a; b; c
        // ------------------------------------------
        Expr::Statements(list) => {
            let mut last = Value::Null;

            for item in list {
                last = evaluate(item, reg, ctx);
            }

            last
        }
    }
}




fn eval_field_access(obj: Value, field: &str) -> Value {
    match obj {
        // ------------------------------------------
        // OBJECT ACCESS
        // ------------------------------------------
        Value::Object(map) => {
            map.get(field)
                .cloned()
                .unwrap_or(Value::Null)
        }

        // ------------------------------------------
        // ARRAY ACCESS — field numeric olmalı
        // ------------------------------------------
        Value::Array(arr) => {
            match field.parse::<usize>() {
                Ok(i) => arr.get(i).cloned().unwrap_or(Value::Null),
                Err(_) => Value::Error(format!("Array index '{field}' is not numeric")),
            }
        }

        // ------------------------------------------
        // NOT ACCESSIBLE
        // ------------------------------------------
        other => Value::Error(format!(
            "Cannot access field '{field}' on value: {:?}",
            other
        )),
    }
}



pub fn eval_func_call(
    raw_name: &str,
    params: &Vec<Expr>,
    owned: &Option<Box<Expr>>,
    reg: &FunctionRegistry,
    ctx: &mut Context,
) -> Value {
    let canonical = match reg.resolve(raw_name) {
        Some(c) => c,
        None => return Value::Error(format!("Unknown function: {raw_name}")),
    };

    let func = match reg.get(canonical) {
        Some(f) => f,
        None => return Value::Error(format!("Function not registered: {canonical}")),
    };

    // Evaluate params
    let eval_params: Vec<Value> =
        params.iter().map(|p| evaluate(p, reg, ctx)).collect();

    // Evaluate owned object
    let owned_val = owned
        .as_ref()
        .map(|expr| evaluate(expr, reg, ctx));

    // Run evaluator
    (func.evaluator)(eval_params.as_slice(), owned_val.as_ref(), ctx)
}
