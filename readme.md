# StellaEL

An embeddable expression language engine written in Rust, with no dependencies
outside the WebAssembly boundary.

```
username IS NOT EQUAL STR(admin) AND age GT 18
email NOT EMPTY
STR(editor) IN roles
(price * discount) GT 10.5
```

An expression is compiled once against a declared input schema and evaluated as
many times as needed:

```text
source ──lex──> tokens ──parse──> AST ──check──> Program ──evaluate──> Value
        └──────────────── CompileError ────────┘         └─ EvalError ─┘
```

## What it guarantees

**No I/O.** The evaluator reads its inputs and nothing else, so a decision is
reproducible from the values it was given and can be cached, replayed and unit
tested on its own.

**No panics.** Every failure is a `CompileError` or an `EvalError` carrying the
span that caused it. Under WebAssembly a panic is a trap that kills the instance
without leaving a diagnostic behind, so this is a requirement rather than
politeness.

**No undeclared names.** An identifier the schema does not declare is a compile
error, with a suggestion when something close was declared. This is the check
that stops a typo from opening a door — an unresolved name used to evaluate to
`Null`, and `Null` compares unequal to everything, so a misspelled
`departement IS NOT EQUAL STR(guest)` answered `true`.

**No implicit coercion.** Arithmetic wants numbers, logic wants booleans, and
ordering compares two numbers or two strings but never one of each. A mismatch
is refused before the expression is ever evaluated.

**Bounded.** Nesting depth and node count are capped at compile time, so a
program that exists is one that can be given a worst case. There are no loops
and no recursion in the grammar; evaluation is structural recursion over a
finite tree.

## Using it

```rust
use stellael::{Base, Engine, Inputs, Schema, Value};

let engine = Engine::new();

let schema = Schema::new()
    .required("age", Base::Number)
    .required("username", Base::String)
    .optional("department", Base::String);

// Compile once — parsing and checking happen here, not per request.
let policy = engine.compile_predicate(
    "username IS NOT EQUAL STR(admin) AND age GT 18",
    schema,
)?;

// Evaluate many times. A Program is immutable and `Send + Sync`.
let inputs = Inputs::new()
    .with("age", Value::Number(25.0))
    .with("username", Value::str("kerim"));

assert!(policy.decide(&inputs)?);
```

Rendering a page can need twenty decisions, so batches are first class:

```rust
let decisions = policy.decide_batch(&[inputs_a, inputs_b, inputs_c]);
```

One failure does not abandon the rest — each entry answers for itself.

Diagnostics carry a position and quote the source:

```rust
let err = engine.compile_predicate("age GT departement", schema).unwrap_err();

assert_eq!(
    err.render("age GT departement"),
    "1:8: unknown identifier `departement` — did you mean `department`? (at `departement`)"
);
```

## The language

### Values

`Number` (always `f64`), `String`, `Bool`, `Array`, `Object`, and absence.

String literals are written `STR(...)`, which removes escaping entirely: the
contents are taken verbatim and parentheses are balanced, so `STR(a(b)c)` is the
five characters `a(b)c` and `STR({"k": "v"})` needs no quoting.

`TRUE`, `FALSE` and `NULL` are keywords. Arrays are `[a, b, c]`, objects are
`{name: value}`, and a key containing spaces is written `|first name|`.

### Operators

Higher binds tighter:

| Power | Form | Operators |
|------:|---------|-----------|
| 90 | postfix | `IS EMPTY` `NOT EMPTY` `IS NULL` `IS NOT NULL` |
| 80 | infix | `^` — right-associative |
| 75 | prefix | `-` `+` |
| 70 | infix | `*` `/` `%` |
| 60 | infix | `+` `-` |
| 40 | infix | `EQ` `NEQ` `GT` `LT` `GTE` `LTE` `IN` `CONTAINS` `STARTS WITH` `ENDS WITH` — non-associative |
| 30 | prefix | `NOT` |
| 20 | infix | `AND` |
| 10 | infix | `OR` |

Consequences worth knowing:

- `AND` binds looser than every comparison, so `age LT 18 AND age LT 30` groups
  as `(age LT 18) AND (age LT 30)`.
- `NOT` binds looser than the comparisons, so `NOT age GT 18` reads as
  `NOT (age GT 18)`.
- `-2 ^ 2` is `-(2 ^ 2)` = `-4`, and `2 ^ 3 ^ 2` is `2 ^ (3 ^ 2)` = `512`.
- Comparisons do not chain: `a GT b GT c` is refused rather than grouped one way
  and hoped about. Parenthesise to say which you mean.

Most operators have several spellings, so a policy can be written the way its
author thinks. `NEQ`, `NOT EQ` and `IS NOT EQUAL` are the same operator, and a
negated comparison resolves to the one it is equivalent to — `NOT LT` is `GTE`.
Spellings are matched case-insensitively at whole-word boundaries, so `order`
and `notes` are ordinary names rather than `OR` and `NOT` followed by fragments.

### Absence

An input declared optional may be missing. Only the operators that are
meaningful on an absent value accept one — `IS NULL`, `IS NOT NULL`, `IS EMPTY`,
`NOT EMPTY`, and equality. Ordering or arithmetic on a possibly-absent value is
a compile error naming the guard to add. A missing value can never quietly
become `0` or `false` inside a decision.

A *required* input that is not supplied is an evaluation error, not `Null`.

### Functions

`LEN` (also `COUNT`), `LOWER`, `UPPER`, `TRIM`, `ABS`, `FLOOR`, `CEIL`, `ROUND`,
`MIN`, `MAX`, `NTH`.

`OF` supplies a call's first argument, so `NTH(2) OF items` and `NTH(items, 2)`
are the same call.

A host can restrict what a policy may reach by building its own registry:

```rust
let engine = Engine::with_registry(my_registry);
```

### Aliases

`AS` binds a name for the rest of a sequence:

```
LEN(roles) AS count; count GT 0 AND count LT 10
```

The binding lives in a scope the evaluator owns and discards when it returns, so
one evaluation cannot see what another bound. Reusing a name already taken by an
input or an earlier alias is refused.

## WebAssembly

```bash
cargo build --release --target wasm32-unknown-unknown
```

The boundary takes and returns JSON, so one surface serves the browser
playground, a WebAssembly host and a test harness without any of them agreeing
on a Rust ABI:

```js
stella_check(source, schema_json)                     // compile only
stella_evaluate(source, inputs_json)                  // schema inferred from the inputs
stella_evaluate_batch(source, schema_json, batch_json) // compile once, evaluate many
```

Every one answers with an object rather than trapping:

```json
{"ok": true,  "value": true, "type": "Bool"}
{"ok": false, "error": {"phase": "compile", "message": "...", "line": 1, "column": 15}}
```

A schema is written `{"age": "Number", "department": "String?"}`, where a
trailing `?` marks an input that may be absent.

## Playground

```bash
cargo run
```

Serves `playground/` on <http://127.0.0.1:8081>. Build the WebAssembly module
into `playground/wasm/` first with `wasm-pack build --target web --out-dir playground/wasm`.

## Storing a compiled program

A `Program` is a checked tree plus its schema, and both are plain data, so it
can be written out and loaded back without ever seeing the source again:

```rust
let bytes = policy.to_bytes();          // keep in a file, a database, a bundle
let policy = engine.load_bytes(&bytes)?; // no lexer, no parser
```

The tree is flattened for this: children become `u32` indices into one node
array and strings live in a single interned blob. Nodes are written in
post-order, so a child's index is always lower than its parent's — checking
that one inequality while scanning proves the graph has no cycles.

Loading treats the bytes as a claim rather than a fact. Every offset and index
must be in bounds, every string reference must land on character boundaries,
every node must be reachable at most once — sharing would let n nodes describe
2ⁿ evaluations — and the tree is type-checked against its schema exactly as a
parsed one is. The header carries a format version and a fingerprint of the
function set, so a program compiled against different semantics is refused
rather than reinterpreted.

Because the tree is what is stored, a policy can also be *authored* as one, by
an editor that never emits text. `Engine::adopt` is that path.

There is a JSON form too, `to_artifact` / `load_artifact`, for debugging and
interop. It is readable and about six times slower to load.

## Compiling away what does not depend on the inputs

The evaluator is side-effect free, so any subtree mentioning no name is worked
out while compiling:

```text
age GT 60 * 60 * 24              →  age GT 86400
LEN(STR(administrator)) GT 3     →  TRUE
TRUE AND active                  →  active
```

Two rules keep this from changing what a program means. A fold that fails is
abandoned, so `is_admin OR 10 / 0 GT 1` still compiles and still short-circuits.
And only a constant on the *left* collapses `AND` or `OR`, because the left
operand is evaluated first and its failure is the answer — `x AND FALSE` stays
as written. Turn it off with `Engine::without_folding()`.

## Performance

Release build, single thread:

```
case                 nodes    compile    evaluate
trivial                  3     2.4 µs       112 ns
typical policy          10     8.9 µs       363 ns
with collections        12     8.5 µs       430 ns
```

Compiling costs roughly twenty-five evaluations, which is the argument for
compiling once and keeping the result. Loading a stored program instead of
compiling one is about three times cheaper again — 5.3 µs against 16.7 µs for a
19-node policy, or 53 ms against 135 ms for ten thousand of them at startup.

## Testing

```bash
cargo test
```

## License

[MIT](./LICENSE)
