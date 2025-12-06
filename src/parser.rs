use crate::ast::Expr;
use crate::function::{FunctionKind, FunctionRegistry};
use crate::token_type::TokenTypes;

pub struct Parser<'a> {
    tokens: Vec<TokenTypes>,
    pos: usize,
    reg: &'a FunctionRegistry,
}

impl<'a> Parser<'a> {
    pub fn new(reg: &'a FunctionRegistry, tokens: Vec<TokenTypes>) -> Self {
        Self { tokens, pos: 0, reg }
    }

    /// Expression entry point.
    ///
    /// Burayı multi-statement destekler hale getirdik:
    ///   expr ; expr ; expr  →  Expr::Statements([...])
    /// Tek ifade varsa direkt o Expr döner.
    pub fn parse_expression(&mut self) -> Expr {
        // İlk ifadeyi normal Pratt parser ile al
        let mut exprs = Vec::new();
        exprs.push(self.parse_precedence(0));

        // ';' gördükçe yeni ifade parse et
        while matches!(self.peek(), TokenTypes::Semicolon) {
            self.advance(); // consume ';'

            // Şimdilik trailing ';' desteklemiyoruz:
            // Yani mutlaka bir sonraki token geçerli bir ifade başlatmalı.
            exprs.push(self.parse_precedence(0));
        }

        if exprs.len() == 1 {
            exprs.pop().unwrap()
        } else {
            Expr::Statements(exprs)
        }
    }

    fn parse_precedence(&mut self, min_bp: u8) -> Expr {
        let mut lhs = self.parse_prefix();

        loop {
            // ----------------------------------
            // POSTFIX:   a.b  (field access)
            // ----------------------------------
            match self.peek().clone() {
                TokenTypes::Dot => {
                    self.advance(); // consume '.'

                    let field = match self.peek().clone() {
                        TokenTypes::Ident(s) => {
                            self.advance();
                            s
                        }
                        TokenTypes::LiteralNumber(n) => {
                            self.advance();
                            n.to_string()
                        }
                        other => panic!("Expected field name after '.', got {:?}", other),
                    };

                    lhs = Expr::FieldAccess {
                        object: Box::new(lhs),
                        field,
                    };

                    continue;
                }

                _ => {}
            }

            // ----------------------------------
            // POSTFIX:   <func_call> OF <expr>
            // ----------------------------------
            match self.peek().clone() {
                TokenTypes::Of => {
                    self.advance();

                    let rhs = self.parse_precedence(255);

                    match lhs {
                        Expr::FuncCall { name, params, owned: None } => {
                            lhs = Expr::FuncCall {
                                name,
                                params,
                                owned: Some(Box::new(rhs)),
                            };
                        }
                        _ => panic!("OF can only be applied to a function call"),
                    }

                    continue;
                }
                _ => {}
            }

            // ----------------------------------
            // INFIX operator
            // ----------------------------------
            let token = self.peek().clone();
            match token {
                TokenTypes::Ident(raw_op) => {
                    if let Some(canonical) = self.reg.resolve(&raw_op) {
                        let func = self.reg.get(canonical).unwrap();

                        if !matches!(func.kind, FunctionKind::Infix) {
                            break;
                        }

                        if func.lbp < min_bp {
                            break;
                        }

                        self.advance();
                        let rhs = self.parse_precedence(func.rbp);

                        lhs = Expr::FuncCall {
                            name: canonical.to_string(),
                            params: vec![lhs, rhs],
                            owned: None,
                        };

                        continue;
                    }
                }
                _ => {}
            }

            break;
        }

        // ----------------------------------
        // ALIAS: expr AS name
        // ----------------------------------
        loop {
            match self.peek() {
                TokenTypes::As => {
                    self.advance();

                    let alias = match self.peek().clone() {
                        TokenTypes::Ident(s) => {
                            self.advance();
                            s
                        }
                        other => panic!("Expected identifier after AS, got {:?}", other),
                    };

                    lhs = Expr::Alias {
                        alias,
                        expr: Box::new(lhs),
                    };

                    continue;
                }

                _ => break,
            }
        }
        lhs
    }


    // ============================================================
    // Prefix parser
    // ============================================================
    fn parse_prefix(&mut self) -> Expr {
        let token = self.peek().clone();

        match token {
            // --------------------------
            // literal number
            // --------------------------
            TokenTypes::LiteralNumber(n) => {
                self.advance();
                Expr::LiteralNumber(n)
            }

            // --------------------------
            // literal string
            // --------------------------
            TokenTypes::LiteralString(s) => {
                self.advance();
                Expr::LiteralString(s)
            }

            // --------------------------
            // identifier OR prefix function
            // --------------------------
            TokenTypes::Ident(ref name) => {
                let id = name.clone();
                self.advance();

                // ------------------------------------------
                // FUNCTION CALL:    IDENT '(' args ')'
                // ------------------------------------------
                if let TokenTypes::LParen = self.peek().clone() {
                    self.advance(); // consume '('
                    let mut args = vec![];

                    // boş call:   F()
                    if let TokenTypes::RParen = self.peek().clone() {
                        self.advance(); // )
                    } else {
                        loop {
                            // arg olarak tam expression parse ediyoruz
                            args.push(self.parse_expression());

                            match self.peek().clone() {
                                TokenTypes::Comma => { self.advance(); }
                                TokenTypes::RParen => { self.advance(); break; }
                                other => panic!("Unexpected token in function call args: {:?}", other),
                            }
                        }
                    }

                    // Canonical isim varsa resolve et
                    let fname = if let Some(canonical) = self.reg.resolve(&id) {
                        canonical.to_string()
                    } else {
                        id // tanımsızsa literal function adı
                    };

                    return Expr::FuncCall {
                        name: fname,
                        params: args,
                        owned: None,
                    };
                }

                // ------------------------------------------
                // Normal IDENT
                // ------------------------------------------
                Expr::Ident(id)
            }

            // --------------------------
            // array literal: [ ... ]
            // --------------------------
            TokenTypes::LBracket => self.parse_array(),

            // --------------------------
            // object literal: { ... }
            // --------------------------
            TokenTypes::LBrace => self.parse_object(),

            // --------------------------
            // parenthesized group: ( expr )
            // --------------------------
            TokenTypes::LParen => {
                self.advance();
                // Parantez içinde de multi-statement'e izin veriyorsun:
                // (a; b; c) → Expr::Statements([...])
                let expr = self.parse_expression();

                match self.advance() {
                    Some(TokenTypes::RParen) => expr,
                    other => panic!("Expected ')', got {:?}", other),
                }
            }

            // --------------------------
            // invalid prefix
            // --------------------------
            t => panic!("Unexpected token in prefix: {:?}", t),
        }
    }

    // ============================================================
    // Array parser
    // ============================================================
    fn parse_array(&mut self) -> Expr {
        self.advance(); // consume [

        let mut items = vec![];

        if matches!(self.peek(), TokenTypes::RBracket) {
            self.advance();
            return Expr::ArrayLiteral(items);
        }

        loop {
            let v = self.parse_expression();
            items.push(v);

            match self.peek() {
                TokenTypes::Comma => {
                    self.advance();
                }
                TokenTypes::RBracket => {
                    self.advance();
                    break;
                }
                t => panic!("Unexpected token in array: {:?}", t),
            }
        }

        Expr::ArrayLiteral(items)
    }

    // ============================================================
    // Object parser
    // ============================================================
    fn parse_object(&mut self) -> Expr {
        self.advance(); // consume {

        let mut fields = vec![];

        if matches!(self.peek(), TokenTypes::RBrace) {
            self.advance();
            return Expr::ObjectLiteral(fields);
        }

        loop {
            let key = self.parse_object_key();

            self.expect(TokenTypes::Colon);

            let value = self.parse_expression();
            fields.push((key, value));

            match self.peek() {
                TokenTypes::Comma => { self.advance(); }
                TokenTypes::RBrace => { self.advance(); break; }
                other => panic!("Unexpected token in object literal: {:?}", other),
            }
        }

        Expr::ObjectLiteral(fields)
    }

    // ============================================================
    // Object literal key parser
    // ============================================================
    fn parse_object_key(&mut self) -> String {
        match self.peek().clone() {
            TokenTypes::Ident(s) => {
                self.advance();
                s
            }

            TokenTypes::Pipe => {
                self.advance(); // consume |

                let mut buf = String::new();

                loop {
                    match self.advance() {
                        Some(TokenTypes::Ident(part)) => {
                            if !buf.is_empty() {
                                buf.push(' ');
                            }
                            buf.push_str(&part);
                        }
                        Some(TokenTypes::Pipe) => break, // closing |
                        other => panic!("Invalid token inside |key|: {:?}", other),
                    }
                }

                buf
            }

            other => panic!("Expected object key, got {:?}", other),
        }
    }

    // ============================================================
    // Helpers
    // ============================================================
    fn expect(&mut self, t: TokenTypes) {
        let got = self.advance();
        if got != Some(t.clone()) {
            panic!("Expected {:?}, got {:?}", t, got);
        }
    }

    fn peek(&self) -> &TokenTypes {
        self.tokens.get(self.pos).unwrap()
    }

    fn advance(&mut self) -> Option<TokenTypes> {
        let v = self.tokens.get(self.pos).cloned();
        self.pos += 1;
        v
    }
}
