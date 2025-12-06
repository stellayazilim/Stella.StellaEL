pub trait PrecedenceGroup {
    /// Lower means higher priority.
    fn precedence(&self) -> u8;

    /// All operator definitions belonging to this precedence group.
    fn operators(&self) -> Vec<OperatorDefinition>;
}



use std::collections::HashMap;

pub struct PrecedenceFactory;

impl PrecedenceFactory {
    pub fn build(groups: Vec<Box<dyn PrecedenceGroup>>)
                 -> HashMap<String, OperatorInfo>
    {
        let mut table = HashMap::new();

        // Sort by precedence: low number = high priority
        let mut sorted = groups;
        sorted.sort_by_key(|g| g.precedence());

        let mut base: u8 = 200;

        for group in sorted {
            let prec = group.precedence();

            for def in group.operators() {
                let lbp = base - prec;
                let rbp = lbp + 1;

                for name in def.names {
                    table.insert(
                        name.to_string(),
                        OperatorInfo {
                            lbp,
                            rbp,
                            kind: def.kind.clone(),
                        }
                    );
                }
            }
        }

        table
    }
}


pub struct PrefixNot;

impl PrecedenceGroup for PrefixNot {
    fn precedence(&self) -> u8 { 0 } // highest priority
    fn operators(&self) -> Vec<OperatorDefinition> {
        vec![
            OperatorDefinition {
                names: vec!["NOT"],
                kind: FunctionKind::Prefix,
            }
        ]
    }
}



pub struct ComparisonOps;

impl PrecedenceGroup for ComparisonOps {
    fn precedence(&self) -> u8 { 10 }
    fn operators(&self) -> Vec<OperatorDefinition> {
        vec![
            OperatorDefinition {
                names: vec![
                    "EQ", "NEQ", "GT", "LT", "GTE", "LTE",
                    "NOT EQ", "NOT GT", "NOT LT",
                    "IS EQUAL", "IS NOT EQUAL",
                ],
                kind: FunctionKind::Infix,
            }
        ]
    }
}


pub struct LogicalOps;

impl PrecedenceGroup for LogicalOps {
    fn precedence(&self) -> u8 { 20 }
    fn operators(&self) -> Vec<OperatorDefinition> {
        vec![
            OperatorDefinition {
                names: vec!["AND"],
                kind: FunctionKind::Infix,
            },
            OperatorDefinition {
                names: vec!["OR"],
                kind: FunctionKind::Infix,
            }
        ]
    }
}


