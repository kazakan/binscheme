# binScheme Parser

A parser for the binScheme language.

This library provides a parser for `.binscheme` files, which define binary data layouts. It parses the schema definition into a collection of Python data structures.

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

## Documentation

- [Language specification](https://github.com/kazakan/binscheme/blob/main/docs/spec.md): the syntax and binary format of `.binscheme` files.
- [Python API](https://github.com/kazakan/binscheme/blob/main/docs/python-api.md): loading and navigating a schema from Python.

## Development

The parser is a Rust crate, `crates/binscheme-core`. `crates/binscheme-py` connects it to the Python package in `python/binscheme_parser` with [PyO3](https://pyo3.rs). Building from source needs a [Rust toolchain](https://rustup.rs).

```bash
cargo test -p binscheme-core
pip install . pytest
pytest
```
