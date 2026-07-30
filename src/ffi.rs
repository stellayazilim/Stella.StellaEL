//! The C ABI, for hosts that load the engine into their own process.
//!
//! `[DllImport]` from .NET, `dlopen` from anything else. There is no separate
//! process and no socket: the host calls straight into this library, so a
//! decision costs the evaluation and a function call.
//!
//! # Nothing crosses the boundary except bytes
//!
//! Every value in and out is a length-prefixed buffer in the encoding described
//! under [`encoding`]. No structs are shared, so neither side depends on the
//! other's field order, padding or string representation, and the ABI can stay
//! the same while the engine changes underneath it.
//!
//! # Nothing unwinds across the boundary
//!
//! Unwinding into a foreign frame is undefined behaviour, and this library is
//! loaded *inside* its host — a panic that escaped would take the host process
//! down. Every entry point runs its body inside [`std::panic::catch_unwind`]
//! and reports a panic as [`Status::Panicked`]. The release profile leaves
//! unwinding on for exactly this reason.
//!
//! The engine has no `panic!` of its own, so this is a backstop for allocation
//! failure and for bugs, not the expected path.
//!
//! # Ownership
//!
//! Three kinds of thing cross the boundary, and each has one owner:
//!
//! * **Engine and program handles** are created here and freed by
//!   `stella_engine_free` / `stella_program_free`. Both are immutable once
//!   built and safe to use from several threads at once.
//! * **Buffers** the engine writes are freed by `stella_buffer_free`.
//! * **Buffers the host passes in** are borrowed for the duration of the call
//!   and never retained.
//!
//! # Shape of a call
//!
//! ```text
//!   stella_engine_new                          once per process
//!   stella_compile / stella_load               once per policy
//!   stella_evaluate / stella_evaluate_batch    once per decision
//! ```

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

use crate::error::CompileError;
use crate::program::{Engine, Limits, Program};
use crate::types::{Base, Schema, Ty};
use crate::value::{Inputs, Row, Value};

/// How a call ended.
///
/// A refusal is not a failure: a policy answering `false` returns
/// [`Status::Ok`] with `false` in the buffer. Conflating the two would put
/// normal traffic in the error path.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok = 0,

    /// A handle or buffer argument was null, or a length was impossible.
    BadArgument = 1,

    /// The policy did not compile, or a stored program would not load. The
    /// error buffer holds the rendered diagnostic.
    CompileFailed = 2,

    /// Evaluation failed. The error buffer holds the rendered diagnostic.
    EvaluateFailed = 3,

    /// An input buffer was not in the expected encoding.
    BadEncoding = 4,

    /// Something panicked and was caught at the boundary. A bug, or the host
    /// running out of memory.
    Panicked = 5,
}

/// A block of bytes owned by the engine.
///
/// Freed with [`stella_buffer_free`]. Zeroed when a call produces no output,
/// so a host can always inspect it.
#[repr(C)]
pub struct StellaBuffer {
    pub data: *mut u8,
    pub len: usize,
    pub capacity: usize,
}

impl StellaBuffer {
    fn empty() -> Self {
        Self {
            data: ptr::null_mut(),
            len: 0,
            capacity: 0,
        }
    }

    fn from_vec(mut bytes: Vec<u8>) -> Self {
        let buffer = Self {
            data: bytes.as_mut_ptr(),
            len: bytes.len(),
            capacity: bytes.capacity(),
        };
        std::mem::forget(bytes);
        buffer
    }
}

/// Writes `bytes` into `out`, if the host supplied somewhere to put them.
unsafe fn deliver(out: *mut StellaBuffer, bytes: Vec<u8>) {
    if !out.is_null() {
        unsafe { ptr::write(out, StellaBuffer::from_vec(bytes)) };
    }
}

unsafe fn deliver_error(out: *mut StellaBuffer, message: String) {
    unsafe { deliver(out, message.into_bytes()) };
}

/// Runs `body`, turning a panic into [`Status::Panicked`] rather than letting
/// it unwind into the host.
fn guard(body: impl FnOnce() -> Status) -> Status {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(status) => status,
        Err(_) => Status::Panicked,
    }
}

/// Borrows a host buffer as a slice, treating null-with-zero-length as empty.
unsafe fn borrow<'a>(data: *const u8, len: usize) -> Option<&'a [u8]> {
    if data.is_null() {
        return if len == 0 { Some(&[]) } else { None };
    }
    Some(unsafe { std::slice::from_raw_parts(data, len) })
}

unsafe fn borrow_str<'a>(data: *const u8, len: usize) -> Option<&'a str> {
    std::str::from_utf8(unsafe { borrow(data, len)? }).ok()
}

/// The engine's version string, for a host to log or to check.
#[no_mangle]
pub extern "C" fn stella_version(out: *mut StellaBuffer) -> Status {
    guard(|| {
        unsafe { deliver(out, env!("CARGO_PKG_VERSION").as_bytes().to_vec()) };
        Status::Ok
    })
}

/// Creates an engine. One per process is enough; it is immutable and shared.
///
/// `max_depth` and `max_nodes` bound what a policy may be. Passing zero for
/// either takes the default. A host compiling policies written by its own
/// tenants will want them lower than the defaults.
#[no_mangle]
pub extern "C" fn stella_engine_new(max_depth: u32, max_nodes: u32) -> *mut Engine {
    let built = catch_unwind(|| {
        let defaults = Limits::default();

        let limits = Limits {
            max_depth: if max_depth == 0 {
                defaults.max_depth
            } else {
                max_depth as usize
            },
            max_nodes: if max_nodes == 0 {
                defaults.max_nodes
            } else {
                max_nodes as usize
            },
        };

        Box::into_raw(Box::new(Engine::new().with_limits(limits)))
    });

    built.unwrap_or(ptr::null_mut())
}

/// Releases an engine. Programs compiled by it stay valid — each holds its own
/// reference to the function registry.
#[no_mangle]
pub extern "C" fn stella_engine_free(engine: *mut Engine) {
    if engine.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(engine) })));
}

/// The fingerprint of this engine's function set.
///
/// A stored program carries the same value, and one compiled against a
/// different set is refused rather than reinterpreted.
#[no_mangle]
pub extern "C" fn stella_engine_fingerprint(engine: *const Engine, out: *mut StellaBuffer) -> Status {
    guard(|| {
        let Some(engine) = (unsafe { engine.as_ref() }) else {
            return Status::BadArgument;
        };

        let fingerprint = crate::serialize::fingerprint(engine.registry());
        unsafe { deliver(out, fingerprint.into_bytes()) };
        Status::Ok
    })
}

/// Compiles a policy against a schema.
///
/// `schema` is in the encoding described under [`encoding::schema`]. On success
/// `out_program` receives a handle; on failure `out_error` receives the
/// rendered diagnostic, with its line and column.
#[no_mangle]
pub extern "C" fn stella_compile(
    engine: *const Engine,
    source: *const u8,
    source_len: usize,
    schema: *const u8,
    schema_len: usize,
    out_program: *mut *mut Program,
    out_error: *mut StellaBuffer,
) -> Status {
    guard(|| {
        let (Some(engine), Some(source)) = (unsafe { engine.as_ref() }, unsafe {
            borrow_str(source, source_len)
        }) else {
            return Status::BadArgument;
        };
        if out_program.is_null() {
            return Status::BadArgument;
        }

        let Some(bytes) = (unsafe { borrow(schema, schema_len) }) else {
            return Status::BadArgument;
        };
        let Ok(schema) = encoding::decode_schema(bytes) else {
            return Status::BadEncoding;
        };

        finish_compile(engine.compile(source, schema), source, out_program, out_error)
    })
}

/// Loads a program stored by [`stella_program_bytes`].
///
/// The tree is validated and type-checked again on the way in, so a corrupted
/// or edited artifact is refused rather than evaluated.
#[no_mangle]
pub extern "C" fn stella_load(
    engine: *const Engine,
    artifact: *const u8,
    artifact_len: usize,
    out_program: *mut *mut Program,
    out_error: *mut StellaBuffer,
) -> Status {
    guard(|| {
        let Some(engine) = (unsafe { engine.as_ref() }) else {
            return Status::BadArgument;
        };
        if out_program.is_null() {
            return Status::BadArgument;
        }

        let Some(bytes) = (unsafe { borrow(artifact, artifact_len) }) else {
            return Status::BadArgument;
        };

        finish_compile(engine.load_bytes(bytes), "", out_program, out_error)
    })
}

fn finish_compile(
    result: Result<Program, CompileError>,
    source: &str,
    out_program: *mut *mut Program,
    out_error: *mut StellaBuffer,
) -> Status {
    match result {
        Ok(program) => {
            unsafe { ptr::write(out_program, Box::into_raw(Box::new(program))) };
            Status::Ok
        }
        Err(error) => {
            unsafe {
                ptr::write(out_program, ptr::null_mut());
                deliver_error(out_error, error.render(source));
            }
            Status::CompileFailed
        }
    }
}

/// Releases a program.
#[no_mangle]
pub extern "C" fn stella_program_free(program: *mut Program) {
    if program.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(program) })));
}

/// Writes a program out so it can be stored and loaded again later.
#[no_mangle]
pub extern "C" fn stella_program_bytes(program: *const Program, out: *mut StellaBuffer) -> Status {
    guard(|| {
        let Some(program) = (unsafe { program.as_ref() }) else {
            return Status::BadArgument;
        };

        unsafe { deliver(out, program.to_bytes()) };
        Status::Ok
    })
}

/// The type a program produces, as text: `Bool`, `Number`, `optional String`.
#[no_mangle]
pub extern "C" fn stella_program_result_type(
    program: *const Program,
    out: *mut StellaBuffer,
) -> Status {
    guard(|| {
        let Some(program) = (unsafe { program.as_ref() }) else {
            return Status::BadArgument;
        };

        unsafe { deliver(out, program.result_type().to_string().into_bytes()) };
        Status::Ok
    })
}

/// Evaluates a program against one set of inputs.
///
/// `inputs` is in the encoding described under [`encoding::inputs`], and
/// `out_value` receives one encoded value.
#[no_mangle]
pub extern "C" fn stella_evaluate(
    program: *const Program,
    inputs: *const u8,
    inputs_len: usize,
    out_value: *mut StellaBuffer,
    out_error: *mut StellaBuffer,
) -> Status {
    guard(|| {
        let Some(program) = (unsafe { program.as_ref() }) else {
            return Status::BadArgument;
        };

        let Some(bytes) = (unsafe { borrow(inputs, inputs_len) }) else {
            return Status::BadArgument;
        };
        let Ok(inputs) = encoding::decode_inputs(bytes) else {
            return Status::BadEncoding;
        };

        match program.evaluate(&inputs) {
            Ok(value) => {
                let mut encoded = Vec::new();
                encoding::encode_value(&value, &mut encoded);
                unsafe { deliver(out_value, encoded) };
                Status::Ok
            }
            Err(error) => {
                unsafe { deliver_error(out_error, error.render(program.source())) };
                Status::EvaluateFailed
            }
        }
    })
}

/// Evaluates a program against many sets of inputs in one call.
///
/// Rendering one page can need twenty decisions, and this is the call that
/// serves all of them. `batch` is a count followed by that many input sets;
/// `out_values` receives the same count of results, each preceded by a status
/// byte, so one failure does not cost the others their answers.
#[no_mangle]
pub extern "C" fn stella_evaluate_batch(
    program: *const Program,
    batch: *const u8,
    batch_len: usize,
    out_values: *mut StellaBuffer,
    out_error: *mut StellaBuffer,
) -> Status {
    guard(|| {
        let Some(program) = (unsafe { program.as_ref() }) else {
            return Status::BadArgument;
        };

        let Some(bytes) = (unsafe { borrow(batch, batch_len) }) else {
            return Status::BadArgument;
        };
        let Ok(sets) = encoding::decode_batch(bytes) else {
            return Status::BadEncoding;
        };

        let mut encoded = Vec::new();
        encoded.extend_from_slice(&(sets.len() as u32).to_le_bytes());

        for inputs in &sets {
            match program.evaluate(inputs) {
                Ok(value) => {
                    encoded.push(Status::Ok as u8);
                    encoding::encode_value(&value, &mut encoded);
                }
                Err(error) => {
                    encoded.push(Status::EvaluateFailed as u8);
                    let message = error.render(program.source());
                    encoding::encode_bytes(message.as_bytes(), &mut encoded);
                }
            }
        }

        unsafe {
            deliver(out_values, encoded);
            if !out_error.is_null() {
                ptr::write(out_error, StellaBuffer::empty());
            }
        }

        Status::Ok
    })
}

/// Evaluates a program against values supplied in schema slot order.
///
/// The fast path, and the one a host on a decision path should use. `values`
/// is a count followed by that many encoded values, with no names: the program
/// resolved every name it reads to a position while compiling, so the names
/// would only be built to be looked up once and thrown away. Ask
/// [`stella_program_slot`] where each declared input goes.
///
/// Measured against the named form on a five-input policy, this is where the
/// cost of a decision actually moves — passing a map of names costs about twice
/// what evaluating the policy does.
#[no_mangle]
pub extern "C" fn stella_evaluate_row(
    program: *const Program,
    values: *const u8,
    values_len: usize,
    out_value: *mut StellaBuffer,
    out_error: *mut StellaBuffer,
) -> Status {
    guard(|| {
        let Some(program) = (unsafe { program.as_ref() }) else {
            return Status::BadArgument;
        };

        let Some(bytes) = (unsafe { borrow(values, values_len) }) else {
            return Status::BadArgument;
        };
        let Ok(row) = encoding::decode_row(bytes) else {
            return Status::BadEncoding;
        };

        match program.evaluate_row(&row) {
            Ok(value) => {
                let mut encoded = Vec::new();
                encoding::encode_value(&value, &mut encoded);
                unsafe { deliver(out_value, encoded) };
                Status::Ok
            }
            Err(error) => {
                unsafe { deliver_error(out_error, error.render(program.source())) };
                Status::EvaluateFailed
            }
        }
    })
}

/// The slot a declared input reads from.
///
/// Returns `-1` when the name is not declared. A host resolves each of its
/// fields once, at startup, and then fills rows by position.
#[no_mangle]
pub extern "C" fn stella_program_slot(
    program: *const Program,
    name: *const u8,
    name_len: usize,
) -> i32 {
    let found = catch_unwind(|| {
        let (Some(program), Some(name)) = (unsafe { program.as_ref() }, unsafe {
            borrow_str(name, name_len)
        }) else {
            return -1;
        };

        program.slot(name).map_or(-1, |slot| slot as i32)
    });

    found.unwrap_or(-1)
}

/// How many slots a program's schema has.
#[no_mangle]
pub extern "C" fn stella_program_width(program: *const Program) -> i32 {
    catch_unwind(|| match unsafe { program.as_ref() } {
        Some(program) => program.schema().len() as i32,
        None => -1,
    })
    .unwrap_or(-1)
}

/// Releases a buffer the engine produced.
#[no_mangle]
pub extern "C" fn stella_buffer_free(buffer: *mut StellaBuffer) {
    if buffer.is_null() {
        return;
    }

    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        let taken = ptr::read(buffer);
        ptr::write(buffer, StellaBuffer::empty());

        if !taken.data.is_null() {
            drop(Vec::from_raw_parts(taken.data, taken.len, taken.capacity));
        }
    }));
}

/// How values, inputs and schemas are written on the wire.
///
/// Everything is little-endian and length-prefixed, so reading it is a walk
/// rather than a parse. This is the part of the boundary that decides what a
/// decision costs: at a few hundred nanoseconds per evaluation, how the inputs
/// arrive matters more than which kind of call carries them.
///
/// ```text
///   value   := tag:u8 payload
///                0 null
///                1 false
///                2 true
///                3 number   f64
///                4 string   len:u32 bytes
///                5 array    count:u32 value*
///                6 object   count:u32 (len:u32 bytes value)*
///
///   row     := count:u32 value*
///   inputs  := count:u32 (len:u32 name value)*
///   batch   := count:u32 inputs*
///   schema  := count:u32 (len:u32 name base:u8 nullable:u8)*
/// ```
pub mod encoding {
    use super::*;
    use std::collections::BTreeMap;

    const TAG_NULL: u8 = 0;
    const TAG_FALSE: u8 = 1;
    const TAG_TRUE: u8 = 2;
    const TAG_NUMBER: u8 = 3;
    const TAG_STRING: u8 = 4;
    const TAG_ARRAY: u8 = 5;
    const TAG_OBJECT: u8 = 6;

    /// How deeply an encoded value may nest.
    const MAX_DEPTH: usize = 64;

    /// The input was not in this encoding.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct BadEncoding;

    pub fn encode_bytes(bytes: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytes);
    }

    pub fn encode_value(value: &Value, out: &mut Vec<u8>) {
        match value {
            Value::Null => out.push(TAG_NULL),
            Value::Bool(false) => out.push(TAG_FALSE),
            Value::Bool(true) => out.push(TAG_TRUE),

            Value::Number(n) => {
                out.push(TAG_NUMBER);
                out.extend_from_slice(&n.to_le_bytes());
            }

            Value::Str(s) => {
                out.push(TAG_STRING);
                encode_bytes(s.as_bytes(), out);
            }

            Value::Array(items) => {
                out.push(TAG_ARRAY);
                out.extend_from_slice(&(items.len() as u32).to_le_bytes());
                for item in items.iter() {
                    encode_value(item, out);
                }
            }

            Value::Object(fields) => {
                out.push(TAG_OBJECT);
                out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
                for (key, value) in fields.iter() {
                    encode_bytes(key.as_bytes(), out);
                    encode_value(value, out);
                }
            }
        }
    }

    /// Encodes one set of inputs, for a host writing this side by hand.
    pub fn encode_inputs(inputs: &Inputs, out: &mut Vec<u8>) {
        out.extend_from_slice(&(inputs.len() as u32).to_le_bytes());

        for (name, value) in inputs.iter() {
            encode_bytes(name.as_bytes(), out);
            encode_value(value, out);
        }
    }

    struct Reader<'a> {
        bytes: &'a [u8],
        at: usize,
    }

    impl<'a> Reader<'a> {
        fn take(&mut self, count: usize) -> Result<&'a [u8], BadEncoding> {
            let end = self.at.checked_add(count).ok_or(BadEncoding)?;
            let slice = self.bytes.get(self.at..end).ok_or(BadEncoding)?;
            self.at = end;
            Ok(slice)
        }

        fn u8(&mut self) -> Result<u8, BadEncoding> {
            Ok(self.take(1)?[0])
        }

        fn u32(&mut self) -> Result<u32, BadEncoding> {
            let bytes = self.take(4)?;
            Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        }

        fn f64(&mut self) -> Result<f64, BadEncoding> {
            let bytes = self.take(8)?;
            let mut buffer = [0u8; 8];
            buffer.copy_from_slice(bytes);
            Ok(f64::from_le_bytes(buffer))
        }

        fn text(&mut self) -> Result<&'a str, BadEncoding> {
            let len = self.u32()? as usize;
            std::str::from_utf8(self.take(len)?).map_err(|_| BadEncoding)
        }

        fn value(&mut self, depth: usize) -> Result<Value, BadEncoding> {
            if depth > MAX_DEPTH {
                return Err(BadEncoding);
            }

            match self.u8()? {
                TAG_NULL => Ok(Value::Null),
                TAG_FALSE => Ok(Value::Bool(false)),
                TAG_TRUE => Ok(Value::Bool(true)),
                TAG_NUMBER => Ok(Value::Number(self.f64()?)),
                TAG_STRING => Ok(Value::str(self.text()?)),

                TAG_ARRAY => {
                    let count = self.u32()? as usize;
                    // A count is a claim; only trust it as far as the bytes go.
                    let mut items = Vec::with_capacity(count.min(1024));
                    for _ in 0..count {
                        items.push(self.value(depth + 1)?);
                    }
                    Ok(Value::array(items))
                }

                TAG_OBJECT => {
                    let count = self.u32()? as usize;
                    let mut fields = BTreeMap::new();
                    for _ in 0..count {
                        let key = self.text()?.to_string();
                        fields.insert(key, self.value(depth + 1)?);
                    }
                    Ok(Value::object(fields))
                }

                _ => Err(BadEncoding),
            }
        }

        fn inputs(&mut self) -> Result<Inputs, BadEncoding> {
            let count = self.u32()? as usize;
            let mut inputs = Inputs::new();

            for _ in 0..count {
                let name = self.text()?.to_string();
                let value = self.value(0)?;
                inputs.insert(name, value);
            }

            Ok(inputs)
        }

        fn done(&self) -> Result<(), BadEncoding> {
            if self.at == self.bytes.len() {
                Ok(())
            } else {
                Err(BadEncoding)
            }
        }
    }

    /// Encodes a row, for a host writing this side by hand.
    pub fn encode_row(row: &Row, out: &mut Vec<u8>) {
        out.extend_from_slice(&(row.width() as u32).to_le_bytes());

        for slot in 0..row.width() as u32 {
            encode_value(row.get(slot).unwrap_or(&Value::Null), out);
        }
    }

    pub fn decode_row(bytes: &[u8]) -> Result<Row, BadEncoding> {
        let mut reader = Reader { bytes, at: 0 };

        // The count is a claim about the bytes that follow. Every value takes
        // at least one byte, so a hostile width cannot become an allocation.
        let width = reader.u32()? as usize;
        if width > reader.bytes.len().saturating_sub(reader.at) {
            return Err(BadEncoding);
        }

        let mut row = Row::new(width);
        for slot in 0..width {
            let value = reader.value(0)?;
            row.set(slot as u32, value);
        }

        reader.done()?;
        Ok(row)
    }

    pub fn decode_inputs(bytes: &[u8]) -> Result<Inputs, BadEncoding> {
        let mut reader = Reader { bytes, at: 0 };
        let inputs = reader.inputs()?;
        reader.done()?;
        Ok(inputs)
    }

    pub fn decode_batch(bytes: &[u8]) -> Result<Vec<Inputs>, BadEncoding> {
        let mut reader = Reader { bytes, at: 0 };

        let count = reader.u32()? as usize;
        let mut sets = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            sets.push(reader.inputs()?);
        }

        reader.done()?;
        Ok(sets)
    }

    pub fn decode_schema(bytes: &[u8]) -> Result<Schema, BadEncoding> {
        let mut reader = Reader { bytes, at: 0 };
        let count = reader.u32()? as usize;

        let mut schema = Schema::new();
        for _ in 0..count {
            let name = reader.text()?.to_string();
            let base = match reader.u8()? {
                0 => Base::Number,
                1 => Base::String,
                2 => Base::Bool,
                3 => Base::Array,
                4 => Base::Object,
                _ => return Err(BadEncoding),
            };
            let nullable = reader.u8()? != 0;

            schema
                .declare(name, Ty::new(base, nullable), crate::error::Span::EMPTY)
                .map_err(|_| BadEncoding)?;
        }

        reader.done()?;
        Ok(schema)
    }

    /// Encodes a schema, for a host writing this side by hand.
    pub fn encode_schema(schema: &Schema, out: &mut Vec<u8>) {
        let mut entries: Vec<(&str, Ty)> = schema.iter().collect();
        entries.sort_by_key(|(name, _)| *name);

        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());

        for (name, ty) in entries {
            encode_bytes(name.as_bytes(), out);
            out.push(match ty.base {
                Base::Number => 0,
                Base::String => 1,
                Base::Bool => 2,
                Base::Array => 3,
                Base::Object => 4,
                Base::Unknown => 1,
            });
            out.push(u8::from(ty.nullable));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::encoding::*;
    use super::*;

    /// Drives the ABI the way a host would.
    struct Host {
        engine: *mut Engine,
    }

    impl Host {
        fn new() -> Self {
            let engine = stella_engine_new(0, 0);
            assert!(!engine.is_null());
            Self { engine }
        }

        fn compile(&self, source: &str, schema: &Schema) -> Result<*mut Program, String> {
            let mut encoded = Vec::new();
            encode_schema(schema, &mut encoded);

            let mut program: *mut Program = ptr::null_mut();
            let mut error = StellaBuffer::empty();

            let status = stella_compile(
                self.engine,
                source.as_ptr(),
                source.len(),
                encoded.as_ptr(),
                encoded.len(),
                &mut program,
                &mut error,
            );

            match status {
                Status::Ok => Ok(program),
                Status::CompileFailed => Err(take(&mut error)),
                other => panic!("unexpected status {other:?}"),
            }
        }

        fn evaluate(&self, program: *mut Program, inputs: &Inputs) -> Result<Value, String> {
            let mut encoded = Vec::new();
            encode_inputs(inputs, &mut encoded);

            let mut value = StellaBuffer::empty();
            let mut error = StellaBuffer::empty();

            let status = stella_evaluate(
                program,
                encoded.as_ptr(),
                encoded.len(),
                &mut value,
                &mut error,
            );

            match status {
                Status::Ok => {
                    let bytes = take_bytes(&mut value);
                    Ok(decode_value_for_test(&bytes))
                }
                Status::EvaluateFailed => Err(take(&mut error)),
                other => panic!("unexpected status {other:?}"),
            }
        }
    }

    impl Drop for Host {
        fn drop(&mut self) {
            stella_engine_free(self.engine);
        }
    }

    fn take_bytes(buffer: &mut StellaBuffer) -> Vec<u8> {
        let bytes = unsafe { std::slice::from_raw_parts(buffer.data, buffer.len) }.to_vec();
        stella_buffer_free(buffer);
        bytes
    }

    fn take(buffer: &mut StellaBuffer) -> String {
        String::from_utf8(take_bytes(buffer)).unwrap()
    }

    /// Reads one encoded value back, mirroring what a host would implement.
    fn decode_value_for_test(bytes: &[u8]) -> Value {
        let mut inputs = Vec::new();
        inputs.extend_from_slice(&1u32.to_le_bytes());
        inputs.extend_from_slice(&1u32.to_le_bytes());
        inputs.push(b'v');
        inputs.extend_from_slice(bytes);

        decode_inputs(&inputs).unwrap().get("v").unwrap().clone()
    }

    fn schema() -> Schema {
        Schema::new()
            .required("AGE", Base::Number)
            .required("GENDER", Base::String)
            .optional("DEPARTMENT", Base::String)
    }

    fn inputs(age: f64, gender: &str) -> Inputs {
        Inputs::new()
            .with("AGE", Value::Number(age))
            .with("GENDER", Value::str(gender))
    }

    const POLICY: &str = "AGE GT 18 AND GENDER EQ STR(m)";

    #[test]
    fn compiles_once_and_evaluates_many_times() {
        let host = Host::new();
        let program = host.compile(POLICY, &schema()).unwrap();

        for (age, gender, expected) in [(25.0, "m", true), (25.0, "f", false), (12.0, "m", false)] {
            assert_eq!(
                host.evaluate(program, &inputs(age, gender)).unwrap(),
                Value::Bool(expected)
            );
        }

        stella_program_free(program);
    }

    #[test]
    fn a_compile_error_comes_back_rendered_with_its_position() {
        let host = Host::new();
        let message = host
            .compile("AGE GT DEPARTEMENT", &schema())
            .expect_err("`DEPARTEMENT` is undeclared");

        assert!(message.starts_with("1:8: unknown identifier"));
        assert!(message.contains("did you mean"));
    }

    #[test]
    fn an_evaluation_error_comes_back_rendered() {
        let host = Host::new();
        let program = host.compile("AGE / 0 GT 1", &schema()).unwrap();

        let message = host
            .evaluate(program, &inputs(25.0, "m"))
            .expect_err("dividing by zero should fail");
        assert!(message.contains("division by zero"));

        stella_program_free(program);
    }

    /// A refusal is an answer, not a failure.
    #[test]
    fn a_denial_returns_ok_with_false() {
        let host = Host::new();
        let program = host.compile(POLICY, &schema()).unwrap();

        assert_eq!(
            host.evaluate(program, &inputs(12.0, "m")).unwrap(),
            Value::Bool(false)
        );

        stella_program_free(program);
    }

    #[test]
    fn a_program_survives_being_stored_and_loaded_through_the_boundary() {
        let host = Host::new();
        let program = host.compile(POLICY, &schema()).unwrap();

        let mut stored = StellaBuffer::empty();
        assert_eq!(stella_program_bytes(program, &mut stored), Status::Ok);
        let bytes = take_bytes(&mut stored);
        stella_program_free(program);

        let mut loaded: *mut Program = ptr::null_mut();
        let mut error = StellaBuffer::empty();
        assert_eq!(
            stella_load(host.engine, bytes.as_ptr(), bytes.len(), &mut loaded, &mut error),
            Status::Ok
        );

        assert_eq!(
            host.evaluate(loaded, &inputs(25.0, "m")).unwrap(),
            Value::Bool(true)
        );

        stella_program_free(loaded);
    }

    #[test]
    fn a_batch_answers_every_set_including_the_ones_that_fail() {
        let host = Host::new();
        let program = host.compile(POLICY, &schema()).unwrap();

        let sets = [inputs(25.0, "m"), Inputs::new(), inputs(12.0, "m")];

        let mut encoded = Vec::new();
        encoded.extend_from_slice(&(sets.len() as u32).to_le_bytes());
        for set in &sets {
            encode_inputs(set, &mut encoded);
        }

        let mut values = StellaBuffer::empty();
        let mut error = StellaBuffer::empty();
        assert_eq!(
            stella_evaluate_batch(
                program,
                encoded.as_ptr(),
                encoded.len(),
                &mut values,
                &mut error
            ),
            Status::Ok
        );

        let bytes = take_bytes(&mut values);
        assert_eq!(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]), 3);

        // First set: allowed.
        assert_eq!(bytes[4], Status::Ok as u8);
        assert_eq!(bytes[5], 2 /* true */);

        // Second set: a required input was missing.
        assert_eq!(bytes[6], Status::EvaluateFailed as u8);

        stella_program_free(program);
    }

    /// Nothing may unwind into the host, and nothing may be dereferenced
    /// unchecked. Every entry point is given the worst arguments a host can
    /// pass.
    #[test]
    fn null_and_nonsense_arguments_are_refused_rather_than_dereferenced() {
        let mut buffer = StellaBuffer::empty();
        let mut program: *mut Program = ptr::null_mut();

        assert_eq!(
            stella_engine_fingerprint(ptr::null(), &mut buffer),
            Status::BadArgument
        );
        assert_eq!(
            stella_program_bytes(ptr::null(), &mut buffer),
            Status::BadArgument
        );
        assert_eq!(
            stella_program_result_type(ptr::null(), &mut buffer),
            Status::BadArgument
        );
        assert_eq!(
            stella_compile(
                ptr::null(),
                ptr::null(),
                0,
                ptr::null(),
                0,
                &mut program,
                &mut buffer
            ),
            Status::BadArgument
        );
        assert_eq!(
            stella_evaluate(ptr::null(), ptr::null(), 0, &mut buffer, &mut buffer),
            Status::BadArgument
        );

        // Freeing null, and freeing twice, are both no-ops.
        stella_engine_free(ptr::null_mut());
        stella_program_free(ptr::null_mut());
        stella_buffer_free(ptr::null_mut());
        stella_buffer_free(&mut buffer);
        stella_buffer_free(&mut buffer);
    }

    /// A length that does not match the pointer is caught by the encoding
    /// reader rather than read past.
    #[test]
    fn a_truncated_or_corrupt_input_buffer_is_refused() {
        let host = Host::new();
        let program = host.compile(POLICY, &schema()).unwrap();

        let mut encoded = Vec::new();
        encode_inputs(&inputs(25.0, "m"), &mut encoded);

        for cut in 0..encoded.len() {
            let mut value = StellaBuffer::empty();
            let mut error = StellaBuffer::empty();

            let status = stella_evaluate(
                program,
                encoded.as_ptr(),
                cut,
                &mut value,
                &mut error,
            );

            assert_eq!(status, Status::BadEncoding, "a {cut}-byte input should be refused");
            stella_buffer_free(&mut value);
            stella_buffer_free(&mut error);
        }

        stella_program_free(program);
    }

    /// A count field is a claim about the bytes that follow, and a hostile one
    /// must not become an allocation.
    #[test]
    fn an_enormous_declared_count_does_not_become_an_allocation() {
        let mut encoded = Vec::new();
        encoded.extend_from_slice(&u32::MAX.to_le_bytes());

        assert_eq!(decode_inputs(&encoded), Err(BadEncoding));
        assert_eq!(decode_batch(&encoded), Err(BadEncoding));
        assert_eq!(decode_schema(&encoded), Err(BadEncoding));
    }

    #[test]
    fn deeply_nested_values_are_refused() {
        let mut encoded = Vec::new();
        encoded.extend_from_slice(&1u32.to_le_bytes());
        encoded.extend_from_slice(&1u32.to_le_bytes());
        encoded.push(b'v');

        for _ in 0..200 {
            encoded.push(5 /* array */);
            encoded.extend_from_slice(&1u32.to_le_bytes());
        }
        encoded.push(0 /* null */);

        assert_eq!(decode_inputs(&encoded), Err(BadEncoding));
    }

    #[test]
    fn every_kind_of_value_survives_the_encoding() {
        let mut fields = std::collections::BTreeMap::new();
        fields.insert("name".to_string(), Value::str("Kerim"));
        fields.insert("level".to_string(), Value::Number(3.0));

        for value in [
            Value::Null,
            Value::Bool(true),
            Value::Bool(false),
            Value::Number(3.14),
            Value::Number(-0.0),
            Value::str("yaş"),
            Value::str(""),
            Value::array(vec![Value::Number(1.0), Value::str("two")]),
            Value::object(fields),
        ] {
            let mut encoded = Vec::new();
            encode_value(&value, &mut encoded);

            assert_eq!(decode_value_for_test(&encoded), value);
        }
    }

    #[test]
    fn schemas_survive_the_encoding() {
        let mut encoded = Vec::new();
        encode_schema(&schema(), &mut encoded);

        let read = decode_schema(&encoded).unwrap();
        assert_eq!(read.lookup("AGE"), Some(Ty::NUMBER));
        assert_eq!(read.lookup("DEPARTMENT"), Some(Ty::optional(Base::String)));
    }

    #[test]
    fn limits_can_be_tightened_for_policies_written_by_tenants() {
        let engine = stella_engine_new(4, 16);
        assert!(!engine.is_null());

        let mut encoded = Vec::new();
        encode_schema(&schema(), &mut encoded);

        let deep = format!("{}AGE GT 1{}", "(".repeat(20), ")".repeat(20));
        let mut program: *mut Program = ptr::null_mut();
        let mut error = StellaBuffer::empty();

        let status = stella_compile(
            engine,
            deep.as_ptr(),
            deep.len(),
            encoded.as_ptr(),
            encoded.len(),
            &mut program,
            &mut error,
        );

        assert_eq!(status, Status::CompileFailed);
        assert!(take(&mut error).contains("nests deeper than 4"));

        stella_engine_free(engine);
    }

    /// The positional path has to answer exactly what the named one does.
    #[test]
    fn a_row_decides_the_same_way_as_named_inputs() {
        let host = Host::new();
        let program = host.compile(POLICY, &schema()).unwrap();

        for (age, gender, expected) in [(25.0, "m", true), (25.0, "f", false), (12.0, "m", false)] {
            let named = inputs(age, gender);
            let row = Row::from_inputs(&schema(), &named);

            let mut encoded = Vec::new();
            encode_row(&row, &mut encoded);

            let mut value = StellaBuffer::empty();
            let mut error = StellaBuffer::empty();
            assert_eq!(
                stella_evaluate_row(program, encoded.as_ptr(), encoded.len(), &mut value, &mut error),
                Status::Ok
            );

            let bytes = take_bytes(&mut value);
            assert_eq!(decode_value_for_test(&bytes), Value::Bool(expected));

            // And the same answer through the named path.
            assert_eq!(
                host.evaluate(program, &named).unwrap(),
                Value::Bool(expected)
            );
        }

        stella_program_free(program);
    }

    /// A host resolves its field names to slots once, then fills rows by
    /// position — which is the point of the whole arrangement.
    #[test]
    fn slots_are_readable_through_the_boundary() {
        let host = Host::new();
        let program = host.compile(POLICY, &schema()).unwrap();

        assert_eq!(stella_program_width(program), 3);

        let slot = |name: &str| stella_program_slot(program, name.as_ptr(), name.len());

        // Sorted order: AGE, DEPARTMENT, GENDER.
        assert_eq!(slot("AGE"), 0);
        assert_eq!(slot("DEPARTMENT"), 1);
        assert_eq!(slot("GENDER"), 2);
        assert_eq!(slot("NOPE"), -1);

        assert_eq!(stella_program_slot(ptr::null(), "AGE".as_ptr(), 3), -1);
        assert_eq!(stella_program_width(ptr::null()), -1);

        stella_program_free(program);
    }

    /// An unset slot is absent, which a required input refuses and an optional
    /// one accepts.
    #[test]
    fn an_unset_slot_reads_as_absent() {
        let host = Host::new();
        let program = host.compile("DEPARTMENT IS NULL", &schema()).unwrap();

        let mut encoded = Vec::new();
        encode_row(&Row::new(3), &mut encoded);

        let mut value = StellaBuffer::empty();
        let mut error = StellaBuffer::empty();
        assert_eq!(
            stella_evaluate_row(program, encoded.as_ptr(), encoded.len(), &mut value, &mut error),
            Status::Ok
        );
        assert_eq!(decode_value_for_test(&take_bytes(&mut value)), Value::Bool(true));

        stella_program_free(program);

        // A required input, though, is missing rather than absent.
        let program = host.compile(POLICY, &schema()).unwrap();
        let mut value = StellaBuffer::empty();
        let mut error = StellaBuffer::empty();
        assert_eq!(
            stella_evaluate_row(program, encoded.as_ptr(), encoded.len(), &mut value, &mut error),
            Status::EvaluateFailed
        );
        assert!(take(&mut error).contains("was not supplied"));

        stella_program_free(program);
    }

    #[test]
    fn a_truncated_or_hostile_row_is_refused() {
        let host = Host::new();
        let program = host.compile(POLICY, &schema()).unwrap();

        let mut encoded = Vec::new();
        encode_row(&Row::from_inputs(&schema(), &inputs(25.0, "m")), &mut encoded);

        for cut in 0..encoded.len() {
            let mut value = StellaBuffer::empty();
            let mut error = StellaBuffer::empty();

            assert_eq!(
                stella_evaluate_row(program, encoded.as_ptr(), cut, &mut value, &mut error),
                Status::BadEncoding,
                "a {cut}-byte row should be refused"
            );

            stella_buffer_free(&mut value);
            stella_buffer_free(&mut error);
        }

        // A width larger than the bytes behind it is a claim, not a fact.
        assert_eq!(decode_row(&u32::MAX.to_le_bytes()), Err(BadEncoding));

        stella_program_free(program);
    }

    #[test]
    fn rows_survive_the_encoding() {
        let row = Row::new(3)
            .with(0, Value::Number(25.0))
            .with(2, Value::str("m"));

        let mut encoded = Vec::new();
        encode_row(&row, &mut encoded);

        assert_eq!(decode_row(&encoded).unwrap(), row);
    }

    #[test]
    fn the_version_and_fingerprint_are_readable() {
        let host = Host::new();

        let mut buffer = StellaBuffer::empty();
        assert_eq!(stella_version(&mut buffer), Status::Ok);
        assert_eq!(take(&mut buffer), env!("CARGO_PKG_VERSION"));

        assert_eq!(
            stella_engine_fingerprint(host.engine, &mut buffer),
            Status::Ok
        );
        assert_eq!(take(&mut buffer).len(), 16);
    }
}
