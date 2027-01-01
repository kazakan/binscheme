//! Loading files that import each other.

use std::fs;
use std::path::{Path, PathBuf};

use binscheme_core::{load, ErrorKind};

/// A directory of schema files that is removed at the end of the test.
struct Files(PathBuf);

impl Files {
    fn new(test: &str, files: &[(&str, &str)]) -> Self {
        let name = format!("binscheme-core-{}-{test}", std::process::id());
        let root = std::env::temp_dir().join(name);
        for (path, text) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        Self(root)
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn paths_are_relative_to_the_importing_file() {
    let files = Files::new(
        "relative",
        &[
            (
                "main.binscheme",
                "import \"game/player.binscheme\"; import \"shared/types.binscheme\";
                 scheme Main { Player p; Point q; } Point copy = origin {};",
            ),
            (
                "game/player.binscheme",
                "import \"../shared/types.binscheme\"; scheme Player { Point at; }",
            ),
            (
                "shared/types.binscheme",
                "scheme Point { uint8_be x; } Point origin = { x = 0 };",
            ),
        ],
    );
    // `types` is reached twice and loaded once.
    let schema = load(files.0.join("main.binscheme")).unwrap();
    let names: Vec<_> = schema.schemes.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Point", "Player", "Main"]);
    assert_eq!(schema.instances.len(), 2);
}

#[test]
fn circular_imports_are_an_error() {
    let files = Files::new(
        "circular",
        &[
            ("a.binscheme", "import \"b.binscheme\";"),
            ("b.binscheme", "\nimport \"a.binscheme\";"),
        ],
    );
    let error = load(files.0.join("a.binscheme")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Schema);
    assert!(error.message().contains("circular import"));
    assert!(error.file().unwrap().ends_with("b.binscheme"));
    assert_eq!((error.line(), error.column()), (Some(2), Some(8)));
}

#[test]
fn missing_files_are_an_error() {
    let files = Files::new("missing", &[("a.binscheme", "import \"b.binscheme\";")]);
    let error = load(files.0.join("a.binscheme")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io);
    assert!(error.file().unwrap().ends_with("a.binscheme"));
    assert_eq!(error.line(), Some(1));

    let error = load(Path::new("does-not-exist.binscheme")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io);
}

#[test]
fn errors_name_the_imported_file() {
    let files = Files::new(
        "names",
        &[
            (
                "syntax.binscheme",
                "import \"bad_syntax.binscheme\"; scheme A { uint8_be x; }",
            ),
            ("bad_syntax.binscheme", "scheme B {\n uint8_be; }"),
            (
                "twice.binscheme",
                "import \"b.binscheme\"; scheme B { uint8_be x; }",
            ),
            ("b.binscheme", "scheme B { uint8_be x; }"),
            (
                "type.binscheme",
                "import \"bad_type.binscheme\"; scheme A { uint8_be x; }",
            ),
            ("bad_type.binscheme", "scheme C {\n\n Nope x; }"),
        ],
    );
    let error = load(files.0.join("syntax.binscheme")).unwrap_err();
    assert!(error.file().unwrap().ends_with("bad_syntax.binscheme"));
    assert_eq!((error.line(), error.column()), (Some(2), Some(10)));

    let error = load(files.0.join("twice.binscheme")).unwrap_err();
    assert!(error.file().unwrap().ends_with("twice.binscheme"));
    assert!(error.message().contains("b.binscheme:1"), "{error}");

    let error = load(files.0.join("type.binscheme")).unwrap_err();
    assert!(error.file().unwrap().ends_with("bad_type.binscheme"));
    assert!(error.to_string().contains("bad_type.binscheme:3:2: "));
}

#[test]
fn invalid_utf8_has_a_position() {
    let files = Files::new("utf8", &[("a.binscheme", "")]);
    let path = files.0.join("a.binscheme");
    fs::write(&path, b"// ok\n// \xff").unwrap();
    let error = load(&path).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Syntax);
    assert_eq!((error.line(), error.column()), (Some(2), Some(4)));
}
