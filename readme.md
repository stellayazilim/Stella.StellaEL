
# 📘 **Stella Expression Language Engine (StellaEL)**

A fast, embeddable, and extensible **Expression Language (EL)** engine written in Rust.

StellaEL provides a modern DSL for evaluating expressions such as:

```
(username IS NOT EQUAL STR(admin)) AND (age GT 18)
(2 + 3) * 4
NOT EMPTY username
```

It is designed to be:

* **Lightweight**
* **Deterministic**
* **Fully embeddable**
* **Multi-language friendly (C ABI / FFI / P/Invoke)**
* **Safe and expressive**
* **Testable and predictable**

---

# ✨ Features

### ✔ Fully Custom Lexer

* Numeric literals (`2`, `3.14`, `1e5`)
* String literals via `STR(...)`
* Multi-word operators (`IS NOT EQUAL`, `NOT EMPTY`, `NOT LT`)
* Math operators (`+ - * / % ^`)
* Identifiers for variables
* Parentheses and operator grouping

### ✔ Pratt Parser (powerful & minimal)

* Unary operators (`NOT`, unary `-`, unary `+`)
* Binary operators with full precedence rules
* Nested expressions
* Multi-word operator parsing
* Clean and predictable AST output

### ✔ Evaluator

* Supports `Number`, `String`, `Boolean`, and `Null` values
* Variable context using a `HashMap`
* Math, comparison, logical operations
* Proper type coercion
* Extensible for custom functions

### ✔ Designed for Multi-Language FFI

Built with a clean architecture that can be exported through:

* **C ABI**
* **.NET P/Invoke**
* **Python ctypes**
* **Go (cgo)**
* **Node.js (napi + ffi)**
* **WASM**

This allows StellaEL to serve as a universal embedded expression engine.

---

# 🔥 DSL Examples

### Math

```
2 + 3 * 4
-(5 + 3)
(1.5e2) / 3
```

### Comparison

```
age GT 18
price NOT LT 100
```

### Multi-word Operators

```
username IS NOT EQUAL STR(admin)
email NOT EMPTY
```

### Boolean Logic

```
is_verified AND (age GT 18)
```

### Mixed

```
(price * discount) GT 10.5
```

---

# 🌿 Architecture Overview

StellaEL is built in clear layers:

```
lexer.rs      → Turns input text into tokens
tokens.rs     → Token types
operators.rs  → Multi-word operator definitions
parser.rs     → Pratt parser / AST builder
ast.rs        → Expression tree definitions
value.rs      → Runtime values and coercion logic
eval.rs       → Evaluator
```

This separation makes the engine easy to extend or embed.

---

# 🧪 Testing

A full suite of tests is included:

* Lexer tests
* Parser tests
* Evaluator tests
* Value conversion tests

Run with:

```
cargo test
```

Some examples:

```rust
#[test]
fn test_math_eval() {
    let result = eval("2 + 3 * 4", Context::new());
    assert!(matches!(result, Value::Number(14.0)));
}
```

---

# ⚙️ Usage Example

```rust
use el_engine::lexer::Lexer;
use el_engine::parser::Parser;
use el_engine::eval::evaluate;
use el_engine::value::{Context, Value};
use std::collections::HashMap;

fn main() {
    let input = "(username IS NOT EQUAL STR(admin)) AND (age GT 18)";

    // Tokenize
    let tokens = Lexer::new(input).tokenize();

    // Parse
    let mut parser = Parser::new(tokens);
    let expr = parser.parse_expression().unwrap();

    // Context
    let mut ctx = Context::new();
    ctx.insert("username".into(), Value::Str("kerim".into()));
    ctx.insert("age".into(), Value::Number(21.0));

    // Evaluate
    let result = evaluate(&expr, &ctx);

    println!("Result: {:?}", result);
}
```

---

# 🔗 Multi-Language Support (FFI / C ABI)

StellaEL is **explicitly designed** to be exported via a C-compatible interface.

This enables calling the expression engine from:

* C / C++
* C#
* Python
* Go
* Java
* Node.js
* Ruby
* Any WASM-enabled environment

A simple export example (Rust):

```rust
#[no_mangle]
pub extern "C" fn eval_expr(ptr: *const c_char) -> *mut c_char {
    // parse, evaluate, return C string
}
```

C# P/Invoke:

```csharp
[DllImport("stellael", CallingConvention = CallingConvention.Cdecl)]
public static extern IntPtr eval_expr(string input);
```

FFI bindings will be added progressively as the project evolves.

---

# 🛠 Roadmap

* [ ] C ABI export functions
* [ ] .NET P/Invoke wrapper
* [ ] WASM build target
* [ ] Built-in functions (LEN, LOWER, TRIM, JSON, etc.)
* [ ] AST pretty-printer
* [ ] Node-based “policy editor” → DSL code generator
* [ ] Error diagnostics + recovery
* [ ] Performance benchmarks

---


# 🎉 Summary

StellaEL is a:

* **Modern**
* **Minimal**
* **Extremely fast**
* **Multi-language-ready**
* **Expression evaluation engine**

Perfect for:

* Rule engines
* Authorization systems
* Workflow engines
* Configuration languages
* Embedded scripting
* Embedded policy evaluators
* Game logic
* Any multi-platform application needing safe, small expressions

---
# 📄 License

This repository LICENSED under [**MIT**](./LICENSE)


