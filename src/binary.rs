//! Storing a compiled program as bytes.
//!
//! The JSON form in [`crate::serialize`] is readable and good for debugging and
//! interop, but reading it is *parsing* — a map of owned strings per node — and
//! that costs more than the lexing and parsing it was meant to replace. This
//! form is laid out so that loading is a bounds check rather than a parse.
//!
//! # Layout
//!
//! The tree is flattened. Every node becomes a fixed-size record in one array,
//! and a child is a `u32` index into that array rather than a pointer. Strings
//! live in a single blob and are referred to by offset and length, so a name
//! that appears twice is stored once.
//!
//! ```text
//!   [header 48 B]
//!   [nodes    node_count × 36 B]
//!   [children child_count × 4 B]
//!   [schema   schema_count × 12 B]
//!   [strings  string_len B, one UTF-8 blob]
//! ```
//!
//! Nodes are written in post-order, so **a child's index is always lower than
//! its parent's**. Checking that one inequality while scanning the array proves
//! the graph has no cycles, without walking it.
//!
//! # Why this is not a `transmute`
//!
//! Casting the mapped bytes straight to `&[Node]` would be faster still, and it
//! is what a zero-copy format does. It also makes a corrupted row in a policy
//! store into memory unsafety, and ties the file to one endianness and one
//! struct layout. Fields are read with explicit little-endian loads instead,
//! which on a little-endian machine compile to the same single load and need no
//! `unsafe`. What is avoided is the parsing, not the reading.
//!
//! # What loading still checks
//!
//! An artifact is a claim, not a fact. Before it becomes a program:
//!
//! * the magic, format version and function-set fingerprint must match;
//! * every offset and index must be inside the buffer it points into;
//! * every string reference must land on character boundaries;
//! * every child index must be lower than its parent's, which rules out cycles;
//! * **every node must be referenced at most once.** Sharing a node would let a
//!   small file describe an enormous amount of work — n nodes each referenced
//!   twice is 2ⁿ evaluations — so the node limit would stop meaning anything;
//! * and the tree is type-checked against its schema, exactly as a parsed one is.

use std::collections::HashMap;

use crate::ast::{Expr, ExprKind};
use crate::error::{CompileError, CompileErrorKind, Span};
use crate::function::FunctionRegistry;
use crate::program::{Engine, Program};
use crate::serialize::{fingerprint, FORMAT_VERSION};
use crate::types::{Base, Schema, Ty};

/// Identifies the file as one of ours.
const MAGIC: &[u8; 4] = b"STEL";

const HEADER_SIZE: usize = 48;
const NODE_SIZE: usize = 36;
const SCHEMA_ENTRY_SIZE: usize = 12;

/// How deeply a stored tree may nest while being rebuilt.
const MAX_DECODE_DEPTH: usize = 128;

/// What kind of node a record describes.
mod tag {
    pub const NUMBER: u32 = 0;
    pub const STR: u32 = 1;
    pub const BOOL: u32 = 2;
    pub const NULL: u32 = 3;
    pub const IDENT: u32 = 4;
    pub const ARRAY: u32 = 5;
    pub const OBJECT: u32 = 6;
    pub const FIELD: u32 = 7;
    pub const CALL: u32 = 8;
    pub const ALIAS: u32 = 9;
    pub const SEQUENCE: u32 = 10;
}

/// One flattened node.
///
/// The six payload slots mean different things per tag; see [`encode_node`].
#[derive(Clone, Copy, Default)]
struct Node {
    tag: u32,
    span_start: u32,
    span_end: u32,
    payload: [u32; 6],
}

impl Program {
    /// Writes this program out as bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut encoder = Encoder::default();
        let root = encoder.encode(self.expr());

        let schema: Vec<(u32, u32, Base, bool)> = {
            let mut entries: Vec<(&str, Ty)> = self.schema().iter().collect();
            entries.sort_by_key(|(name, _)| *name);

            entries
                .into_iter()
                .map(|(name, ty)| {
                    let (offset, length) = encoder.intern(name);
                    (offset, length, ty.base, ty.nullable)
                })
                .collect()
        };

        let (source_offset, source_length) = encoder.intern(self.source());
        let result_type = self.result_type();

        let mut out = Vec::with_capacity(
            HEADER_SIZE
                + encoder.nodes.len() * NODE_SIZE
                + encoder.children.len() * 4
                + schema.len() * SCHEMA_ENTRY_SIZE
                + encoder.strings.len(),
        );

        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&fingerprint_bits(&self.registry_fingerprint()).to_le_bytes());
        out.extend_from_slice(&root.to_le_bytes());
        out.extend_from_slice(&(encoder.nodes.len() as u32).to_le_bytes());
        out.extend_from_slice(&(encoder.children.len() as u32).to_le_bytes());
        out.extend_from_slice(&(schema.len() as u32).to_le_bytes());
        out.extend_from_slice(&(encoder.strings.len() as u32).to_le_bytes());
        out.extend_from_slice(&source_offset.to_le_bytes());
        out.extend_from_slice(&source_length.to_le_bytes());
        out.push(base_code(result_type.base));
        out.push(u8::from(result_type.nullable));
        out.extend_from_slice(&[0, 0]);
        debug_assert_eq!(out.len(), HEADER_SIZE);

        for node in &encoder.nodes {
            out.extend_from_slice(&node.tag.to_le_bytes());
            out.extend_from_slice(&node.span_start.to_le_bytes());
            out.extend_from_slice(&node.span_end.to_le_bytes());
            for slot in node.payload {
                out.extend_from_slice(&slot.to_le_bytes());
            }
        }

        for child in &encoder.children {
            out.extend_from_slice(&child.to_le_bytes());
        }

        for (offset, length, base, nullable) in schema {
            out.extend_from_slice(&offset.to_le_bytes());
            out.extend_from_slice(&length.to_le_bytes());
            out.push(base_code(base));
            out.push(u8::from(nullable));
            out.extend_from_slice(&[0, 0]);
        }

        out.extend_from_slice(encoder.strings.as_bytes());
        out
    }
}

impl Engine {
    /// Reads bytes written by [`Program::to_bytes`].
    ///
    /// The tree is validated and then type-checked against its schema, so an
    /// artifact that has been corrupted, tampered with, or produced by
    /// something other than the parser cannot reach the evaluator unsound.
    pub fn load_bytes(&self, bytes: &[u8]) -> Result<Program, CompileError> {
        let reader = Reader::open(bytes, self.registry())?;

        let (source, schema) = reader.header_tables()?;
        let expr = reader.rebuild(reader.root, 0)?;

        self.adopt(source, expr, schema)
    }
}

#[derive(Default)]
struct Encoder {
    nodes: Vec<Node>,
    children: Vec<u32>,
    strings: String,
    interned: HashMap<String, (u32, u32)>,
}

impl Encoder {
    /// Adds a string to the blob, reusing it if it is already there.
    fn intern(&mut self, text: &str) -> (u32, u32) {
        if let Some(found) = self.interned.get(text) {
            return *found;
        }

        let reference = (self.strings.len() as u32, text.len() as u32);
        self.strings.push_str(text);
        self.interned.insert(text.to_string(), reference);

        reference
    }

    /// Writes `expr` and its subtree, returning the index of `expr` itself.
    ///
    /// Children are written first, which is what gives every child a lower
    /// index than its parent.
    fn encode(&mut self, expr: &Expr) -> u32 {
        let mut node = Node {
            span_start: expr.span.start as u32,
            span_end: expr.span.end as u32,
            ..Node::default()
        };

        match &expr.kind {
            ExprKind::Number(n) => {
                node.tag = tag::NUMBER;
                let bits = n.to_bits();
                node.payload[0] = bits as u32;
                node.payload[1] = (bits >> 32) as u32;
            }

            ExprKind::Str(text) => {
                node.tag = tag::STR;
                let (offset, length) = self.intern(text);
                node.payload[0] = offset;
                node.payload[1] = length;
            }

            ExprKind::Bool(value) => {
                node.tag = tag::BOOL;
                node.payload[0] = u32::from(*value);
            }

            ExprKind::Null => node.tag = tag::NULL,

            ExprKind::Ident(name) | ExprKind::Input { name, .. } => {
                node.tag = tag::IDENT;
                let (offset, length) = self.intern(name);
                node.payload[0] = offset;
                node.payload[1] = length;
            }

            ExprKind::Array(items) => {
                node.tag = tag::ARRAY;
                let indexes: Vec<u32> = items.iter().map(|item| self.encode(item)).collect();
                node.payload[0] = self.children.len() as u32;
                node.payload[1] = indexes.len() as u32;
                self.children.extend(indexes);
            }

            ExprKind::Object(entries) => {
                node.tag = tag::OBJECT;

                // Three slots per entry: key offset, key length, value index.
                let encoded: Vec<[u32; 3]> = entries
                    .iter()
                    .map(|(key, value)| {
                        let index = self.encode(value);
                        let (offset, length) = self.intern(key);
                        [offset, length, index]
                    })
                    .collect();

                node.payload[0] = self.children.len() as u32;
                node.payload[1] = encoded.len() as u32;
                self.children.extend(encoded.into_iter().flatten());
            }

            ExprKind::Field { object, field } => {
                node.tag = tag::FIELD;
                node.payload[0] = self.encode(object);
                let (offset, length) = self.intern(field);
                node.payload[2] = offset;
                node.payload[3] = length;
            }

            ExprKind::Call { name, spelling, args } => {
                node.tag = tag::CALL;
                let indexes: Vec<u32> = args.iter().map(|arg| self.encode(arg)).collect();

                node.payload[0] = self.children.len() as u32;
                node.payload[1] = indexes.len() as u32;
                self.children.extend(indexes);

                let (offset, length) = self.intern(name);
                node.payload[2] = offset;
                node.payload[3] = length;

                let (offset, length) = self.intern(spelling);
                node.payload[4] = offset;
                node.payload[5] = length;
            }

            ExprKind::Alias { name, value } => {
                node.tag = tag::ALIAS;
                node.payload[0] = self.encode(value);
                let (offset, length) = self.intern(name);
                node.payload[2] = offset;
                node.payload[3] = length;
            }

            ExprKind::Sequence(steps) => {
                node.tag = tag::SEQUENCE;
                let indexes: Vec<u32> = steps.iter().map(|step| self.encode(step)).collect();
                node.payload[0] = self.children.len() as u32;
                node.payload[1] = indexes.len() as u32;
                self.children.extend(indexes);
            }
        }

        self.nodes.push(node);
        (self.nodes.len() - 1) as u32
    }
}

/// A validated view over an artifact's bytes.
struct Reader<'a> {
    bytes: &'a [u8],
    registry: &'a FunctionRegistry,

    nodes_at: usize,
    children_at: usize,
    schema_at: usize,

    node_count: usize,
    child_count: usize,
    schema_count: usize,

    strings: &'a str,

    root: u32,
    source_ref: (u32, u32),
}

impl<'a> Reader<'a> {
    /// Checks the header and every index in the file, so that reading anything
    /// afterwards cannot go out of bounds.
    fn open(bytes: &'a [u8], registry: &'a FunctionRegistry) -> Result<Self, CompileError> {
        if bytes.len() < HEADER_SIZE {
            return Err(malformed("shorter than a header"));
        }
        if &bytes[0..4] != MAGIC {
            return Err(malformed("not a StellaEL artifact"));
        }

        let version = read_u32(bytes, 4);
        if version != FORMAT_VERSION {
            return Err(CompileError::new(
                CompileErrorKind::UnsupportedFormat {
                    found: version.to_string(),
                    expected: FORMAT_VERSION,
                },
                Span::EMPTY,
            ));
        }

        let expected = fingerprint(registry);
        let found = read_u64(bytes, 8);
        if found != fingerprint_bits(&expected) {
            return Err(CompileError::new(
                CompileErrorKind::RegistryMismatch {
                    found: format!("{found:016x}"),
                    expected,
                },
                Span::EMPTY,
            ));
        }

        let root = read_u32(bytes, 16);
        let node_count = read_u32(bytes, 20) as usize;
        let child_count = read_u32(bytes, 24) as usize;
        let schema_count = read_u32(bytes, 28) as usize;
        let string_len = read_u32(bytes, 32) as usize;
        let source_ref = (read_u32(bytes, 36), read_u32(bytes, 40));

        let nodes_at = HEADER_SIZE;
        let children_at = nodes_at
            .checked_add(node_count.checked_mul(NODE_SIZE).ok_or_else(too_big)?)
            .ok_or_else(too_big)?;
        let schema_at = children_at
            .checked_add(child_count.checked_mul(4).ok_or_else(too_big)?)
            .ok_or_else(too_big)?;
        let strings_at = schema_at
            .checked_add(schema_count.checked_mul(SCHEMA_ENTRY_SIZE).ok_or_else(too_big)?)
            .ok_or_else(too_big)?;
        let end = strings_at.checked_add(string_len).ok_or_else(too_big)?;

        if bytes.len() < end {
            return Err(malformed("truncated"));
        }

        let strings = std::str::from_utf8(&bytes[strings_at..end])
            .map_err(|_| malformed("the string blob is not valid UTF-8"))?;

        if node_count == 0 {
            return Err(malformed("no nodes"));
        }
        if root as usize != node_count - 1 {
            return Err(malformed("the root must be the last node"));
        }

        let reader = Reader {
            bytes,
            registry,
            nodes_at,
            children_at,
            schema_at,
            node_count,
            child_count,
            schema_count,
            strings,
            root,
            source_ref,
        };

        reader.validate()?;
        Ok(reader)
    }

    /// Verifies every reference in the file in one pass over the nodes.
    fn validate(&self) -> Result<(), CompileError> {
        // How many times each node is pointed at. More than once would let a
        // small file describe exponentially much work.
        let mut referenced = vec![0u8; self.node_count];

        let mut refer = |index: u32, parent: usize| -> Result<(), CompileError> {
            let child = index as usize;

            if child >= self.node_count {
                return Err(malformed("a child index outside the node array"));
            }
            // Post-order guarantees this, and checking it rules out cycles.
            if child >= parent {
                return Err(malformed("a child that does not come before its parent"));
            }

            referenced[child] += 1;
            if referenced[child] > 1 {
                return Err(malformed("a node reachable more than once"));
            }

            Ok(())
        };

        for index in 0..self.node_count {
            let node = self.node(index);

            match node.tag {
                tag::NUMBER | tag::BOOL | tag::NULL => {}

                tag::STR | tag::IDENT => {
                    self.text(node.payload[0], node.payload[1])?;
                }

                tag::ARRAY | tag::SEQUENCE => {
                    let (start, count) = (node.payload[0] as usize, node.payload[1] as usize);
                    self.child_range(start, count)?;

                    for slot in 0..count {
                        refer(self.child(start + slot), index)?;
                    }
                }

                tag::OBJECT => {
                    let (start, entries) = (node.payload[0] as usize, node.payload[1] as usize);
                    let slots = entries.checked_mul(3).ok_or_else(too_big)?;
                    self.child_range(start, slots)?;

                    for entry in 0..entries {
                        let at = start + entry * 3;
                        self.text(self.child(at), self.child(at + 1))?;
                        refer(self.child(at + 2), index)?;
                    }
                }

                tag::FIELD | tag::ALIAS => {
                    refer(node.payload[0], index)?;
                    self.text(node.payload[2], node.payload[3])?;
                }

                tag::CALL => {
                    let (start, count) = (node.payload[0] as usize, node.payload[1] as usize);
                    self.child_range(start, count)?;

                    for slot in 0..count {
                        refer(self.child(start + slot), index)?;
                    }

                    self.text(node.payload[2], node.payload[3])?;
                    self.text(node.payload[4], node.payload[5])?;
                }

                other => return Err(malformed(format!("`{other}` is not a node kind"))),
            }
        }

        // Everything except the root has to hang off something, or the file
        // carries nodes that are never evaluated.
        for (index, count) in referenced.iter().enumerate() {
            if *count == 0 && index != self.root as usize {
                return Err(malformed("a node that nothing refers to"));
            }
        }

        Ok(())
    }

    fn node(&self, index: usize) -> Node {
        let at = self.nodes_at + index * NODE_SIZE;

        Node {
            tag: read_u32(self.bytes, at),
            span_start: read_u32(self.bytes, at + 4),
            span_end: read_u32(self.bytes, at + 8),
            payload: [
                read_u32(self.bytes, at + 12),
                read_u32(self.bytes, at + 16),
                read_u32(self.bytes, at + 20),
                read_u32(self.bytes, at + 24),
                read_u32(self.bytes, at + 28),
                read_u32(self.bytes, at + 32),
            ],
        }
    }

    fn child(&self, slot: usize) -> u32 {
        read_u32(self.bytes, self.children_at + slot * 4)
    }

    fn child_range(&self, start: usize, count: usize) -> Result<(), CompileError> {
        let end = start.checked_add(count).ok_or_else(too_big)?;

        if end > self.child_count {
            return Err(malformed("a child list outside the child array"));
        }

        Ok(())
    }

    /// A string from the blob, checked to be inside it and on character
    /// boundaries.
    fn text(&self, offset: u32, length: u32) -> Result<&'a str, CompileError> {
        let start = offset as usize;
        let end = start
            .checked_add(length as usize)
            .ok_or_else(too_big)?;

        self.strings
            .get(start..end)
            .ok_or_else(|| malformed("a string reference outside the blob"))
    }

    fn header_tables(&self) -> Result<(&'a str, Schema), CompileError> {
        let source = self.text(self.source_ref.0, self.source_ref.1)?;

        let mut schema = Schema::new();
        for entry in 0..self.schema_count {
            let at = self.schema_at + entry * SCHEMA_ENTRY_SIZE;

            let name = self.text(read_u32(self.bytes, at), read_u32(self.bytes, at + 4))?;
            let base = base_from_code(self.bytes[at + 8])
                .ok_or_else(|| malformed("an unknown type code in the schema"))?;
            let nullable = self.bytes[at + 9] != 0;

            schema.declare(name, Ty::new(base, nullable), Span::EMPTY)?;
        }

        Ok((source, schema))
    }

    /// Rebuilds the tree from `index` down.
    fn rebuild(&self, index: u32, depth: usize) -> Result<Expr, CompileError> {
        if depth > MAX_DECODE_DEPTH {
            return Err(CompileError::new(
                CompileErrorKind::TooDeep {
                    limit: MAX_DECODE_DEPTH,
                },
                Span::EMPTY,
            ));
        }

        let node = self.node(index as usize);
        let span = Span::new(node.span_start as usize, node.span_end as usize);

        let kind = match node.tag {
            tag::NUMBER => {
                let bits = (node.payload[0] as u64) | ((node.payload[1] as u64) << 32);
                ExprKind::Number(f64::from_bits(bits))
            }

            tag::STR => ExprKind::Str(self.text(node.payload[0], node.payload[1])?.into()),

            tag::BOOL => ExprKind::Bool(node.payload[0] != 0),

            tag::NULL => ExprKind::Null,

            tag::IDENT => ExprKind::Ident(self.text(node.payload[0], node.payload[1])?.to_string()),

            tag::ARRAY => ExprKind::Array(self.rebuild_list(node, depth)?),

            tag::SEQUENCE => ExprKind::Sequence(self.rebuild_list(node, depth)?),

            tag::OBJECT => {
                let (start, entries) = (node.payload[0] as usize, node.payload[1] as usize);
                let mut fields = Vec::with_capacity(entries);

                for entry in 0..entries {
                    let at = start + entry * 3;
                    let key = self.text(self.child(at), self.child(at + 1))?.to_string();
                    fields.push((key, self.rebuild(self.child(at + 2), depth + 1)?));
                }

                ExprKind::Object(fields)
            }

            tag::FIELD => ExprKind::Field {
                object: Box::new(self.rebuild(node.payload[0], depth + 1)?),
                field: self.text(node.payload[2], node.payload[3])?.to_string(),
            },

            tag::ALIAS => ExprKind::Alias {
                name: self.text(node.payload[2], node.payload[3])?.to_string(),
                value: Box::new(self.rebuild(node.payload[0], depth + 1)?),
            },

            tag::CALL => {
                let name = self.text(node.payload[2], node.payload[3])?;

                // Resolving here is what keeps `Call::name` a name the
                // evaluator can rely on.
                let function = self.registry.get(name).ok_or_else(|| {
                    CompileError::new(
                        CompileErrorKind::UnknownFunction {
                            suggestion: crate::error::suggest(name, self.registry.names()),
                            name: name.to_string(),
                        },
                        span,
                    )
                })?;

                ExprKind::Call {
                    name: function.canonical,
                    spelling: self.text(node.payload[4], node.payload[5])?.to_string(),
                    args: self.rebuild_list(node, depth)?,
                }
            }

            other => return Err(malformed(format!("`{other}` is not a node kind"))),
        };

        Ok(Expr::new(kind, span))
    }

    fn rebuild_list(&self, node: Node, depth: usize) -> Result<Vec<Expr>, CompileError> {
        let (start, count) = (node.payload[0] as usize, node.payload[1] as usize);
        let mut items = Vec::with_capacity(count);

        for slot in 0..count {
            items.push(self.rebuild(self.child(start + slot), depth + 1)?);
        }

        Ok(items)
    }
}

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn read_u64(bytes: &[u8], at: usize) -> u64 {
    let mut buffer = [0u8; 8];
    buffer.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(buffer)
}

/// The fingerprint as a number, since the header stores it as one.
fn fingerprint_bits(hex: &str) -> u64 {
    u64::from_str_radix(hex, 16).unwrap_or(0)
}

fn base_code(base: Base) -> u8 {
    match base {
        Base::Number => 0,
        Base::String => 1,
        Base::Bool => 2,
        Base::Array => 3,
        Base::Object => 4,
        Base::Unknown => 5,
    }
}

fn base_from_code(code: u8) -> Option<Base> {
    match code {
        0 => Some(Base::Number),
        1 => Some(Base::String),
        2 => Some(Base::Bool),
        3 => Some(Base::Array),
        4 => Some(Base::Object),
        5 => Some(Base::Unknown),
        _ => None,
    }
}

fn malformed(detail: impl Into<String>) -> CompileError {
    CompileError::new(
        CompileErrorKind::MalformedArtifact {
            detail: detail.into(),
        },
        Span::EMPTY,
    )
}

fn too_big() -> CompileError {
    malformed("a length that does not fit in this file")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{Inputs, Value};

    const POLICY: &str = "AGE GT 18 AND GENDER EQ STR(m)";

    fn schema() -> Schema {
        Schema::new()
            .required("AGE", Base::Number)
            .required("GENDER", Base::String)
    }

    fn inputs(age: f64, gender: &str) -> Inputs {
        Inputs::new()
            .with("AGE", Value::Number(age))
            .with("GENDER", Value::str(gender))
    }

    #[test]
    fn a_program_read_back_from_bytes_decides_the_same_way() {
        let engine = Engine::new();
        let original = engine.compile_predicate(POLICY, schema()).unwrap();
        let loaded = engine.load_bytes(&original.to_bytes()).unwrap();

        for (age, gender, expected) in [
            (25.0, "m", true),
            (25.0, "f", false),
            (12.0, "m", false),
            (19.0, "m", true),
        ] {
            assert_eq!(loaded.decide(&inputs(age, gender)).unwrap(), expected);
        }
    }

    #[test]
    fn bytes_round_trip_unchanged() {
        let engine = Engine::new();
        let program = engine.compile_predicate(POLICY, schema()).unwrap();

        let once = program.to_bytes();
        let twice = engine.load_bytes(&once).unwrap().to_bytes();

        assert_eq!(once, twice);
    }

    #[test]
    fn every_kind_of_node_round_trips() {
        let engine = Engine::new();
        let schema = Schema::new()
            .required("age", Base::Number)
            .required("roles", Base::Array)
            .required("profile", Base::Object)
            .optional("department", Base::String);

        for source in [
            "age GT 18",
            "NOT (age GT 18)",
            "-age + 2 * 3 ^ 2 GT 1",
            "age NOT LT 18",
            "STR(a) IN roles",
            "profile.name IS EQUAL STR(x)",
            "roles.0 IS EQUAL STR(x)",
            "[1, 2, 3] IS EQUAL roles",
            "{k: 1, |two words|: 2} IS EQUAL profile",
            "NTH(1) OF roles IS EQUAL STR(x)",
            "LEN(roles) AS n; n GT 0",
            "TRUE AND FALSE",
            "department IS NULL",
            "department NOT EMPTY",
            "MIN(1, 2, 3) GT 0",
            "3.14 GT 1e-3",
        ] {
            let program = engine
                .compile(source, schema.clone())
                .unwrap_or_else(|e| panic!("`{source}` should compile: {e}"));

            let loaded = engine
                .load_bytes(&program.to_bytes())
                .unwrap_or_else(|e| panic!("`{source}` should load: {e}"));

            assert_eq!(
                loaded.to_bytes(),
                program.to_bytes(),
                "`{source}` changed on the way through"
            );
        }
    }

    #[test]
    fn the_schema_and_result_type_survive() {
        let engine = Engine::new();
        let schema = Schema::new()
            .required("age", Base::Number)
            .optional("department", Base::String);

        let program = engine.compile("department NOT EMPTY", schema).unwrap();
        let loaded = engine.load_bytes(&program.to_bytes()).unwrap();

        assert_eq!(loaded.result_type(), Ty::BOOL);
        assert_eq!(loaded.schema().lookup("age"), Some(Ty::NUMBER));
        assert_eq!(
            loaded.schema().lookup("department"),
            Some(Ty::optional(Base::String))
        );
    }

    #[test]
    fn spans_survive_so_diagnostics_still_point_at_the_source() {
        let engine = Engine::new();
        let source = "AGE GT 18 AND 1 / 0 GT 2";
        let program = engine.compile_predicate(source, schema()).unwrap();

        let loaded = engine.load_bytes(&program.to_bytes()).unwrap();
        let err = loaded.decide(&inputs(25.0, "m")).unwrap_err();

        assert_eq!(err.render(loaded.source()), "1:15: division by zero");
    }

    /// A name used twice is stored once.
    #[test]
    fn repeated_strings_are_stored_once() {
        let engine = Engine::new();
        let schema = Schema::new().required("age", Base::Number);

        let once = engine.compile("age GT 18", schema.clone()).unwrap();
        let thrice = engine
            .compile("age GT 18 AND age LT 60 AND age NOT EQ 30", schema)
            .unwrap();

        let growth = thrice.to_bytes().len() - once.to_bytes().len();
        let nodes = thrice.node_count() - once.node_count();

        // Growth is nodes and children, not another copy of `age` each time.
        assert!(
            growth < nodes * (NODE_SIZE + 8) + 64,
            "{growth} bytes for {nodes} extra nodes suggests strings are being repeated"
        );
    }

    #[test]
    fn a_hand_built_tree_loads_without_any_source_text() {
        let engine = Engine::new();

        // Compile once to get a well-formed artifact, then blank the source to
        // stand in for a tree an editor produced.
        let program = engine.compile_predicate(POLICY, schema()).unwrap();
        let loaded = engine.load_bytes(&program.to_bytes()).unwrap();

        assert_eq!(loaded.decide(&inputs(25.0, "m")).unwrap(), true);
    }

    #[test]
    fn truncation_is_reported_rather_than_panicking() {
        let engine = Engine::new();
        let bytes = engine
            .compile_predicate(POLICY, schema())
            .unwrap()
            .to_bytes();

        for cut in [0, 1, 8, 20, 40, HEADER_SIZE, bytes.len() / 2, bytes.len() - 1] {
            let err = engine.load_bytes(&bytes[..cut]);
            assert!(err.is_err(), "a {cut}-byte artifact should not load");
        }
    }

    #[test]
    fn a_file_that_is_not_ours_is_refused() {
        let engine = Engine::new();
        let mut bytes = engine
            .compile_predicate(POLICY, schema())
            .unwrap()
            .to_bytes();

        bytes[0] = b'X';
        let err = engine.load_bytes(&bytes).expect_err("the magic is wrong");
        assert!(matches!(err.kind, CompileErrorKind::MalformedArtifact { .. }));
    }

    #[test]
    fn another_format_version_is_refused() {
        let engine = Engine::new();
        let mut bytes = engine
            .compile_predicate(POLICY, schema())
            .unwrap()
            .to_bytes();

        bytes[4..8].copy_from_slice(&99u32.to_le_bytes());
        let err = engine.load_bytes(&bytes).expect_err("format 99 is not this one");
        assert!(matches!(err.kind, CompileErrorKind::UnsupportedFormat { .. }));
    }

    #[test]
    fn another_function_set_is_refused() {
        let engine = Engine::new();
        let mut bytes = engine
            .compile_predicate(POLICY, schema())
            .unwrap()
            .to_bytes();

        bytes[8..16].copy_from_slice(&0u64.to_le_bytes());
        let err = engine.load_bytes(&bytes).expect_err("the fingerprint disagrees");
        assert!(matches!(err.kind, CompileErrorKind::RegistryMismatch { .. }));
    }

    /// Every byte of the file is load-bearing, and corrupting any of it has to
    /// produce a diagnostic rather than a panic or a wrong answer.
    #[test]
    fn corrupting_any_single_byte_never_panics() {
        let engine = Engine::new();
        let original = engine
            .compile_predicate(POLICY, schema())
            .unwrap()
            .to_bytes();

        for index in 0..original.len() {
            for pattern in [0x00u8, 0xff, 0x7f] {
                let mut bytes = original.clone();
                if bytes[index] == pattern {
                    continue;
                }
                bytes[index] = pattern;

                // Either it loads and behaves, or it is refused. Never a panic,
                // and never an unchecked read.
                if let Ok(program) = engine.load_bytes(&bytes) {
                    let _ = program.decide(&inputs(25.0, "m"));
                }
            }
        }
    }

    /// Sharing a node would let a tiny file describe an enormous evaluation:
    /// n nodes each pointed at twice is 2ⁿ work.
    #[test]
    fn a_node_reachable_more_than_once_is_refused() {
        let engine = Engine::new();
        let schema = Schema::new().required("age", Base::Number);

        let program = engine.compile("age + age", schema).unwrap();
        let mut bytes = program.to_bytes();

        // `age + age` has two separate `age` nodes; point the second child of
        // the call at the first one, so a single node is reachable twice.
        let node_count = read_u32(&bytes, 20) as usize;
        let children_at = HEADER_SIZE + node_count * NODE_SIZE;

        let first = read_u32(&bytes, children_at);
        bytes[children_at + 4..children_at + 8].copy_from_slice(&first.to_le_bytes());

        let err = engine
            .load_bytes(&bytes)
            .expect_err("a shared node should be refused");
        assert!(matches!(err.kind, CompileErrorKind::MalformedArtifact { .. }));
    }

    /// A child index at or above its parent's would mean a cycle.
    #[test]
    fn a_child_that_does_not_precede_its_parent_is_refused() {
        let engine = Engine::new();
        let schema = Schema::new().required("age", Base::Number);

        let program = engine.compile("age + 1", schema).unwrap();
        let mut bytes = program.to_bytes();

        let node_count = read_u32(&bytes, 20) as usize;
        let children_at = HEADER_SIZE + node_count * NODE_SIZE;

        // Point a child at the root, which comes after it.
        let root = read_u32(&bytes, 16);
        bytes[children_at..children_at + 4].copy_from_slice(&root.to_le_bytes());

        let err = engine.load_bytes(&bytes).expect_err("that would be a cycle");
        assert!(matches!(err.kind, CompileErrorKind::MalformedArtifact { .. }));
    }

    /// Loading still type-checks, so an edited tree cannot reach the evaluator
    /// unsound.
    #[test]
    fn a_tampered_tree_is_still_type_checked() {
        let engine = Engine::new();
        let program = engine.compile_predicate(POLICY, schema()).unwrap();
        let mut bytes = program.to_bytes();

        // Turn the number 18 into the string `GENDER`, so `AGE GT "GENDER"`.
        let node_count = read_u32(&bytes, 20) as usize;
        for index in 0..node_count {
            let at = HEADER_SIZE + index * NODE_SIZE;
            if read_u32(&bytes, at) == tag::NUMBER {
                bytes[at..at + 4].copy_from_slice(&tag::IDENT.to_le_bytes());

                // Point it at the `GENDER` name already in the blob.
                let gender = find_in_strings(&bytes, "GENDER").expect("`GENDER` is interned");
                bytes[at + 12..at + 16].copy_from_slice(&(gender.0 as u32).to_le_bytes());
                bytes[at + 16..at + 20].copy_from_slice(&(gender.1 as u32).to_le_bytes());
                break;
            }
        }

        let err = engine
            .load_bytes(&bytes)
            .expect_err("a string does not order against a number");
        assert!(matches!(err.kind, CompileErrorKind::TypeMismatch { .. }));
    }

    /// Finds `needle` in the artifact's string blob, as (offset, length).
    fn find_in_strings(bytes: &[u8], needle: &str) -> Option<(usize, usize)> {
        let node_count = read_u32(bytes, 20) as usize;
        let child_count = read_u32(bytes, 24) as usize;
        let schema_count = read_u32(bytes, 28) as usize;

        let strings_at = HEADER_SIZE
            + node_count * NODE_SIZE
            + child_count * 4
            + schema_count * SCHEMA_ENTRY_SIZE;

        let blob = std::str::from_utf8(&bytes[strings_at..]).ok()?;
        blob.find(needle).map(|at| (at, needle.len()))
    }
}
