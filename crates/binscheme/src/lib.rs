#![doc = include_str!("../README.md")]

mod ast;
pub mod codec;
mod error;
mod float16;
mod lexer;
mod loader;
pub mod model;
mod parser;
mod resolve;

pub use codec::{Codec, CodecError, Limits, Program, WriteError};
pub use error::{Error, ErrorKind};
pub use loader::{load, parse_str};
pub use model::SchemaCollection;
