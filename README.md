# binScheme Parser

A parser and codec for the binScheme language.

This library loads `.binscheme` files, which define binary data layouts. It reads and writes binary data in these layouts, and gives access to the schema definition as Python data structures.

## Installation

```bash
pip install binscheme-parser
```

## Usage

To parse a `.binscheme` file, use the `load` function from the `binscheme_parser` module:

```python
from binscheme_parser import load

schema_collection = load('path/to/your/schema.binscheme')

# You can now access the parsed schemes, enums, and instances
print(schema_collection.schemes)
print(schema_collection.enums)
```

To read and write binary data, get a codec for a scheme:

```python
from binscheme_parser import loads

schema = loads('scheme Message { uint16_be id; uint8_be size; string_utf8<$size> text; }')
codec = schema.codec('Message')

data = codec.encode({'id': 1, 'text': 'hello'})  # b'\x00\x01\x05hello'
codec.decode(data)  # {'id': 1, 'size': 5, 'text': 'hello'}
```

## Documentation

- [Language specification](https://github.com/kazakan/binscheme/blob/main/docs/spec.md): the syntax and binary format of `.binscheme` files.
- [Python API](https://github.com/kazakan/binscheme/blob/main/docs/python-api.md): loading a schema, and reading and writing binary data from Python.

## Development

The parser and the codec are a Rust crate, `crates/binscheme-core`. `crates/binscheme-py` connects it to the Python package in `python/binscheme_parser` with [PyO3](https://pyo3.rs). Building from source needs a [Rust toolchain](https://rustup.rs).

```bash
cargo test -p binscheme-core
pip install . pytest
pytest
```
