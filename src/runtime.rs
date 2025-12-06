use wasm_bindgen::prelude::*;

use crate::value::{Value, Context};
use crate::function::FunctionRegistry;
use crate::lexer::Lexer;
use crate::parser::Parser;
use crate::eval::evaluate;
pub fn exec(expr: &str) -> Value {
    let reg = FunctionRegistry::new();
    let mut lexer = Lexer::new(&reg, expr);
    let tokens = lexer.tokenize();
    let reg = FunctionRegistry::new();
    let mut ctx = Context::new();
    let mut parser = Parser::new(&reg, tokens);
    let ast = parser.parse_expression();
    evaluate(&ast, &reg, &mut ctx)
}

#[wasm_bindgen]
pub fn exec_wasm(expr: &str) -> String {
    let res = exec(expr);
    format!("{:?}", res)
}