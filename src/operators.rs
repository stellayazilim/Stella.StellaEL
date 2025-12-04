/// Operator registry for alphabetic and multi-word operators.
///
/// StellaEL supports two categories of operators:
///
/// 1. **Symbolic operators** (`+ - * / % ^`)
///    These are *not* listed here. They are matched directly by the lexer.
///
/// 2. **Alphabetic / multi-word operators**
///    These operators are matched by a *maximal-munch* rule, ensuring:
///
///    ```text
///    "IS NOT EQUAL"
///    ```
///    is recognized as **one operator**, not 3 separate tokens.
///
///
/// This list determines which operators the lexer recognizes.
/// Precedence and unary rules are defined in the parser.
pub const OPERATORS: &[&str] = &[
    // region: comparison operators
    // Single-word comparisons
    "EQ",
    "NEQ",
    "GT",
    "LT",
    "GTE",
    "LTE",
    // Multi-word comparison forms
    "NOT EQ",
    "NOT GT",
    "NOT LT",
    // Synonym-style comparisons
    "IS EQUAL",  // synonym for  EQ
    "IS NOT EQUAL", // synonym for NOT EQ
    // endregion
    // region: unary-capable operators
    // Unary composite operator
    "NOT EMPTY",
    // Unary root operator (contextual)
    // Unary-capable operators (prefix)
    // These are interpreted as unary operators ONLY when they
    // appear without a right-hand argument in the lexer context.
    "NOT",
    // endregion
    // region: logical operators
    "AND",
    "OR",
    // endregion
];
