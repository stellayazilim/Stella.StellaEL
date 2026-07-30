//! The public entry point: compile once, evaluate many.
//!
//! Compiling parses and checks an expression against a schema and produces a
//! [`Program`] — an artifact that can be cached and reused. Interpreting source
//! text per request is the thing being avoided; it is also the more common and
//! more expensive mistake than choosing the wrong host language.
//!
//! A `Program` is immutable and shareable, so one compiled policy can serve
//! every request that needs it.
//!
//! ```
//! use stellael::{Engine, Base, Inputs, Schema, Value};
//!
//! let engine = Engine::new();
//! let schema = Schema::new()
//!     .required("age", Base::Number)
//!     .required("username", Base::String);
//!
//! let policy = engine
//!     .compile_predicate("username IS NOT EQUAL STR(admin) AND age GT 18", schema)
//!     .expect("the policy compiles");
//!
//! let inputs = Inputs::new()
//!     .with("age", Value::Number(25.0))
//!     .with("username", Value::str("kerim"));
//!
//! assert_eq!(policy.decide(&inputs).unwrap(), true);
//! ```

use std::sync::Arc;

use crate::ast::Expr;
use crate::check::check;
use crate::error::{CompileError, CompileErrorKind, EvalError, Span};
use crate::eval::Evaluator;
use crate::function::FunctionRegistry;
use crate::lexer::tokenize;
use crate::parser::Parser;
use crate::types::{Base, Schema, Ty};
use crate::value::{mismatch, Bindings, Inputs, Row, Value};

/// Bounds on how large and how deep a program may be.
///
/// A policy engine has to be able to promise a worst case, not merely expect
/// one. Both limits are refused at compile time, so a program that exists is a
/// program that can be given a bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// How deeply expressions may nest.
    pub max_depth: usize,

    /// How many nodes the whole expression may have.
    pub max_nodes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_depth: crate::parser::DEFAULT_MAX_DEPTH,
            max_nodes: 10_000,
        }
    }
}

/// Compiles expressions against a shared set of functions.
///
/// Building the registry is the expensive part of setting up, so an engine is
/// meant to be created once and kept.
#[derive(Debug, Clone)]
pub struct Engine {
    registry: Arc<FunctionRegistry>,
    limits: Limits,
    fold: bool,
}

impl Engine {
    /// An engine with the standard library installed.
    pub fn new() -> Self {
        Self::with_registry(FunctionRegistry::new())
    }

    /// An engine restricted to the functions a host chooses to allow.
    pub fn with_registry(registry: FunctionRegistry) -> Self {
        Self {
            registry: Arc::new(registry),
            limits: Limits::default(),
            fold: true,
        }
    }

    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Keeps every subtree as written, rather than working out the parts that
    /// do not depend on the inputs.
    ///
    /// Folding never changes an answer, so this is for tooling that wants to
    /// see the expression the author actually wrote.
    pub fn without_folding(mut self) -> Self {
        self.fold = false;
        self
    }

    pub fn registry(&self) -> &FunctionRegistry {
        &self.registry
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Compiles `source` against `schema`.
    ///
    /// The resulting program may produce any type. Use
    /// [`Engine::compile_predicate`] when only a yes or no answer is acceptable.
    pub fn compile(&self, source: &str, schema: Schema) -> Result<Program, CompileError> {
        let tokens = tokenize(&self.registry, source)?;

        let expr = Parser::new(&self.registry, &tokens)
            .with_max_depth(self.limits.max_depth)
            .parse()?;

        self.adopt(source, expr, schema)
    }

    /// Checks an already-built tree against `schema` and turns it into a
    /// program.
    ///
    /// The path a stored artifact takes back in, and the one an editor that
    /// builds a tree directly would use. Because a tree can arrive from
    /// somewhere other than the parser, every guarantee is established here
    /// rather than assumed: names are resolved, arity and types are checked,
    /// and the size and depth limits are applied.
    pub fn adopt(
        &self,
        source: &str,
        expr: Expr,
        schema: Schema,
    ) -> Result<Program, CompileError> {
        let nodes = expr.node_count();
        if nodes > self.limits.max_nodes {
            return Err(CompileError::new(
                CompileErrorKind::TooLarge {
                    limit: self.limits.max_nodes,
                },
                expr.span,
            ));
        }

        let depth = expr.depth();
        if depth > self.limits.max_depth {
            return Err(CompileError::new(
                CompileErrorKind::TooDeep {
                    limit: self.limits.max_depth,
                },
                expr.span,
            ));
        }

        // Checking happens before folding, so a diagnostic points at the text
        // the author wrote rather than at whatever it collapsed into.
        let result_type = check(&expr, &schema, &self.registry)?;

        // Names become positions once the checker has confirmed them, so
        // evaluation indexes a slice instead of searching a map.
        let expr = crate::resolve::resolve(&expr, &schema);

        let expr = if self.fold {
            crate::fold::fold(&expr, &self.registry)
        } else {
            expr
        };
        let nodes = if self.fold { expr.node_count() } else { nodes };

        Ok(Program {
            source: source.to_string(),
            expr,
            schema,
            registry: Arc::clone(&self.registry),
            result_type,
            nodes,
            max_depth: self.limits.max_depth,
        })
    }

    /// Compiles `source` and requires it to answer with a boolean.
    ///
    /// An authorization decision that comes back as a number or a string is a
    /// mistake worth catching at compile time rather than interpreting later.
    pub fn compile_predicate(
        &self,
        source: &str,
        schema: Schema,
    ) -> Result<Program, CompileError> {
        let program = self.compile(source, schema)?;

        if !program.result_type.satisfies(Base::Bool) {
            return Err(CompileError::new(
                CompileErrorKind::NotAPredicate {
                    found: program.result_type.to_string(),
                },
                program.expr.span,
            ));
        }

        Ok(program)
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

/// A compiled expression, ready to be evaluated any number of times.
#[derive(Debug, Clone)]
pub struct Program {
    source: String,
    expr: Expr,
    schema: Schema,
    registry: Arc<FunctionRegistry>,
    result_type: Ty,
    nodes: usize,
    max_depth: usize,
}

impl Program {
    /// Evaluates against one set of inputs.
    pub fn evaluate(&self, inputs: &Inputs) -> Result<Value, EvalError> {
        Evaluator::new(&self.schema, &self.registry, inputs)
            .with_max_depth(self.max_depth.saturating_add(1))
            .eval(&self.expr)
    }

    /// Evaluates against values supplied in schema slot order.
    ///
    /// The fast path: no names are built, and every read is a slice index.
    /// Use [`Program::row`] to get a correctly sized row to fill in.
    pub fn evaluate_row(&self, row: &Row) -> Result<Value, EvalError> {
        Evaluator::over(&self.schema, &self.registry, Bindings::Positional(row))
            .with_max_depth(self.max_depth.saturating_add(1))
            .eval(&self.expr)
    }

    /// Decides from values supplied in schema slot order.
    pub fn decide_row(&self, row: &Row) -> Result<bool, EvalError> {
        let value = self.evaluate_row(row)?;

        value.as_bool().map_err(|found| {
            EvalError::new(mismatch("the policy result", "Bool", found), self.expr.span)
        })
    }

    /// An empty row with one slot per declared input.
    pub fn row(&self) -> Row {
        Row::new(self.schema.len())
    }

    /// The slot a declared name reads from, for a host filling in a row.
    pub fn slot(&self, name: &str) -> Option<u32> {
        self.schema.slot(name)
    }

    /// Evaluates and requires a boolean answer.
    ///
    /// Programs from [`Engine::compile_predicate`] always satisfy this; the
    /// check remains so that a program compiled without that promise cannot
    /// quietly be read as a decision.
    pub fn decide(&self, inputs: &Inputs) -> Result<bool, EvalError> {
        let value = self.evaluate(inputs)?;

        value.as_bool().map_err(|found| {
            EvalError::new(mismatch("the policy result", "Bool", found), self.expr.span)
        })
    }

    /// Evaluates against many sets of inputs, one result per set.
    ///
    /// One failure does not abandon the rest: rendering a single page can need
    /// twenty decisions, and the nineteen that succeeded are still wanted.
    pub fn evaluate_batch(&self, batch: &[Inputs]) -> Vec<Result<Value, EvalError>> {
        batch.iter().map(|inputs| self.evaluate(inputs)).collect()
    }

    /// Decides for many sets of inputs, one answer per set.
    pub fn decide_batch(&self, batch: &[Inputs]) -> Vec<Result<bool, EvalError>> {
        batch.iter().map(|inputs| self.decide(inputs)).collect()
    }

    /// The source this program was compiled from, for rendering diagnostics.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The type this program produces.
    pub fn result_type(&self) -> Ty {
        self.result_type
    }

    /// The inputs this program is allowed to read.
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// How many nodes the compiled expression has, as a rough cost signal.
    pub fn node_count(&self) -> usize {
        self.nodes
    }

    /// The checked syntax tree.
    pub fn expr(&self) -> &Expr {
        &self.expr
    }

    /// The span covering the whole expression.
    pub fn span(&self) -> Span {
        self.expr.span
    }

    /// A fingerprint of the function set this program was compiled against.
    ///
    /// Stored in an artifact so that a program compiled against one set of
    /// functions is refused rather than reinterpreted by an engine with a
    /// different one.
    pub fn registry_fingerprint(&self) -> String {
        crate::serialize::fingerprint(&self.registry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Schema {
        Schema::new()
            .required("age", Base::Number)
            .required("username", Base::String)
            .required("is_admin", Base::Bool)
            .optional("department", Base::String)
    }

    fn inputs() -> Inputs {
        Inputs::new()
            .with("age", Value::Number(25.0))
            .with("username", Value::str("kerim"))
            .with("is_admin", Value::Bool(false))
    }

    #[test]
    fn compiles_once_and_evaluates_many_times() {
        let engine = Engine::new();
        let policy = engine
            .compile_predicate("age GT 18 AND username IS NOT EQUAL STR(admin)", schema())
            .unwrap();

        assert_eq!(policy.decide(&inputs()).unwrap(), true);

        let minor = inputs().with("age", Value::Number(12.0));
        assert_eq!(policy.decide(&minor).unwrap(), false);

        let admin = inputs().with("username", Value::str("admin"));
        assert_eq!(policy.decide(&admin).unwrap(), false);
    }

    #[test]
    fn a_batch_yields_one_result_per_input_set() {
        let engine = Engine::new();
        let policy = engine.compile_predicate("age GT 18", schema()).unwrap();

        let batch = vec![
            inputs(),
            inputs().with("age", Value::Number(12.0)),
            inputs().with("age", Value::Number(19.0)),
        ];

        let decisions: Vec<bool> = policy
            .decide_batch(&batch)
            .into_iter()
            .map(|d| d.unwrap())
            .collect();

        assert_eq!(decisions, vec![true, false, true]);
    }

    /// One bad set of inputs does not cost the others their answers.
    #[test]
    fn a_failure_in_a_batch_does_not_discard_the_rest() {
        let engine = Engine::new();
        let policy = engine.compile_predicate("age GT 18", schema()).unwrap();

        let batch = vec![inputs(), Inputs::new(), inputs()];
        let results = policy.decide_batch(&batch);

        assert_eq!(results[0].as_ref().unwrap(), &true);
        assert!(results[1].is_err());
        assert_eq!(results[2].as_ref().unwrap(), &true);
    }

    #[test]
    fn a_program_reports_the_type_it_produces() {
        let engine = Engine::new();

        assert_eq!(
            engine.compile("age GT 18", schema()).unwrap().result_type(),
            Ty::BOOL
        );
        assert_eq!(
            engine.compile("age + 1", schema()).unwrap().result_type(),
            Ty::NUMBER
        );
    }

    #[test]
    fn a_policy_that_does_not_answer_yes_or_no_is_refused() {
        let engine = Engine::new();
        let err = engine
            .compile_predicate("age + 1", schema())
            .expect_err("a number is not a decision");

        assert_eq!(
            err.kind,
            CompileErrorKind::NotAPredicate {
                found: "Number".to_string()
            }
        );
    }

    #[test]
    fn a_program_that_is_too_large_is_refused() {
        let engine = Engine::new().with_limits(Limits {
            max_depth: 64,
            max_nodes: 10,
        });

        let long = (0..50).map(|_| "1").collect::<Vec<_>>().join(" + ");
        let err = engine
            .compile(&long, schema())
            .expect_err("this is past the node limit");

        assert!(matches!(err.kind, CompileErrorKind::TooLarge { .. }));
    }

    #[test]
    fn a_program_that_nests_too_deeply_is_refused() {
        let engine = Engine::new().with_limits(Limits {
            max_depth: 8,
            max_nodes: 10_000,
        });

        let deep = format!("{}1{}", "(".repeat(20), ")".repeat(20));
        let err = engine
            .compile(&deep, schema())
            .expect_err("this is past the depth limit");

        assert!(matches!(err.kind, CompileErrorKind::TooDeep { .. }));
    }

    #[test]
    fn diagnostics_can_be_rendered_against_the_source() {
        let engine = Engine::new();
        let source = "age GT 18 AND departement IS NOT EQUAL STR(guest)";

        let err = engine
            .compile_predicate(source, schema())
            .expect_err("`departement` is undeclared");

        assert_eq!(
            err.render(source),
            "1:15: unknown identifier `departement` — did you mean `department`? (at `departement`)"
        );
    }

    /// A compiled program holds no state, so it can be shared across threads
    /// and reused for every request that needs it.
    #[test]
    fn a_program_is_shareable_across_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Program>();
        assert_send_sync::<Engine>();

        let engine = Engine::new();
        let policy = Arc::new(engine.compile_predicate("age GT 18", schema()).unwrap());

        let handles: Vec<_> = (0..4)
            .map(|n| {
                let policy = Arc::clone(&policy);
                std::thread::spawn(move || {
                    let inputs = inputs().with("age", Value::Number(n as f64 * 10.0));
                    policy.decide(&inputs).unwrap()
                })
            })
            .collect();

        let decisions: Vec<bool> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(decisions, vec![false, false, true, true]);
    }

    /// An engine may be built with only the functions a host wants to allow.
    #[test]
    fn a_restricted_registry_limits_what_a_policy_can_call() {
        let engine = Engine::with_registry(FunctionRegistry::empty());
        let err = engine
            .compile("age GT 18", schema())
            .expect_err("nothing is registered");

        assert!(matches!(err.kind, CompileErrorKind::TrailingTokens { .. }));
    }
}
