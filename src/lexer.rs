
use crate::token_type::TokenTypes;
use crate::operators::OPERATORS;

/// The lexical analyzer (tokenizer) for the Stella Expression Language.
///
/// The lexer reads raw input text and converts it into a stream of tokens.
/// These tokens are later consumed by the Pratt-style parser.
///
/// Supported token classes:
/// - numeric literals (`2`, `3.14`, `1e5`)
/// - string literals (`STR(john doe)`)
/// - identifiers (`username`, `age`, `is_active`)
/// - single-character tokens (`(`, `)`, `,`)
/// - mathematical operators (`+ - * / % ^`)
/// - multi-word operators (`IS NOT EQUAL`, `NOT EMPTY`)
///
/// Multi-word operators are resolved via a *maximal munch* strategy using
/// the `OPERATORS` table.
pub struct Lexer<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Lexer<'a> {
    // region: constructor

    /// Creates a new lexer over a given input string.
    pub fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    // endregion

    // region: main entry

    /// Tokenizes the input into a `Vec<TokenTypes>`.
    pub fn tokenize(&mut self) -> Vec<TokenTypes> {
        let mut tokens = vec![];

        while let Some(c) = self.peek() {
            match c {
                // Skip whitespace silently.
                c if c.is_whitespace() => {
                    self.advance();
                }

                // String literal beginning: STR(...)
                'S' => {
                    if self.lookahead_is("STR(") {
                        tokens.push(self.consume_str_literal());
                    } else {
                        tokens.push(self.consume_ident());
                    }
                }

                // Numeric literal (with support for decimals & exponents)
                '0'..='9' => {
                    tokens.push(self.consume_number());
                }

                // Single-character punctuation
                '(' => {
                    self.advance();
                    tokens.push(TokenTypes::LParen);
                }
                ')' => {
                    self.advance();
                    tokens.push(TokenTypes::RParen);
                }
                ',' => {
                    self.advance();
                    tokens.push(TokenTypes::Comma);
                }

                // Mathematical operators
                '+' | '-' | '*' | '/' | '%' | '^' => {
                    let c = self.peek().unwrap();
                    self.advance();
                    tokens.push(TokenTypes::Operator(c.to_string()));
                }

                // Possible identifiers or multi-word operators
                _ => {
                    if c.is_alphabetic() {
                        if let Some(op_token) = self.try_multiword_operator() {
                            tokens.push(op_token);
                        } else {
                            tokens.push(self.consume_ident());
                        }
                    } else {
                        // Unknown characters are skipped.
                        self.advance();
                    }
                }
            }
        }

        tokens
    }

    // endregion

    // region: STR literal

    /// Consumes a string literal of the form:
    /// `STR(any content here)`
    ///
    /// Nested parentheses inside STR(...) are supported by keeping a depth counter.
    fn consume_str_literal(&mut self) -> TokenTypes {
        self.consume_exact("STR(");

        let start = self.pos;
        let mut depth = 1;

        while let Some(c) = self.peek() {
            self.advance();

            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        // slice inside parentheses, excluding final ')'
                        let content = &self.src[start .. self.pos - 1];
                        return TokenTypes::LiteralString(content.to_string());
                    }
                }
                _ => {}
            }
        }

        // If here: unterminated literal
        TokenTypes::LiteralString(String::new())
    }

    // endregion

    // region: identifiers

    /// Consumes an identifier: `[a-zA-Z0-9_-]+`
    ///
    /// Reserved words are handled later in the parser.
    fn consume_ident(&mut self) -> TokenTypes {
        let start = self.pos;

        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                self.advance();
            } else {
                break;
            }
        }

        let text = &self.src[start..self.pos];
        TokenTypes::Ident(text.to_string())
    }

    // endregion

    // region: multi-word operators

    /// Attempts to match operator phrases from the `OPERATORS` table.
    ///
    /// Uses `maximal munch` — longest match wins.
    fn try_multiword_operator(&mut self) -> Option<TokenTypes> {
        for op in OPERATORS {
            if self.lookahead_multiword(op) {
                self.consume_multiword(op);
                return Some(TokenTypes::Operator(op.to_string()));
            }
        }
        None
    }

    fn lookahead_multiword(&self, phrase: &str) -> bool {
        let len = phrase.len();
        let end = self.pos + len;

        if end > self.src.len() {
            return false;
        }

        &self.src[self.pos .. end].to_uppercase() == phrase
    }

    fn consume_multiword(&mut self, phrase: &str) {
        self.pos += phrase.len();
    }

    // endregion

    // region: numeric literals

    /// Parses numeric tokens with optional decimals and exponents:
    /// - `42`
    /// - `3.14`
    /// - `1e5`
    /// - `2.5E-10`
    fn consume_number(&mut self) -> TokenTypes {
        let start = self.pos;

        let mut has_dot = false;
        let mut has_exp = false;

        while let Some(c) = self.peek() {
            match c {
                '0'..='9' => self.advance(),

                // decimal separator
                '.' if !has_dot => {
                    has_dot = true;
                    self.advance();
                }

                // scientific notation exponent
                'e' | 'E' if !has_exp => {
                    has_exp = true;
                    self.advance();

                    // optional + or - after E
                    if let Some(next) = self.peek() {
                        if next == '+' || next == '-' {
                            self.advance();
                        }
                    }
                }

                _ => break,
            }
        }

        let text = &self.src[start .. self.pos];
        let value: f64 = text.parse().unwrap();

        TokenTypes::LiteralNumber(value)
    }

    // endregion

    // region: helpers

    /// Returns the next character without consuming it.
    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    /// Consumes the next character.
    fn advance(&mut self) {
        if let Some(c) = self.peek() {
            self.pos += c.len_utf8();
        }
    }

    fn lookahead_is(&self, s: &str) -> bool {
        self.src[self.pos..].starts_with(s)
    }

    /// Consumes an exact matched sequence.
    fn consume_exact(&mut self, s: &str) {
        assert!(self.src[self.pos..].starts_with(s));
        self.pos += s.len();
    }

    // endregion
}



#[cfg(test)]
mod tests {
    use super::*;

    // region: number parsing tests

    /// Ensures simple numeric expressions are tokenized correctly.
    ///
    /// Input: `2 + 3`
    /// Output tokens:
    /// - LiteralNumber(2.0)
    /// - Operator("+")
    /// - LiteralNumber(3.0)
    #[test]
    fn test_simple_number_tokens() {
        // Arrange
        let mut lexer = Lexer::new("2 + 3");

        // Act
        let tokens = lexer.tokenize();

        // Assert
        assert_eq!(tokens.len(), 3);

        assert!(matches!(tokens[0], TokenTypes::LiteralNumber(2.0)));
        assert!(matches!(
            tokens[1],
            TokenTypes::Operator(ref s) if s == "+"
        ));
        assert!(matches!(tokens[2], TokenTypes::LiteralNumber(3.0)));
    }

    // endregion

    // region: string literal tests

    /// Verifies that `STR(...)` captures the entire inner content
    /// — including whitespace — as a single literal string token.
    ///
    /// Input: `STR(john doe)`
    /// Output: `LiteralString("john doe")`
    #[test]
    fn test_str_literal() {
        // Arrange
        let mut lexer = Lexer::new("STR(john doe)");

        // Act
        let tokens = lexer.tokenize();

        // Assert
        assert_eq!(tokens.len(), 1);
        assert!(matches!(
            tokens[0],
            TokenTypes::LiteralString(ref s) if s == "john doe"
        ));
    }

    // endregion

    // region: multi-word operator tests

    /// Ensures multi-word operators are recognized as **single tokens**
    /// using maximal-munch logic from the operator table.
    ///
    /// Input:
    /// `username IS NOT EQUAL STR(a b)`
    ///
    /// Expected:
    /// - Ident("username")
    /// - Operator("IS NOT EQUAL")
    /// - LiteralString("a b")
    #[test]
    fn test_multiword_operator() {
        // Arrange
        let mut lexer = Lexer::new("username IS NOT EQUAL STR(a b)");

        // Act
        let tokens = lexer.tokenize();

        // Assert: second token must be the full operator
        assert!(matches!(
            tokens[1],
            TokenTypes::Operator(ref op) if op == "IS NOT EQUAL"
        ));
    }

    // endregion
}
