//! StellaEL — a small expression language engine.
//!
//! An expression is compiled once against a declared input schema, then
//! evaluated as many times as needed:
//!
//! ```text
//!   source ──lex──> tokens ──parse──> AST ──check──> Program ──evaluate──> Value
//! ```
//!
//! Three properties are structural rather than conventions to remember:
//!
//! * **No I/O.** The evaluator reads its inputs and nothing else, so a decision
//!   is reproducible from the values it was given.
//!
//! * **No panics.** Every failure is a [`CompileError`] or an [`EvalError`]
//!   carrying the span that caused it. Under WebAssembly a panic is a trap that
//!   kills the instance without leaving a diagnostic behind.
//!
//! * **No implicit coercion, and no undeclared names.** Both are refused at
//!   compile time, so a typo cannot quietly become an absent value and open a
//!   door.
//!
//! # Getting started
//!
//! ```
//! use stellael::{Base, Engine, Inputs, Schema, Value};
//!
//! let engine = Engine::new();
//!
//! let schema = Schema::new()
//!     .required("age", Base::Number)
//!     .optional("department", Base::String);
//!
//! let policy = engine
//!     .compile_predicate("age GT 18 AND department NOT EMPTY", schema)
//!     .expect("the policy compiles");
//!
//! let inputs = Inputs::new()
//!     .with("age", Value::Number(25.0))
//!     .with("department", Value::str("sales"));
//!
//! assert!(policy.decide(&inputs).unwrap());
//! ```

pub mod ast;
pub mod binary;
pub mod check;
pub mod error;
pub mod eval;
pub mod ffi;
pub mod fold;
pub mod function;
pub mod json;
pub mod lexer;
pub mod parser;
pub mod program;
pub mod resolve;
pub mod runtime;
pub mod serialize;
pub mod std_lib;
pub mod token_type;
pub mod types;
pub mod value;

pub use error::{CompileError, CompileErrorKind, EvalError, EvalErrorKind, Span};
pub use program::{Engine, Limits, Program};
pub use types::{Base, Schema, Ty};
pub use value::{Bindings, Inputs, Row, Value};
