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

## Rust core

`crates/binscheme-core` is the Rust implementation that will replace the Python parser. It loads and checks schemas; serialization and the Python binding are not there yet. Run its tests with `cargo test`.
