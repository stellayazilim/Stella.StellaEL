
pub enum FnSigKind {
    /// STR(x), ABS(x), LEN(x) gibi fonksiyonlar
    Normal,

    /// PERC(30) OF X, NTH(4) OF X gibi OF continuation isteyen fonksiyonlar
    Continuation,
}


pub struct FnSig {
    pub name: &'static str,
    pub arity: usize,
    pub kind: FnSigKind,
}


pub const FUNCTIONS: &[FnSig] = &[
    FnSig {
        name: "STR",
        arity: 1,
        kind: FnSigKind::Normal,
    },
    FnSig {
        name: "ABS",
        arity: 1,
        kind: FnSigKind::Normal,
    },
    FnSig {
        name: "LEN",
        arity: 1,
        kind: FnSigKind::Normal,
    },
    FnSig {
        name: "PERC",
        arity: 1,
        kind: FnSigKind::Continuation,
    },
    FnSig {
        name: "NTH",
        arity: 1,
        kind: FnSigKind::Continuation,
    },
];
