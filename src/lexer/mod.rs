use crate::function::FunctionRegistry;
use crate::token_type::TokenTypes;

/// Lexer for StellaEL.
///
/// Multi-word identifiers (e.g. `"NOT EQ"`, `"IS NOT EQUAL"`)
/// are merged using the `FunctionRegistry`'s `multiword_names` list.
pub struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    reg: &'a FunctionRegistry,
}


struct Tokenizer;

impl Tokenizer {
    fn consume_input (str: & mut str) {}
}

impl<'a> Lexer<'a> {
    pub fn new(registry: &'a FunctionRegistry, src: &'a str) -> Self {
        Self { src, pos: 0, reg: registry }
    }

    /// Main tokenize entry
    pub fn tokenize(&mut self) -> Vec<TokenTypes> {
        let mut tokens = vec![];

        while let Some(c) = self.peek() {
            match c {
                // ----------------------------
                // Whitespace
                // ----------------------------
                c if c.is_whitespace() => { self.advance(); }
                // ----------------------------
                // Keywords: AS / OF
                // ----------------------------
                'A' | 'a' if self.lookahead_keyword("AS") => {
                    self.consume_exact("AS");
                    tokens.push(TokenTypes::As);
                }
                'O' | 'o' if self.lookahead_keyword("OF") => {
                    self.consume_exact("OF");
                    tokens.push(TokenTypes::Of);
                }
                // ----------------------------
                // STR(...) literal
                // ----------------------------
                'S' | 's' if self.lookahead_is_case_insensitive("STR(") => {
                    tokens.push(self.consume_str_literal());
                }
                // ----------------------------
                // Number literal
                // ----------------------------
                '0'..='9' => {
                    tokens.push(self.consume_number());
                }
                // ----------------------------
                // Punctuation tokens
                // ----------------------------
                '{' => { self.advance(); tokens.push(TokenTypes::LBrace); }
                '}' => { self.advance(); tokens.push(TokenTypes::RBrace); }

                '[' => { self.advance(); tokens.push(TokenTypes::LBracket); }
                ']' => { self.advance(); tokens.push(TokenTypes::RBracket); }

                '|' => {
                    self.advance();
                    tokens.push(TokenTypes::Pipe);
                }
                '(' => { self.advance(); tokens.push(TokenTypes::LParen); }
                ')' => { self.advance(); tokens.push(TokenTypes::RParen); }
                ':' => { self.advance(); tokens.push(TokenTypes::Colon); }
                ',' => { self.advance(); tokens.push(TokenTypes::Comma); }
                '.' => { self.advance(); tokens.push(TokenTypes::Dot); }
                ';' => { self.advance(); tokens.push(TokenTypes::Semicolon); }
                // ----------------------------
                // Identifiers (including multi-word)
                // ----------------------------
                _ if c.is_alphabetic() => {
                    tokens.push(self.consume_multiword_ident());
                }
                // ----------------------------
                // Unknown → skip
                // ----------------------------
                _ => { self.advance(); }
            }
        }

        tokens.push(TokenTypes::EOF);
        tokens
    }

    // ---------------- STR literal -----------------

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
                        let content = &self.src[start..self.pos - 1];
                        return TokenTypes::LiteralString(content.to_string());
                    }
                }
                _ => {}
            }
        }

        TokenTypes::LiteralString(String::new())
    }



    // ============================================================
    // Multi-word ident
    // ============================================================
    fn consume_multiword_ident(&mut self) -> TokenTypes {
        let mut words = vec![self.consume_ident_text().to_ascii_uppercase()];

        loop {
            self.skip_spaces();

            let next_word_opt = self.peek_word();
            let next_word = match next_word_opt {
                Some(w) => w.to_ascii_uppercase(),
                None => break,
            };

            let candidate = format!("{} {}", words.join(" "), next_word);

            // multiword list comes from registry
            if self.reg.multiword_names.contains(&candidate) {
                // consume the next word
                self.consume_word();
                words.push(next_word);
                continue;
            }

            break;
        }

        TokenTypes::Ident(words.join(" "))
    }

    // ============================================================
    // Identifier text
    // ============================================================
    fn consume_ident_text(&mut self) -> String {
        let start = self.pos;
        self.consume_word();
        self.src[start .. self.pos].to_string()
    }



    fn skip_spaces(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_whitespace() {
                self.advance();
            } else {
                break;
            }
        }
    }

    // fn lookahead_is(&self, s: &str) -> bool {
    //     self.src[self.pos..].starts_with(s)
    // }

    fn lookahead_is_case_insensitive(&self, s: &str) -> bool {
        self.src[self.pos..].to_ascii_uppercase().starts_with(&s.to_ascii_uppercase())
    }

    fn lookahead_keyword(&self, kw: &str) -> bool {
        let src_up = self.src[self.pos..].to_ascii_uppercase();
        if !src_up.starts_with(kw) {
            return false;
        }
        // boundary check
        if let Some(ch) = src_up.chars().nth(kw.len()) {
            !ch.is_alphanumeric()
        } else {
            true
        }
    }


    // fn consume_exact_case_insensitive(&mut self, s: &str) {
    //     assert!(self.lookahead_is_case_insensitive(s));
    //     self.pos += s.len();
    // }

    fn peek_word(&self) -> Option<String> {
        let mut temp = self.pos;
        let mut buf = String::new();

        while temp < self.src.len() {
            let c = self.src[temp..].chars().next().unwrap();
            if c.is_alphanumeric() || c == '_' || c == '-' {
                buf.push(c);
                temp += c.len_utf8();
            } else {
                break;
            }
        }

        if buf.is_empty() { None } else { Some(buf) }
    }

    fn consume_word(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                self.advance();
            } else {
                break;
            }
        }
    }



    // ---------------- Numbers -----------------

    fn consume_number(&mut self) -> TokenTypes {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || c == '.' {
                self.advance();
            } else {
                break;
            }
        }
        let text = &self.src[start..self.pos];
        TokenTypes::LiteralNumber(text.parse::<f64>().unwrap())
    }

    // ---------------- Ident -----------------

    // fn consume_ident(&mut self) -> TokenTypes {
    //     let start = self.pos;
    //     self.consume_word();
    //     TokenTypes::Ident(self.src[start..self.pos].to_string())
    // }

    // ---------------- Helpers -----------------

    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn advance(&mut self) {
        if let Some(c) = self.peek() {
            self.pos += c.len_utf8();
        }
    }

    // fn lookahead(&self, kw: &str) -> bool {
    //     self.src[self.pos..].starts_with(kw)
    // }

    fn consume_exact(&mut self, s: &str) {
        self.pos += s.len();
    }
}

