//! Parser and schema model for the binScheme language.
//!
//! The language and the model are described in `docs/spec.md`. [`load`] reads a
//! `.binscheme` file with its imports, checks it and returns a
//! [`SchemaCollection`]. A collection that was returned without an error follows
//! every schema rule of the specification.
//!
//! [`Codec`] reads and writes the binary form of one scheme of a collection.

mod ast;
pub mod codec;
mod error;
mod lexer;
mod loader;
pub mod model;
mod parser;
mod resolve;

pub use codec::{Codec, CodecError, Limits, Program};
pub use error::{Error, ErrorKind};
pub use loader::{load, parse_str};
pub use model::SchemaCollection;
