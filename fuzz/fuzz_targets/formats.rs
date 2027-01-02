//! Reads damaged files and packets with the schemas in `examples/formats`. The first byte
//! of the input chooses the schema.
#![no_main]

use std::fs;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use binscheme::{load, Codec, Program};
use libfuzzer_sys::fuzz_target;

/// The codecs in the order of the names of the schemas, as in `seeds.py`.
static CODECS: LazyLock<Vec<Codec>> = LazyLock::new(|| {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let files = fs::read_dir(root.join("examples/formats")).unwrap();
    let mut files: Vec<_> = files.map(|file| file.unwrap().path()).collect();
    files.sort();
    let codecs = files.iter().map(|path| {
        let name = path.file_stem().unwrap().to_str().unwrap();
        let samples = fs::read_to_string(root.join(format!("tests/formats/{name}.txt"))).unwrap();
        let scheme = samples
            .lines()
            .find_map(|line| line.strip_prefix("scheme "));
        let program = Program::new(&load(path).unwrap());
        Codec::new(Arc::new(program), scheme.unwrap()).unwrap()
    });
    codecs.collect()
});

fuzz_target!(|input: &[u8]| {
    if let Some((&first, data)) = input.split_first() {
        binscheme_fuzz::check(&CODECS[usize::from(first) % CODECS.len()], data);
    }
});
