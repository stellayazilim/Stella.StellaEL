//! Turning source text into tokens.
//!
//! # Words and operator spellings
//!
//! The lexer reads whole words and only then asks the registry what they mean.
//! It never matches an operator against raw characters, which is what used to
//! make `order` lex as `OR` followed by `der`, and `notes` as `NOT` followed by
//! `es`.
//!
//! Multi-word spellings are matched by maximal munch. Starting at a word, the
//! lexer keeps taking words while the accumulated phrase is the beginning of
//! *some* registered spelling, remembering the longest complete spelling it
//! passed through:
//!
//! ```text
//!   IS                 not a spelling, but a prefix     → keep going
//!   IS NOT             not a spelling, but a prefix     → keep going
//!   IS NOT EQUAL       a spelling                       → remember it
//!   IS NOT EQUAL STR   neither                          → stop, emit NEQ
//! ```
//!
//! Requiring a complete spelling at every step is what made three-word
//! operators unreachable: matching stopped at `IS NOT`, which is not a name.
//! Scanning the registry in declaration order had the mirror problem — `GT`
//! appeared before `GTE`, so `age GTE 18` lexed as `age GT` followed by an
//! identifier `E`, and silently compared the wrong way.
//!
//! # Failure
//!
//! Anything unrecognised is an error carrying the span that caused it. The
//! lexer used to skip characters it did not know, so `2 @ 3` produced the two
//! tokens `2` and `3`, and the parser then answered `2`.

use crate::error::{CompileError, CompileErrorKind, Span};
use crate::function::FunctionRegistry;
use crate::token_type::{Token, TokenKind};

/// Words that mean something to the grammar itself rather than to the
/// registry.
///
/// Checked only after operator matching fails, so a spelling such as
/// `IS NOT NULL` is still recognised as one operator even though `NULL` on its
/// own is a keyword.
fn keyword(word: &str) -> Option<TokenKind> {
    match word.to_uppercase().as_str() {
        "TRUE" => Some(TokenKind::True),
        "FALSE" => Some(TokenKind::False),
        "NULL" => Some(TokenKind::Null),
        "AS" => Some(TokenKind::As),
        "OF" => Some(TokenKind::Of),
        _ => None,
    }
}

/// Converts source text into a token stream.
pub struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    registry: &'a FunctionRegistry,
}

impl<'a> Lexer<'a> {
    pub fn new(registry: &'a FunctionRegistry, src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            registry,
        }
    }

    /// Tokenizes the whole input, always ending with [`TokenKind::Eof`].
    ///
    /// The trailing `Eof` means the parser always has a token to point at, so
    /// "unexpected end of input" can carry a position instead of running off
    /// the end of the stream.
    pub fn tokenize(&mut self) -> Result<Vec<Token>, CompileError> {
        let mut tokens: Vec<Token> = Vec::new();

        loop {
            self.skip_whitespace();

            let Some(c) = self.peek() else { break };
            let start = self.pos;

            let token = match c {
                '(' => self.single(TokenKind::LParen),
                ')' => self.single(TokenKind::RParen),
                '[' => self.single(TokenKind::LBracket),
                ']' => self.single(TokenKind::RBracket),
                '{' => self.single(TokenKind::LBrace),
                '}' => self.single(TokenKind::RBrace),
                ',' => self.single(TokenKind::Comma),
                ':' => self.single(TokenKind::Colon),
                ';' => self.single(TokenKind::Semicolon),
                '|' => self.single(TokenKind::Pipe),

                '+' | '-' | '*' | '/' | '%' | '^' => {
                    self.advance();
                    Token::new(
                        TokenKind::Operator(c.to_string()),
                        Span::new(start, self.pos),
                    )
                }

                // A dot is a field separator after a value, and the start of a
                // number otherwise. `items.0` reads a position; `.5` is a
                // number, and so is the `.5` in `total + .5`.
                '.' => {
                    let after_value = tokens.last().is_some_and(|t| ends_a_value(&t.kind));

                    if !after_value && self.peek_at(1).is_some_and(|n| n.is_ascii_digit()) {
                        self.lex_number()?
                    } else {
                        self.single(TokenKind::Dot)
                    }
                }

                '0'..='9' => self.lex_number()?,

                c if is_word_start(c) => self.lex_word()?,

                other => {
                    self.advance();
                    return Err(CompileError::new(
                        CompileErrorKind::UnexpectedCharacter(other),
                        Span::new(start, self.pos),
                    ));
                }
            };

            tokens.push(token);
        }

        tokens.push(Token::new(
            TokenKind::Eof,
            Span::new(self.src.len(), self.src.len()),
        ));

        Ok(tokens)
    }

    /// A word, which may turn out to be a string literal, an operator spelling,
    /// a keyword, or an identifier — in that order of preference.
    fn lex_word(&mut self) -> Result<Token, CompileError> {
        let start = self.pos;
        let (first, after_first) = self.read_word_at(start).expect("caller checked for a word");

        // `STR(` is a literal rather than a call, and its contents are taken
        // verbatim. The parenthesis must follow immediately, so `STR` stays
        // usable as an ordinary name elsewhere.
        if first.eq_ignore_ascii_case("STR") && self.char_at(after_first) == Some('(') {
            self.pos = after_first;
            return self.lex_string_literal(start);
        }

        if let Some((phrase, end)) = self.match_operator(start) {
            self.pos = end;
            return Ok(Token::new(
                TokenKind::Operator(phrase),
                Span::new(start, end),
            ));
        }

        self.pos = after_first;
        let span = Span::new(start, after_first);

        Ok(match keyword(first) {
            Some(kind) => Token::new(kind, span),
            None => Token::new(TokenKind::Ident(first.to_string()), span),
        })
    }

    /// Finds the longest registered operator spelling starting at `from`.
    ///
    /// Returns the normalized phrase and the byte offset just past it, or
    /// `None` when the words there do not name an operator.
    fn match_operator(&self, from: usize) -> Option<(String, usize)> {
        let mut phrase = String::new();
        let mut cursor = from;
        let mut best: Option<(String, usize)> = None;

        for _ in 0..self.registry.max_words() {
            let word_start = if phrase.is_empty() {
                cursor
            } else {
                self.skip_whitespace_from(cursor)
            };

            let Some((word, word_end)) = self.read_word_at(word_start) else {
                break;
            };

            if !phrase.is_empty() {
                phrase.push(' ');
            }
            phrase.push_str(&word.to_uppercase());
            cursor = word_end;

            if self.registry.is_spelling(&phrase) {
                best = Some((phrase.clone(), cursor));
            }

            // Only keep consuming while the phrase could still grow into a
            // longer registered spelling.
            if !self.registry.is_prefix(&phrase) {
                break;
            }
        }

        best
    }

    /// A `STR(...)` literal. `self.pos` is on the opening parenthesis.
    ///
    /// Everything up to the matching close parenthesis is taken exactly as
    /// written — no escapes, no trimming — and nested parentheses are balanced,
    /// so `STR(a(b)c)` is the five characters `a(b)c`.
    fn lex_string_literal(&mut self, start: usize) -> Result<Token, CompileError> {
        self.advance(); // the opening '('

        let content_start = self.pos;
        let mut depth = 1usize;

        while let Some(c) = self.peek() {
            let before = self.pos;
            self.advance();

            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        let content = self.src[content_start..before].to_string();
                        return Ok(Token::new(
                            TokenKind::Str(content),
                            Span::new(start, self.pos),
                        ));
                    }
                }
                _ => {}
            }
        }

        // Running out of input used to yield an empty string, so `STR(abc`
        // quietly became `""`.
        Err(CompileError::new(
            CompileErrorKind::UnterminatedString,
            Span::new(start, self.src.len()),
        ))
    }

    /// A numeric literal: `42`, `3.14`, `.5`, `1e5`, `2.5E-10`.
    ///
    /// Every malformed shape is reported rather than parsed as far as it goes.
    /// `1e` used to reach `parse().unwrap()` and panic; `1.2.3` used to lex as
    /// `1.2` followed by `3`, and the stray `3` was then ignored.
    fn lex_number(&mut self) -> Result<Token, CompileError> {
        let start = self.pos;

        self.take_digits();

        if self.peek() == Some('.') {
            self.advance();
            if self.take_digits() == 0 {
                return Err(self.malformed_number(start));
            }
        }

        if matches!(self.peek(), Some('e' | 'E')) {
            self.advance();
            if matches!(self.peek(), Some('+' | '-')) {
                self.advance();
            }
            if self.take_digits() == 0 {
                return Err(self.malformed_number(start));
            }
        }

        // A number that runs straight into a word or another dot is a typo,
        // not two tokens.
        if self.peek().is_some_and(|c| c == '.' || is_word_start(c)) {
            return Err(self.malformed_number(start));
        }

        let text = &self.src[start..self.pos];
        let span = Span::new(start, self.pos);

        match text.parse::<f64>() {
            Ok(value) if value.is_finite() => Ok(Token::new(TokenKind::Number(value), span)),
            _ => Err(CompileError::new(
                CompileErrorKind::MalformedNumber(text.to_string()),
                span,
            )),
        }
    }

    /// Builds a malformed-number error covering everything that looked like it
    /// belonged to the literal, so the diagnostic points at `1.2.3` rather than
    /// at a single character.
    fn malformed_number(&mut self, start: usize) -> CompileError {
        while self
            .peek()
            .is_some_and(|c| c.is_alphanumeric() || c == '.' || c == '_')
        {
            self.advance();
        }

        let span = Span::new(start, self.pos);
        CompileError::new(
            CompileErrorKind::MalformedNumber(self.src[start..self.pos].to_string()),
            span,
        )
    }

    fn take_digits(&mut self) -> usize {
        let mut count = 0;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.advance();
            count += 1;
        }
        count
    }

    /// The word beginning at `offset`, and where it ends.
    fn read_word_at(&self, offset: usize) -> Option<(&'a str, usize)> {
        let first = self.char_at(offset)?;
        if !is_word_start(first) {
            return None;
        }

        let mut end = offset + first.len_utf8();
        while let Some(c) = self.char_at(end) {
            if is_word_continue(c) {
                end += c.len_utf8();
            } else {
                break;
            }
        }

        Some((&self.src[offset..end], end))
    }

    fn single(&mut self, kind: TokenKind) -> Token {
        let start = self.pos;
        self.advance();
        Token::new(kind, Span::new(start, self.pos))
    }

    fn skip_whitespace(&mut self) {
        self.pos = self.skip_whitespace_from(self.pos);
    }

    fn skip_whitespace_from(&self, mut offset: usize) -> usize {
        while let Some(c) = self.char_at(offset) {
            if c.is_whitespace() {
                offset += c.len_utf8();
            } else {
                break;
            }
        }
        offset
    }

    fn peek(&self) -> Option<char> {
        self.char_at(self.pos)
    }

    fn peek_at(&self, ahead: usize) -> Option<char> {
        self.src[self.pos..].chars().nth(ahead)
    }

    fn char_at(&self, offset: usize) -> Option<char> {
        self.src.get(offset..).and_then(|rest| rest.chars().next())
    }

    fn advance(&mut self) {
        if let Some(c) = self.peek() {
            self.pos += c.len_utf8();
        }
    }
}

/// Whether a token can be the end of a value.
///
/// Used to tell `items.0` — a position within `items` — from `.5`, which is a
/// number. Only the first can follow something that produced a value.
fn ends_a_value(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Ident(_)
            | TokenKind::Number(_)
            | TokenKind::Str(_)
            | TokenKind::True
            | TokenKind::False
            | TokenKind::Null
            | TokenKind::RParen
            | TokenKind::RBracket
            | TokenKind::RBrace
    )
}

/// Whether `c` may begin an identifier.
///
/// Alphabetic in the Unicode sense, so `yaş` and `département` are names. The
/// old lexer sliced by byte offset while matching operators, which cut through
/// multi-byte characters and panicked on exactly these.
fn is_word_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

/// Whether `c` may continue an identifier.
///
/// Notably not `-`: allowing it made `price-discount` a single name, so the
/// subtraction an author wrote never happened.
fn is_word_continue(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Tokenizes `src`, for callers that do not need a lexer to hold on to.
pub fn tokenize(registry: &FunctionRegistry, src: &str) -> Result<Vec<Token>, CompileError> {
    Lexer::new(registry, src).tokenize()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex(src: &str) -> Result<Vec<TokenKind>, CompileError> {
        let registry = FunctionRegistry::new();
        Ok(tokenize(&registry, src)?
            .into_iter()
            .map(|t| t.kind)
            .filter(|k| !k.is_eof())
            .collect())
    }

    fn ident(name: &str) -> TokenKind {
        TokenKind::Ident(name.to_string())
    }

    fn op(spelling: &str) -> TokenKind {
        TokenKind::Operator(spelling.to_string())
    }

    #[test]
    fn lexes_a_simple_comparison() {
        assert_eq!(
            lex("age GT 18").unwrap(),
            vec![ident("age"), op("GT"), TokenKind::Number(18.0)]
        );
    }

    /// `GTE` must win over `GT`, whatever order the registry happens to hold.
    #[test]
    fn longest_spelling_wins() {
        assert_eq!(
            lex("age GTE 18").unwrap(),
            vec![ident("age"), op("GTE"), TokenKind::Number(18.0)]
        );
        assert_eq!(
            lex("age LTE 18").unwrap(),
            vec![ident("age"), op("LTE"), TokenKind::Number(18.0)]
        );
    }

    #[test]
    fn matches_multi_word_spellings_of_every_length() {
        assert_eq!(lex("a IS EQUAL b").unwrap()[1], op("IS EQUAL"));
        assert_eq!(lex("a NOT EQ b").unwrap()[1], op("NOT EQ"));
        assert_eq!(lex("a IS NOT EQUAL b").unwrap()[1], op("IS NOT EQUAL"));
        assert_eq!(lex("a IS LESS THAN b").unwrap()[1], op("IS LESS THAN"));
    }

    /// Reaching a three-word spelling means walking through `IS NOT`, which is
    /// not itself a name.
    #[test]
    fn walks_through_incomplete_phrases() {
        let tokens = lex("username IS NOT EQUAL STR(admin)").unwrap();
        assert_eq!(
            tokens,
            vec![
                ident("username"),
                op("IS NOT EQUAL"),
                TokenKind::Str("admin".to_string())
            ]
        );
    }

    /// Spellings are matched at word boundaries, so a name that merely starts
    /// with one is left alone.
    #[test]
    fn identifiers_beginning_with_an_operator_are_not_split() {
        for name in ["order", "notes", "android", "equity", "lteam", "internal"] {
            assert_eq!(lex(name).unwrap(), vec![ident(name)], "`{name}` was split");
        }
    }

    #[test]
    fn identifiers_keep_their_original_casing() {
        assert_eq!(lex("userName").unwrap(), vec![ident("userName")]);
        assert_eq!(lex("AGE").unwrap(), vec![ident("AGE")]);
    }

    #[test]
    fn operator_spellings_are_case_insensitive() {
        assert_eq!(lex("a is not equal b").unwrap()[1], op("IS NOT EQUAL"));
        assert_eq!(lex("a gt b").unwrap()[1], op("GT"));
    }

    /// Extra whitespace inside a spelling is not significant.
    #[test]
    fn multi_word_spellings_tolerate_odd_whitespace() {
        assert_eq!(lex("a IS  NOT\n EQUAL b").unwrap()[1], op("IS NOT EQUAL"));
    }

    #[test]
    fn non_ascii_identifiers_lex_rather_than_panic() {
        assert_eq!(
            lex("yaş GT 18").unwrap(),
            vec![ident("yaş"), op("GT"), TokenKind::Number(18.0)]
        );
        assert_eq!(lex("ağirlik").unwrap(), vec![ident("ağirlik")]);
        assert_eq!(lex("département").unwrap(), vec![ident("département")]);
    }

    #[test]
    fn lexes_arithmetic_operators() {
        assert_eq!(
            lex("2 + 3 * 4").unwrap(),
            vec![
                TokenKind::Number(2.0),
                op("+"),
                TokenKind::Number(3.0),
                op("*"),
                TokenKind::Number(4.0)
            ]
        );
    }

    /// A hyphen separates two names rather than joining them, so subtraction
    /// written without spaces still happens.
    #[test]
    fn a_hyphen_is_subtraction_not_part_of_a_name() {
        assert_eq!(
            lex("price-discount").unwrap(),
            vec![ident("price"), op("-"), ident("discount")]
        );
    }

    #[test]
    fn lexes_every_numeric_shape() {
        assert_eq!(lex("42").unwrap(), vec![TokenKind::Number(42.0)]);
        assert_eq!(lex("3.14").unwrap(), vec![TokenKind::Number(3.14)]);
        assert_eq!(lex(".5").unwrap(), vec![TokenKind::Number(0.5)]);
        assert_eq!(lex("1e5").unwrap(), vec![TokenKind::Number(100000.0)]);
        assert_eq!(lex("2.5E-10").unwrap(), vec![TokenKind::Number(2.5e-10)]);
    }

    #[test]
    fn malformed_numbers_are_reported() {
        for src in ["1e", "1e+", "1.", "1.2.3", "12abc"] {
            let err = lex(src).expect_err("`{src}` should not lex");
            assert!(
                matches!(err.kind, CompileErrorKind::MalformedNumber(_)),
                "`{src}` gave {:?}",
                err.kind
            );
        }
    }

    #[test]
    fn a_number_too_large_for_an_f64_is_rejected() {
        let err = lex("1e999").expect_err("1e999 is not finite");
        assert!(matches!(err.kind, CompileErrorKind::MalformedNumber(_)));
    }

    #[test]
    fn string_literals_take_their_contents_verbatim() {
        assert_eq!(
            lex("STR(john doe)").unwrap(),
            vec![TokenKind::Str("john doe".to_string())]
        );
        assert_eq!(
            lex("STR(a(b)c)").unwrap(),
            vec![TokenKind::Str("a(b)c".to_string())]
        );
        assert_eq!(
            lex("STR(  spaced  )").unwrap(),
            vec![TokenKind::Str("  spaced  ".to_string())]
        );
        assert_eq!(lex("STR()").unwrap(), vec![TokenKind::Str(String::new())]);
    }

    #[test]
    fn string_literals_may_be_written_in_lower_case() {
        assert_eq!(
            lex("str(john)").unwrap(),
            vec![TokenKind::Str("john".to_string())]
        );
    }

    /// An unclosed literal used to produce an empty string, which then compared
    /// equal to any other empty value.
    #[test]
    fn an_unterminated_string_is_an_error() {
        let err = lex("STR(abc").expect_err("the literal is never closed");
        assert_eq!(err.kind, CompileErrorKind::UnterminatedString);
    }

    /// `STR` only opens a literal when the parenthesis follows immediately.
    #[test]
    fn str_is_still_usable_as_a_name() {
        assert_eq!(lex("str").unwrap(), vec![ident("str")]);
        assert_eq!(lex("strategy").unwrap(), vec![ident("strategy")]);
    }

    /// Skipping unknown characters is how `2 @ 3` used to evaluate to `2`.
    #[test]
    fn unknown_characters_are_reported() {
        let err = lex("2 @ 3").expect_err("`@` means nothing");
        assert_eq!(err.kind, CompileErrorKind::UnexpectedCharacter('@'));

        let err = lex("age # 18").expect_err("`#` means nothing");
        assert_eq!(err.kind, CompileErrorKind::UnexpectedCharacter('#'));
    }

    #[test]
    fn lexes_keywords_and_literals() {
        assert_eq!(lex("TRUE").unwrap(), vec![TokenKind::True]);
        assert_eq!(lex("false").unwrap(), vec![TokenKind::False]);
        assert_eq!(lex("NULL").unwrap(), vec![TokenKind::Null]);
        assert_eq!(lex("5 AS x").unwrap()[1], TokenKind::As);
        assert_eq!(lex("NTH(1) OF items").unwrap()[4], TokenKind::Of);
    }

    /// `NULL` is a keyword on its own, but `IS NOT NULL` is one operator.
    #[test]
    fn a_keyword_inside_a_spelling_does_not_end_the_match() {
        assert_eq!(lex("email IS NOT NULL").unwrap()[1], op("IS NOT NULL"));
        assert_eq!(lex("email IS NULL").unwrap()[1], op("IS NULL"));
    }

    /// `NOT` is a prefix operator and `NOT EMPTY` a postfix one; the longer
    /// spelling wins where both could start.
    #[test]
    fn shorter_and_longer_spellings_sharing_a_first_word() {
        assert_eq!(lex("NOT active").unwrap(), vec![op("NOT"), ident("active")]);
        assert_eq!(
            lex("email NOT EMPTY").unwrap(),
            vec![ident("email"), op("NOT EMPTY")]
        );
    }

    #[test]
    fn lexes_punctuation_for_collections_and_field_access() {
        assert_eq!(
            lex("[1, 2]").unwrap(),
            vec![
                TokenKind::LBracket,
                TokenKind::Number(1.0),
                TokenKind::Comma,
                TokenKind::Number(2.0),
                TokenKind::RBracket
            ]
        );
        assert_eq!(
            lex("user.name").unwrap(),
            vec![ident("user"), TokenKind::Dot, ident("name")]
        );
        assert_eq!(
            lex("{k: 1}").unwrap(),
            vec![
                TokenKind::LBrace,
                ident("k"),
                TokenKind::Colon,
                TokenKind::Number(1.0),
                TokenKind::RBrace
            ]
        );
    }

    /// A dot after a value selects from it; a dot anywhere else opens a number.
    #[test]
    fn a_dot_is_field_access_after_a_value_and_a_number_otherwise() {
        assert_eq!(
            lex("items.0").unwrap(),
            vec![ident("items"), TokenKind::Dot, TokenKind::Number(0.0)]
        );
        assert_eq!(
            lex("STR(a).0").unwrap(),
            vec![
                TokenKind::Str("a".to_string()),
                TokenKind::Dot,
                TokenKind::Number(0.0)
            ]
        );

        assert_eq!(lex(".5").unwrap(), vec![TokenKind::Number(0.5)]);
        assert_eq!(
            lex("total + .5").unwrap(),
            vec![ident("total"), op("+"), TokenKind::Number(0.5)]
        );
        assert_eq!(
            lex("(.5)").unwrap(),
            vec![TokenKind::LParen, TokenKind::Number(0.5), TokenKind::RParen]
        );
    }

    #[test]
    fn empty_input_yields_only_end_of_input() {
        let registry = FunctionRegistry::new();
        let tokens = tokenize(&registry, "   ").unwrap();

        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].kind, TokenKind::Eof);
    }

    #[test]
    fn spans_point_at_the_text_that_produced_the_token() {
        let registry = FunctionRegistry::new();
        let src = "age IS NOT EQUAL 18";
        let tokens = tokenize(&registry, src).unwrap();

        assert_eq!(tokens[0].span.snippet(src), "age");
        assert_eq!(tokens[1].span.snippet(src), "IS NOT EQUAL");
        assert_eq!(tokens[2].span.snippet(src), "18");
    }

    #[test]
    fn spans_survive_multi_byte_characters() {
        let registry = FunctionRegistry::new();
        let src = "yaş GT 18";
        let tokens = tokenize(&registry, src).unwrap();

        assert_eq!(tokens[0].span.snippet(src), "yaş");
        assert_eq!(tokens[1].span.snippet(src), "GT");
    }

    /// Lexing stays linear in the length of the input. The previous
    /// implementation uppercased the entire remaining source at every `a`, `o`
    /// or `s`, which made a long expression quadratic.
    #[test]
    fn lexing_is_linear_in_input_length() {
        let registry = FunctionRegistry::new();

        let time = |count: usize| {
            let src = vec!["aaaa"; count].join(" ");
            let start = std::time::Instant::now();
            let tokens = tokenize(&registry, &src).unwrap();
            assert_eq!(tokens.len(), count + 1);
            start.elapsed().as_secs_f64()
        };

        // Warm up, then compare a size against eight times that size.
        time(1_000);
        let small = time(4_000);
        let large = time(32_000);

        // Quadratic growth would be ~64x. Allow generous headroom for a timer
        // that is noisy on small samples, while still failing on n².
        assert!(
            large < small * 24.0 + 0.05,
            "8x the input took {:.1}x the time, which looks quadratic",
            large / small.max(f64::EPSILON)
        );
    }
}
