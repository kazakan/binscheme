use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::ast::{Definition, Name};
use crate::error::{Error, Pos, Result};
use crate::model::SchemaCollection;
use crate::parser;
use crate::resolve::{resolve, Source};

/// Loads a `.binscheme` file and everything it imports.
pub fn load(path: impl AsRef<Path>) -> Result<SchemaCollection> {
    let path = path.as_ref();
    let mut sources = Vec::new();
    let mut seen = HashMap::new();
    let mut stack = vec![open(path, &mut seen).map_err(|e| e.in_file(Some(path)))?];

    // Depth first, so that the definitions of an import come before those of the
    // file that imports it. An explicit stack keeps long import chains off the call stack.
    while let Some(file) = stack.last_mut() {
        let Some(import) = file.imports.next() else {
            let file = stack.pop().expect("the stack is not empty");
            seen.insert(file.id, State::Loaded);
            sources.push(Source {
                path: Some(file.path),
                definitions: file.definitions,
            });
            continue;
        };
        let importer = file.path.clone();
        let target = importer
            .parent()
            .unwrap_or(Path::new(""))
            .join(&import.text);
        let fail = |e: Error| e.at(import.pos).in_file(Some(&importer));
        match seen.get(&identify(&target).map_err(fail)?) {
            Some(State::Loaded) => {}
            Some(State::Loading) => {
                let message = format!("circular import of \"{}\"", import.text);
                return Err(Error::schema(import.pos, message).in_file(Some(&importer)));
            }
            None => stack.push(open(&target, &mut seen).map_err(|e| {
                // A problem inside the imported file already has its own position.
                if e.line().is_some() {
                    e.in_file(Some(&target))
                } else {
                    fail(e)
                }
            })?),
        }
    }
    resolve(&sources)
}

/// Parses a schema from a string. Imports are an error, because there is no file
/// that their paths could be relative to.
pub fn parse_str(source: &str) -> Result<SchemaCollection> {
    let file = parser::parse(source)?;
    if let Some(import) = file.imports.first() {
        return Err(Error::schema(
            import.pos,
            "imports need a file; use `load` instead",
        ));
    }
    resolve(&[Source {
        path: None,
        definitions: file.definitions,
    }])
}

enum State {
    Loading,
    Loaded,
}

struct OpenFile {
    id: PathBuf,
    path: PathBuf,
    imports: std::vec::IntoIter<Name>,
    definitions: Vec<Definition>,
}

fn identify(path: &Path) -> Result<PathBuf> {
    fs::canonicalize(path).map_err(|e| cannot_read(path, e))
}

fn cannot_read(path: &Path, error: std::io::Error) -> Error {
    Error::io(
        error.kind(),
        format!("cannot read \"{}\": {error}", path.display()),
    )
}

fn open(path: &Path, seen: &mut HashMap<PathBuf, State>) -> Result<OpenFile> {
    let id = identify(path)?;
    let bytes = fs::read(&id).map_err(|e| cannot_read(path, e))?;
    let source = String::from_utf8(bytes).map_err(|e| {
        let valid = String::from_utf8_lossy(&e.as_bytes()[..e.utf8_error().valid_up_to()]);
        let line = valid.matches('\n').count() as u32 + 1;
        let column = valid.chars().rev().take_while(|&c| c != '\n').count() as u32 + 1;
        Error::syntax(Pos { line, column }, "the file is not valid UTF-8")
    })?;
    let file = parser::parse(&source)?;
    seen.insert(id.clone(), State::Loading);
    Ok(OpenFile {
        id,
        path: path.to_path_buf(),
        imports: file.imports.into_iter(),
        definitions: file.definitions,
    })
}
