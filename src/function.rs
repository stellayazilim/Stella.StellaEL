use std::collections::HashMap;

use crate::value;
use crate::value::Value;

#[derive(Debug, Clone)]
pub enum FunctionKind {
    Prefix,
    Infix,
    Postfix,
    Call,
}

#[derive(Clone)]
pub struct Function {
    pub kind: FunctionKind,
    pub lbp: u8,
    pub rbp: u8,
    pub evaluator: fn(&[value::Value], Option<&value::Value>, &mut value::Context) -> value::Value
}

pub struct FunctionRegistry {
    /// "NOT EQ", "IS NOT EQUAL" → canonical name "NEQ"
    pub alias_map: HashMap<String, String>,

    /// canonical name → Function
    pub functions: HashMap<String, Function>,

    /// lexer için multiword lookup listesi
    pub multiword_names: Vec<String>,
}

impl FunctionRegistry {
    pub fn new() -> Self {
        let mut reg = FunctionRegistry {
            alias_map: HashMap::new(),
            functions: HashMap::new(),
            multiword_names: Vec::new(),
        };

        reg.load_std_functions(); // <── otomatik std fonksiyonları yükleniyor

        reg
    }

    fn register(
        &mut self,
        canonical: &str,
        names: Vec<&str>,
        func: Function,
    ) {
        // Ana kayıt
        self.functions.insert(canonical.to_string(), func);

        // Aliaslara map eden tablo
        for name in names {
            let upper = name.to_ascii_uppercase();
            self.alias_map.insert(upper.clone(), canonical.to_string());

            // Lexer'ın multiword operatör algılamasında kullanılır
            if upper.contains(' ') {
                self.multiword_names.push(upper);
            }
        }
    }

    /// canonical name döner
    pub fn resolve(&self, name: &str) -> Option<&str> {
        self.alias_map.get(&name.to_ascii_uppercase()).map(|s| s.as_str())
    }

    pub fn get(&self, canonical: &str) -> Option<&Function> {
        self.functions.get(canonical)
    }



    fn load_std_functions(&mut self) {
        use FunctionKind::*;

        // ------------------------------------------
        // Equality
        // ------------------------------------------
        self.register(
            "EQ",
            vec!["EQ", "IS EQUAL"],
            Function {
                kind: Infix,
                lbp: 20,
                rbp: 21,
                evaluator: |params, _owned, _ctx| {
                    value::Value::Bool(params[0].equals(&params[1]))
                },
            },
        );

        self.register(
            "NEQ",
            vec!["NEQ", "NOT EQ", "IS NOT EQUAL"],
            Function {
                kind: Infix,
                lbp: 20,
                rbp: 21,
                evaluator: |params, _owned, _ctx| {
                    value::Value::Bool(!params[0].equals(&params[1]))
                },
            },
        );

        // ------------------------------------------
        // Comparisons
        // ------------------------------------------
        self.register(
            "GT",
            vec!["GT"],
            Function {
                kind: Infix,
                lbp: 10,
                rbp: 11,
                evaluator: |params, _owned, _ctx| {
                    value::Value::Bool(params[0].num() > params[1].num())
                }
            }
        );

        // ------------------------------------------
        // NOT (prefix)
        // ------------------------------------------
        self.register(
            "NOT",
            vec!["NOT"],
            Function {
                kind: Prefix,
                lbp: 30, // highest precedence
                rbp: 31,
                evaluator: |_params, _owned, _ctx| {
                    // gerçek NOT evaluator'ı override ediliyor
                    value::Value::Null
                },
            },
        );

        // ------------------------------------------
        // AND (short-circuit) — evaluator override edilir
        // ------------------------------------------
        self.register(
            "AND",
            vec!["AND"],
            Function {
                kind: Infix,
                lbp: 10,
                rbp: 11,
                evaluator: |_params, _owned, _ctx| {
                    // gerçek logic evaluator içinde override ediliyor
                    value::Value::Null
                },
            },
        );

        // ------------------------------------------
        // OR (short-circuit) — registry’ye ekleyelim
        // ------------------------------------------
        self.register(
            "OR",
            vec!["OR"],
            Function {
                kind: Infix,
                lbp: 5,  // lower precedence than AND
                rbp: 6,
                evaluator: |_params, _owned, _ctx| {
                    value::Value::Null
                },
            },
        );


        self.register(
            "LT",
            vec!["LT", "IS LESS THAN"],
            Function {
                kind: Infix,
                lbp: 10,
                rbp: 11,
                evaluator: |params, _owned, _ctx| {
                    value::Value::Bool(params[0].num() < params[1].num())
                }
            }
        );


        self.register(
            "NTH",
            vec!["NTH"],
            Function {
                kind: FunctionKind::Call,
                lbp: 0,
                rbp: 0,
                evaluator: |params, owned, _ctx| {
                    if params.len() != 1 {
                        return Value::Error("NTH expects exactly one parameter".into());
                    }

                    let idx = params[0].num() as usize;

                    match owned {
                        Some(Value::Array(arr)) => {
                            arr.get(idx).cloned().unwrap_or(Value::Null)
                        }
                        Some(Value::Object(map)) => {
                            let mut keys: Vec<_> = map.keys().cloned().collect();
                            keys.sort();
                            keys.get(idx)
                                .and_then(|k| map.get(k))
                                .cloned()
                                .unwrap_or(Value::Null)
                        }
                        _ => Value::Error("NTH requires owned ARRAY or OBJECT".into())
                    }
                }
            }
        );
    }

}
