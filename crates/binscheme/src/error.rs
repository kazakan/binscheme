use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// A position in a source file. Lines and columns start at 1; columns count characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pos {
    pub line: u32,
    pub column: u32,
}

/// What kind of problem an [`Error`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// A file could not be read.
    Io,
    /// The text does not follow the grammar.
    Syntax,
    /// The text follows the grammar but breaks a rule of the specification.
    Schema,
}

/// The first problem found while loading a schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    message: String,
    file: Option<PathBuf>,
    pos: Option<Pos>,
    io_kind: Option<io::ErrorKind>,
}

pub(crate) type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub(crate) fn io(kind: io::ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Io,
            message: message.into(),
            file: None,
            pos: None,
            io_kind: Some(kind),
        }
    }

    pub(crate) fn syntax(pos: Pos, message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Syntax,
            message: message.into(),
            file: None,
            pos: Some(pos),
            io_kind: None,
        }
    }

    pub(crate) fn schema(pos: Pos, message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Schema,
            message: message.into(),
            file: None,
            pos: Some(pos),
            io_kind: None,
        }
    }

    pub(crate) fn at(mut self, pos: Pos) -> Self {
        self.pos = Some(pos);
        self
    }

    /// Sets the file unless the error already names one.
    pub(crate) fn in_file(mut self, file: Option<&Path>) -> Self {
        if self.file.is_none() {
            self.file = file.map(Path::to_path_buf);
        }
        self
    }

    /// What kind of problem this is.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The description, without the position.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The file with the problem. `None` when the schema was parsed from a string.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// Why the file could not be read, for an error of kind [`ErrorKind::Io`].
    pub fn io_kind(&self) -> Option<io::ErrorKind> {
        self.io_kind
    }

    /// The line, starting at 1.
    pub fn line(&self) -> Option<u32> {
        self.pos.map(|p| p.line)
    }

    /// The column in characters, starting at 1.
    pub fn column(&self) -> Option<u32> {
        self.pos.map(|p| p.column)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(file) = &self.file {
            write!(f, "{}:", file.display())?;
        }
        if let Some(pos) = self.pos {
            write!(f, "{}:{}:", pos.line, pos.column)?;
        }
        if self.file.is_some() || self.pos.is_some() {
            f.write_str(" ")?;
        }
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}
