//! Parser and schema model for the binScheme language.
//!
//! The language and the model are described in `docs/spec.md`. [`load`] reads a
//! `.binscheme` file with its imports, checks it and returns a
//! [`SchemaCollection`]. A collection that was returned without an error follows
//! every schema rule of the specification.

mod ast;
mod error;
mod lexer;
mod loader;
pub mod model;
mod parser;
mod resolve;

pub use error::{Error, ErrorKind};
pub use loader::{load, parse_str};
pub use model::SchemaCollection;
