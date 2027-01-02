//! Reading and writing the binary form of schemes.
//!
//! A [`Program`] is a schema compiled for this purpose, and a [`Codec`] runs it for
//! one scheme. [`Codec::decode`] and [`Codec::encode`] work with [`Value`], and
//! [`Codec::view`] and [`Codec::decode_columns`] read only the fields that are needed.
//! [`Codec::encode_to`] writes many values into a file or a socket, one after another.
//! A language binding can implement [`Builder`] and [`Source`] to work with its own
//! objects without a detour through `Value`.

mod bits;
mod decode;
mod encode;
mod partial;
mod parts;
mod plan;
mod value;
mod variable;
mod varint;

use std::fmt;
use std::io;
use std::sync::Arc;

pub use decode::Builder;
pub use encode::{each, Source};
pub use partial::{Columns, View};
pub use plan::{EnumId, NameId, Program};

use crate::model::Value;
use decode::Decoder;
use value::Values;

/// What a codec accepts, so that a small input or value cannot use up the stack or the memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// How deeply schemes may be nested. The outermost scheme is level 1. Nesting that
    /// would take up too much of the stack is an error whatever the limit is.
    pub max_depth: usize,
    /// How many elements an array may have when an element can take zero bytes. Also limits
    /// the schemes and elements that take zero bytes in the whole input: there may be this
    /// many, and 8 more for each byte.
    pub max_empty_elements: u64,
    /// How many times the size of the input the fields at offsets may take in total.
    /// They can overlap, so the input size alone does not limit them.
    pub max_overlap: u64,
    /// How many bytes that belong to no field may be written in total. They fill the gaps
    /// before fields at offsets, so that a small value could need a lot of memory.
    /// The 0 bits of `unary` and `rice` count too where a number has more than 8 bytes of them.
    pub max_gap_bytes: u64,
}

impl Limits {
    /// How many schemes and elements may take zero bytes in an input of this size.
    #[cfg_attr(kani, kani::ensures(|limit| *limit >= self.max_empty_elements))]
    #[cfg_attr(kani, kani::ensures(|limit| *limit == u64::MAX || u128::from(*limit) == u128::from(self.max_empty_elements) + 8 * size as u128))]
    fn max_empty(&self, size: usize) -> u64 {
        let more = (size as u64).saturating_mul(8);
        self.max_empty_elements.saturating_add(more)
    }

    /// How many bytes belong to no field after another gap, if there may be so many.
    #[cfg_attr(kani, kani::ensures(|sum| sum.is_some() == (u128::from(gaps) + size as u128 <= u128::from(self.max_gap_bytes))))]
    #[cfg_attr(kani, kani::ensures(|sum| sum.map_or(true, |sum| u128::from(sum) == u128::from(gaps) + size as u128)))]
    fn add_gap(&self, gaps: u64, size: usize) -> Option<u64> {
        let sum = gaps.checked_add(size as u64)?;
        (sum <= self.max_gap_bytes).then_some(sum)
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_depth: 64,
            max_empty_elements: 65536,
            max_overlap: 8,
            max_gap_bytes: 16 << 20,
        }
    }
}

/// Why a value could not be read or written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecError {
    message: String,
    path: String,
    offset: Option<usize>,
}

impl CodecError {
    /// An error for a [`Builder`] or a [`Source`] to return. The codec adds the path.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            path: String::new(),
            offset: None,
        }
    }

    fn at(mut self, offset: usize) -> Self {
        self.offset = Some(offset);
        self
    }

    /// Adds to the offset, for input that is a part of something larger.
    pub fn moved(mut self, by: usize) -> Self {
        self.offset = self.offset.map(|offset| offset + by);
        self
    }

    /// The description, without the path and the offset.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The field with the problem, such as `items[3].name`. Empty for the whole scheme.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The position in the input, when reading.
    pub fn offset(&self) -> Option<usize> {
        self.offset
    }
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.path.is_empty() {
            write!(f, "{}: ", self.path)?;
        }
        f.write_str(&self.message)?;
        if let Some(offset) = self.offset {
            write!(f, " (at byte {offset})")?;
        }
        Ok(())
    }
}

impl std::error::Error for CodecError {}

/// The error type of a [`Builder`] or a [`Source`].
pub trait Failure: From<CodecError> {
    /// The codec error to add a path to, unless this is an error of the host language.
    fn codec_error(&mut self) -> Option<&mut CodecError>;
}

impl Failure for CodecError {
    fn codec_error(&mut self) -> Option<&mut CodecError> {
        Some(self)
    }
}

/// Why [`Codec::encode_to`] stopped.
#[derive(Debug)]
pub enum WriteError {
    /// A value does not fit the schema. The path starts with its index, such as
    /// `[2].message`.
    Codec(CodecError),
    /// The writer failed.
    Io(io::Error),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Codec(error) => error.fmt(f),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for WriteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Codec(error) => Some(error),
            Self::Io(error) => Some(error),
        }
    }
}

impl From<CodecError> for WriteError {
    fn from(error: CodecError) -> Self {
        Self::Codec(error)
    }
}

impl From<io::Error> for WriteError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl Failure for WriteError {
    fn codec_error(&mut self) -> Option<&mut CodecError> {
        match self {
            Self::Codec(error) => Some(error),
            Self::Io(_) => None,
        }
    }
}

fn in_field<E: Failure>(mut error: E, name: &str) -> E {
    if let Some(e) = error.codec_error() {
        let separator = match e.path.as_bytes().first() {
            None | Some(b'[') => "",
            Some(_) => ".",
        };
        e.path = format!("{name}{separator}{}", e.path);
    }
    error
}

fn in_element<E: Failure>(mut error: E, index: usize) -> E {
    if let Some(e) = error.codec_error() {
        let separator = match e.path.as_bytes().first() {
            None | Some(b'[') => "",
            Some(_) => ".",
        };
        e.path = format!("[{index}]{separator}{}", e.path);
    }
    error
}

/// Stops a recursion before it overflows the stack. The stack that schemes and arrays
/// take up depends on the schema, so a limit on the depth alone is not enough.
#[derive(Clone, Copy)]
struct StackGuard {
    start: usize,
}

impl StackGuard {
    /// Threads have at least 512 KiB on the common platforms. Without optimizations,
    /// a level takes up several times as much; Rust threads have 2 MiB.
    const MAX_BYTES: usize = if cfg!(debug_assertions) {
        1024 * 1024
    } else {
        320 * 1024
    };

    fn new() -> Self {
        Self {
            start: Self::position(),
        }
    }

    #[inline(always)]
    fn position() -> usize {
        let marker = 0_u8;
        std::ptr::from_ref(std::hint::black_box(&marker)) as usize
    }

    fn check(self) -> Result<(), CodecError> {
        if Self::position().abs_diff(self.start) > Self::MAX_BYTES {
            return Err(CodecError::new(
                "schemes and arrays are nested too deeply for the stack",
            ));
        }
        Ok(())
    }
}

#[cfg_attr(kani, kani::ensures(|result| result.is_ok() == (end >= data.len())))]
fn check_end(data: &[u8], end: usize) -> Result<(), CodecError> {
    if end < data.len() {
        let message = format!("{} bytes are left after the value", data.len() - end);
        return Err(CodecError::new(message).at(end));
    }
    Ok(())
}

/// Reads and writes the binary form of one scheme.
#[derive(Debug, Clone)]
pub struct Codec {
    program: Arc<Program>,
    root: usize,
    limits: Limits,
    /// The values of the parameters.
    arguments: Vec<Option<i128>>,
}

impl Codec {
    /// Makes a codec with the default limits. `None` when there is no such scheme. If the
    /// scheme has parameters, they need values from
    /// [`with_parameters`](Self::with_parameters).
    pub fn new(program: Arc<Program>, scheme: &str) -> Option<Self> {
        let root = program.scheme(scheme)?;
        Some(Self {
            arguments: vec![None; program.parameters(root).len()],
            program,
            root,
            limits: Limits::default(),
        })
    }

    /// Changes the limits. See [`Limits`] for what they protect against.
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Sets parameters of the scheme. Fails for a name that is not a parameter.
    ///
    /// ```
    /// use binscheme::{parse_str, Codec, Program};
    ///
    /// let schema = parse_str("scheme Image(w, h) { array<uint16_le, $w * $h> pixels; }")?;
    /// let codec = Codec::new(Program::new(&schema).into(), "Image").unwrap();
    /// let codec = codec.with_parameters(&[("w", 2), ("h", 1)])?;
    /// assert!(codec.decode(&[1, 0, 2, 0]).is_ok());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn with_parameters(
        mut self,
        values: &[(impl AsRef<str>, i128)],
    ) -> Result<Self, CodecError> {
        for (name, value) in values {
            let name = name.as_ref();
            let parameters = self.program.parameters(self.root);
            let Some(index) = parameters.iter().position(|p| p == name) else {
                let scheme = &self.program.schemes[self.root].name;
                return Err(CodecError::new(format!(
                    "scheme `{scheme}` has no parameter `{name}`"
                )));
            };
            self.arguments[index] = Some(*value);
        }
        Ok(self)
    }

    /// The names of the parameters that have no value yet.
    pub fn missing_parameters(&self) -> Vec<&str> {
        let names = self.program.parameters(self.root).iter();
        let missing = names.zip(&self.arguments).filter(|(_, v)| v.is_none());
        missing.map(|(name, _)| name.as_str()).collect()
    }

    /// Puts the values of the parameters into the slots of the outermost scheme.
    fn push_arguments(&self, slots: &mut Vec<i128>) -> Result<(), CodecError> {
        for (index, argument) in self.arguments.iter().enumerate() {
            let Some(value) = argument else {
                let name = &self.program.parameters(self.root)[index];
                let message = format!("the parameter `{name}` has no value");
                return Err(CodecError::new(message));
            };
            slots.push(*value);
        }
        Ok(())
    }

    /// The schema that the codec was made with.
    pub fn program(&self) -> &Program {
        &self.program
    }

    /// Reads a value that takes up all of `data`.
    pub fn decode(&self, data: &[u8]) -> Result<Vec<(String, Value)>, CodecError> {
        self.decode_with(data, &Values(&self.program))
            .map(value::fields)
    }

    /// Reads a value at the start of `data`, and returns how many bytes it takes.
    pub fn decode_prefix(&self, data: &[u8]) -> Result<(Vec<(String, Value)>, usize), CodecError> {
        let (value, end) = self.decode_prefix_with(data, &Values(&self.program))?;
        Ok((value::fields(value), end))
    }

    /// Writes the fields of the scheme. Integers that are left out get their default
    /// value, and sizes are computed.
    pub fn encode(&self, fields: &[(String, Value)]) -> Result<Vec<u8>, CodecError> {
        let value = value::Given::Fields(fields);
        self.encode_with(&value, &Values(&self.program))
    }

    /// Like [`decode`](Self::decode), for the values of a [`Builder`].
    pub fn decode_with<B: Builder>(&self, data: &[u8], builder: &B) -> Result<B::Value, B::Error> {
        let (value, end) = self.decode_prefix_with(data, builder)?;
        check_end(data, end)?;
        Ok(value)
    }

    /// Like [`decode_prefix`](Self::decode_prefix), for the values of a [`Builder`].
    pub fn decode_prefix_with<B: Builder>(
        &self,
        data: &[u8],
        builder: &B,
    ) -> Result<(B::Value, usize), B::Error> {
        let mut decoder = Decoder::new(&self.program, self.limits, data, builder);
        let value = decoder.outermost(self, |decoder| decoder.scheme(self.root, 1))?;
        Ok((value, decoder.position))
    }

    /// Reads values that follow each other until `data` ends.
    pub fn decode_many(&self, data: &[u8]) -> Result<Vec<Vec<(String, Value)>>, CodecError> {
        let values = self.decode_many_with(data, &Values(&self.program))?;
        Ok(values.into_iter().map(value::fields).collect())
    }

    /// Like [`decode_many`](Self::decode_many), for the values of a [`Builder`].
    pub fn decode_many_with<B: Builder>(
        &self,
        data: &[u8],
        builder: &B,
    ) -> Result<Vec<B::Value>, B::Error> {
        let mut values = Vec::new();
        let mut decoder = Decoder::new(&self.program, self.limits, data, builder);
        decoder.repeat(|decoder| {
            values.push(decoder.outermost(self, |decoder| decoder.scheme(self.root, 1))?);
            Ok(())
        })?;
        Ok(values)
    }

    /// Like [`encode`](Self::encode), for the values of a [`Source`].
    pub fn encode_with<S: Source>(
        &self,
        value: &S::Value,
        source: &S,
    ) -> Result<Vec<u8>, S::Error> {
        encode::run(self, value, source)
    }

    /// Writes values that follow each other, which [`decode_many`](Self::decode_many) can
    /// read. Takes them from the iterator one at a time and passes each one to the writer
    /// when it is complete, so only one has to be in memory.
    ///
    /// After an error, the values before the one with the problem are written, and nothing
    /// of that one unless the writer itself failed. The writer gets one call of `write_all`
    /// for each value, so a [`BufWriter`](io::BufWriter) is faster for small values. It is
    /// not flushed.
    ///
    /// ```
    /// use binscheme::model::Value;
    /// use binscheme::{parse_str, Codec, Program};
    ///
    /// let schema = parse_str("scheme Point { uint8_be x; uint8_be y; }")?;
    /// let codec = Codec::new(Program::new(&schema).into(), "Point").unwrap();
    /// let points = (1..=3).map(|x| [("x".to_string(), Value::Integer(x))]);
    /// let mut file = Vec::new();
    /// codec.encode_to(&mut file, points)?;
    /// assert_eq!(file, [1, 0, 2, 0, 3, 0]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn encode_to(
        &self,
        mut writer: impl io::Write,
        values: impl IntoIterator<Item = impl AsRef<[(String, Value)]>>,
    ) -> Result<(), WriteError> {
        let source = Values(&self.program);
        each(values, |fields| {
            let value = value::Given::Fields(fields.as_ref());
            let bytes = self.encode_one_of_many(&value, &source)?;
            Ok(writer.write_all(&bytes)?)
        })
    }

    /// Like [`encode_to`](Self::encode_to), for the values of a [`Source`]. Getting a value
    /// and writing its bytes can fail with errors of the caller.
    pub fn encode_to_with<S: Source, E: Failure + From<S::Error>>(
        &self,
        values: impl IntoIterator<Item = Result<S::Value, E>>,
        source: &S,
        mut write: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        each(values, |value| {
            write(&self.encode_one_of_many(&value?, source)?)
        })
    }

    /// Like [`encode_with`](Self::encode_with), but fails if nothing could find the value
    /// among others.
    fn encode_one_of_many<S: Source>(
        &self,
        value: &S::Value,
        source: &S,
    ) -> Result<Vec<u8>, S::Error> {
        let bytes = self.encode_with(value, source)?;
        if bytes.is_empty() {
            let message = "takes no bytes, so it could not be found when reading";
            return Err(CodecError::new(message).into());
        }
        Ok(bytes)
    }
}
