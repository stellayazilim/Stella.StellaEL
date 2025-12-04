use std::collections::HashMap;

use StellaEL::lexer::Lexer;
use StellaEL::parser::Parser;
use StellaEL::value::{Context, Value};
use StellaEL::eval::evaluate;

fn main() {
    let input = r#"(username IS NOT EQUAL STR(jdoe)) AND (age GT 18)"#;

    let mut lexer = Lexer::new(input);
    let tokens = lexer.tokenize();
    println!("Tokens: {tokens:#?}");

    let mut parser = Parser::new(tokens);
    let expr = parser.parse_expression().unwrap();
    println!("AST: {expr:#?}");

    let mut ctx: Context = HashMap::new();
    ctx.insert("username".into(), Value::Str("kaan".into()));
    ctx.insert("age".into(), Value::Number(25.0));

    let result = evaluate(&expr, &ctx);
    println!("Result: {result:#?}");
}
