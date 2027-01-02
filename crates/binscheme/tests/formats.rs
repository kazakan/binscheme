//! Reads and writes samples of real formats with the schemas in `examples/formats`.
//!
//! The samples and the values they must have are in `tests/formats`, described in its
//! README. `tests/test_formats.py` checks the same samples from Python.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use binscheme::model::Value;
use binscheme::{load, Codec, Program};

struct Sample {
    title: String,
    data: Vec<u8>,
    /// Paths such as `chunks[0].type` and the text of their values.
    expected: Vec<(String, String)>,
}

fn repository() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The names of the files in a directory that have the extension, without it.
fn names(directory: &str, extension: &str) -> BTreeSet<String> {
    let files = fs::read_dir(repository().join(directory)).unwrap();
    let files = files.map(|file| file.unwrap().path());
    files
        .filter(|path| path.extension().is_some_and(|e| e == extension))
        .map(|path| path.file_stem().unwrap().to_str().unwrap().to_string())
        .collect()
}

fn hex(text: &str) -> impl Iterator<Item = u8> + '_ {
    text.split_whitespace().flat_map(|part| {
        let (byte, count) = part.split_once('*').unwrap_or((part, "1"));
        let byte = u8::from_str_radix(byte, 16).unwrap();
        std::iter::repeat_n(byte, count.parse().unwrap())
    })
}

/// The scheme of a file and its samples.
fn samples(path: &Path) -> (String, Vec<Sample>) {
    let text = fs::read_to_string(path).unwrap();
    let (mut scheme, mut samples) = (String::new(), Vec::<Sample>::new());
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix("scheme ") {
            scheme = name.to_string();
        } else if let Some(title) = line.strip_prefix('[') {
            samples.push(Sample {
                title: title.trim_end_matches(']').to_string(),
                data: Vec::new(),
                expected: Vec::new(),
            });
        } else {
            let sample = samples.last_mut().unwrap();
            match line.split_once(" = ") {
                Some((path, value)) => sample.expected.push((path.into(), value.into())),
                None => sample.data.extend(hex(line)),
            }
        }
    }
    (scheme, samples)
}

fn lookup<'a>(mut value: &'a Value, path: &str) -> &'a Value {
    for step in path.split(['.', '[']) {
        value = match (value, step.strip_suffix(']')) {
            (Value::Array(items), Some(index)) => &items[index.parse::<usize>().unwrap()],
            (Value::Scheme(fields), None) => {
                let field = fields.iter().find(|(name, _)| name == step);
                &field.unwrap_or_else(|| panic!("no `{step}` in {path}")).1
            }
            _ => panic!("`{step}` in {path} does not fit {value:?}"),
        };
    }
    value
}

fn matches(value: &Value, expected: &str) -> bool {
    if let Some(count) = expected.strip_suffix(" elements") {
        let count: usize = count.parse().unwrap();
        return match value {
            Value::Array(items) => items.len() == count,
            Value::Bytes(bytes) => bytes.len() == count,
            _ => false,
        };
    }
    match value {
        Value::Integer(value) => expected.parse() == Ok(*value),
        Value::Float(value) => expected.contains('.') && expected.parse() == Ok(*value),
        Value::String(value) => expected == format!("\"{value}\""),
        Value::Bytes(value) => {
            let expected = expected.strip_prefix("hex").map(hex);
            expected.is_some_and(|expected| expected.eq(value.iter().copied()))
        }
        Value::EnumMember(member) => expected == format!("{}.{}", member.enum_name, member.member),
        Value::Scheme(fields) => fields.is_empty() && expected == "{}",
        Value::Array(_) => false,
    }
}

/// Calls the function for every sample, with its name for messages.
fn for_each(check: impl Fn(&str, &Codec, &Sample)) {
    for name in names("tests/formats", "txt") {
        let schema = repository().join(format!("examples/formats/{name}.binscheme"));
        let schema = load(&schema).unwrap_or_else(|e| panic!("{name}: {e}"));
        let (scheme, samples) = samples(&repository().join(format!("tests/formats/{name}.txt")));
        let codec = Codec::new(Arc::new(Program::new(&schema)), &scheme).unwrap();
        assert!(!samples.is_empty(), "{name}");
        for sample in samples {
            check(&format!("{name}: {}", sample.title), &codec, &sample);
        }
    }
}

#[test]
fn every_schema_has_samples() {
    let schemas = names("examples/formats", "binscheme");
    assert!(!schemas.is_empty());
    assert_eq!(schemas, names("tests/formats", "txt"));
}

#[test]
fn samples_are_read_and_written_back() {
    for_each(|name, codec, sample| {
        let fields = codec.decode(&sample.data);
        let fields = fields.unwrap_or_else(|e| panic!("{name}: {e}"));
        let written = codec.encode(&fields);
        let written = written.unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(written == sample.data, "{name}: other bytes are written");

        assert!(!sample.expected.is_empty(), "{name}");
        let value = Value::Scheme(fields);
        for (path, expected) in &sample.expected {
            let value = lookup(&value, path);
            assert!(
                matches(value, expected),
                "{name}: {path} is {value:?}, not {expected}"
            );
        }
    });
}

/// Damaged data may be an error or other values, but nothing worse.
#[test]
fn damaged_samples_do_not_panic() {
    for_each(|_, codec, sample| {
        let step = sample.data.len() / 500 + 1;
        for at in (0..sample.data.len()).step_by(step) {
            let _ = codec.decode(&sample.data[..at]);
            let mut data = sample.data.clone();
            data[at] ^= 0xFF;
            if let Ok(fields) = codec.decode(&data) {
                let _ = codec.encode(&fields);
            }
        }
    });
}
