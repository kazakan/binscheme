# binscheme

Reads and writes binary data that a schema in the binScheme language describes. Schemas are loaded at run time, so there is no code to generate. The crate has no dependencies.

This is the core of the Python package [`binscheme-parser`](https://pypi.org/project/binscheme-parser/), and works without Python. The [language specification](https://github.com/kazakan/binscheme/blob/main/docs/spec.md) describes the syntax of `.binscheme` files and the binary format.

## Installation

```bash
cargo add binscheme
```

Until version 1.0, a new minor version such as 0.3.0 can contain breaking changes. The [changelog](https://github.com/kazakan/binscheme/blob/main/CHANGELOG.md) lists them.

## First Example

```rust
use binscheme::model::Value;
use binscheme::{parse_str, Codec, Program};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema = parse_str(
        "scheme Message { uint16_be id; uint8_be size; string_utf8<$size> text; }",
    )?;
    let program = Program::new(&schema);
    let codec = Codec::new(program.into(), "Message").expect("the scheme exists");

    // `size` is left out, so it is computed.
    let data = codec.encode(&[
        ("id".to_string(), Value::Integer(1)),
        ("text".to_string(), Value::String("hello".to_string())),
    ])?;
    assert_eq!(data, b"\x00\x01\x05hello");

    for (name, value) in codec.decode(&data)? {
        println!("{name} = {value:?}"); // id = Integer(1), size = Integer(5), ...
    }
    Ok(())
}
```

- `parse_str()` parses a schema from a string. `load()` reads a `.binscheme` file and the files that it imports.
- `Program` is the schema, compiled for reading and writing. It is shared by an `Arc`, so the codecs of several schemes can use the same one.
- `Codec` reads and writes one scheme. Create it once and use it for every packet, also from several threads.

## Reading

| Method | Reads |
| --- | --- |
| `decode()` | one value that takes up all of the data |
| `decode_prefix()` | one value at the start of the data, and returns how many bytes it takes |
| `decode_many()` | values that follow each other until the data ends |
| `decode_columns()` | some fields of values that follow each other, one list per field |
| `view()` | one value, but converts a field only when you ask for it |

Fields are pairs of a name and a `Value`, in declaration order. Fields of branches that do not apply are left out. [Calculated variables](https://github.com/kazakan/binscheme/blob/main/docs/spec.md#411-calculated-variables), such as `let length = ...;`, are among the fields as an `Integer`, unless their name starts with `_`.

| Type in the schema | `Value` |
| --- | --- |
| integer, also of variable length, bit field | `Integer(i128)` |
| float | `Float(f64)` |
| string | `String(String)` |
| enum | `EnumMember(EnumMemberReference)` for a member, otherwise `Integer` |
| `array<uint8_be, N>`, `array<uint8_le, N>` | `Bytes(Vec<u8>)` |
| other arrays | `Array(Vec<Value>)` |
| scheme | `Scheme(Vec<(String, Value)>)` |

When you only need some of the fields, `view()` and `decode_columns()` do less work than `decode()`. A field of a nested scheme is written with `.`:

```rust
use binscheme::model::Value;
use binscheme::{parse_str, Codec, Program};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema = parse_str(
        "scheme Header { uint8_be kind; uint8_be size; }
         scheme Packet { Header header; string_utf8<$header.size> name; }",
    )?;
    let codec = Codec::new(Program::new(&schema).into(), "Packet").expect("the scheme exists");

    let view = codec.view(b"\x01\x02hi")?;
    assert_eq!(view.get("name")?, Some(Value::String("hi".to_string())));
    assert_eq!(view.get("header.kind")?, Some(Value::Integer(1)));

    // Two packets that follow each other.
    let columns = codec.decode_columns(b"\x01\x02hi\x02\x00", &["header.kind"])?;
    assert_eq!(columns[0], [Some(Value::Integer(1)), Some(Value::Integer(2))]);
    Ok(())
}
```

Text in fields that are not read is not checked. `decode_columns()` has `None` where a value does not have the field.

## Writing

`encode()` takes the fields in any order. These can be left out:

- A size field is computed from the data that refers to it. If it is given, it must match the data.
- Fields in the calculation of a [calculated variable](https://github.com/kazakan/binscheme/blob/main/docs/spec.md#411-calculated-variables) are computed from it, or from the data whose size it is.
- A constant has its value. If it is given, it must be that value.
- A calculated variable is calculated from the fields and not written. If it is given, it must be the calculated value.
- Other fields take their default value. Integers and bit fields without one are `0`; for other types a missing value is an error.

The offset of a field at an offset is not computed, so it must be given. So are the elements of an array that other fields refer to, as in `$sizes[0]`. Names that the scheme does not have, and fields of branches that do not apply, are errors.

`encode_to()` writes many values that follow each other into a file, a socket or another `io::Write`. It takes them from an iterator one at a time and writes each one when it is complete, so they do not have to fit in memory together:

```rust
use std::io::{BufWriter, Write};

use binscheme::model::Value;
use binscheme::{parse_str, Codec, Program};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema = parse_str("scheme Sample { uint32_be time; uint16_be level; }")?;
    let codec = Codec::new(Program::new(&schema).into(), "Sample").expect("the scheme exists");

    let samples = (0..1000).map(|time| {
        [("time".to_string(), Value::Integer(time)), ("level".to_string(), Value::Integer(7))]
    });
    let mut file = BufWriter::new(std::io::sink()); // or a `File`
    codec.encode_to(&mut file, samples)?;
    file.flush()?;
    Ok(())
}
```

When a value has an error, the values before it are already written, and nothing of the value itself. `decode_many()` reads the values again, unless the scheme takes the rest of the data, as with `...` as a size.

An enum can be given as an `Integer` or an `EnumMember`, and a float also as an `Integer`.

## Errors

Loading a schema returns an `Error` with the file, line and column of the first problem. Reading and writing return a `CodecError` with the path of the field and, when reading, the offset in the data. `encode_to()` returns a `WriteError`, which is a `CodecError` or the `io::Error` of the writer.

```rust
use binscheme::{parse_str, Codec, Program};

fn main() {
    let error = parse_str("scheme S {\n  Missing m;\n}").unwrap_err();
    assert_eq!((error.line(), error.column()), (Some(2), Some(3)));

    let schema = parse_str("scheme S { uint8_be n; string_utf8<$n> text; }").unwrap();
    let codec = Codec::new(Program::new(&schema).into(), "S").unwrap();
    let error = codec.decode(b"\x05hi").unwrap_err();
    assert_eq!((error.path(), error.offset()), ("text", Some(1)));
}
```

## Parameters and Limits

`Codec::with_parameters()` gives values to the [parameters](https://github.com/kazakan/binscheme/blob/main/docs/spec.md#47-parameters) of a scheme, such as `scheme Image(w, h) { ... }`.

`Codec::with_limits()` changes the limits that protect against malicious data: how deeply schemes can be nested, how long an array can be when its elements take no bytes, how much data can be read more than once, and how many bytes can be written to fill the gaps before fields at offsets.

```rust
use binscheme::{parse_str, Codec, Limits, Program};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema = parse_str("scheme Image(w, h) { array<uint16_le, $w * $h> pixels; }")?;
    let codec = Codec::new(Program::new(&schema).into(), "Image")
        .expect("the scheme exists")
        .with_parameters(&[("w", 2), ("h", 1)])?
        .with_limits(Limits { max_depth: 16, ..Limits::default() });
    assert!(codec.decode(&[1, 0, 2, 0]).is_ok());
    Ok(())
}
```

## Inspecting a Schema

A loaded schema is a `SchemaCollection` of schemes, enums and instances. This is useful for documentation or code generators. The types are in the module `model`:

```rust
use binscheme::model::{Body, Item};
use binscheme::parse_str;

/// Collects the names of all fields, also of those inside `if` blocks.
fn names<'a>(body: &'a Body, found: &mut Vec<&'a str>) {
    for item in &body.items {
        match item {
            Item::Field(field) => found.push(&field.name),
            Item::Conditional(chain) => {
                for branch in &chain.branches {
                    names(&branch.body, found);
                }
            }
            Item::Variable(_) | Item::Endian(_) => {}
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema = parse_str("scheme S { uint8_be flag; if (flag) { uint8_be extra; } }")?;
    let mut found = Vec::new();
    names(&schema.schemes["S"].body, &mut found);
    assert_eq!(found, ["flag", "extra"]);
    Ok(())
}
```

## Using Your Own Types

`Value` is not the only way to hold the data. Implement `codec::Builder` to read straight into your own types with `decode_with()` and the other methods that end in `_with`, and `codec::Source` to write from them with `encode_with()` and `encode_to_with()`. The Python package does this for Python objects, and the example [`json.rs`](https://github.com/kazakan/binscheme/blob/main/crates/binscheme/examples/json.rs) turns binary data into JSON.

## License

Licensed under the [Apache License 2.0](https://github.com/kazakan/binscheme/blob/main/LICENSE).
