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

When you only need some of the fields, these are faster than decoding everything:

```python
codec.view(data)['text']  # 'hello'
codec.decode_columns(data + data, ['id'])  # {'id': [1, 1]}, from packets that follow each other
```

## Documentation

- [Language specification](https://github.com/kazakan/binscheme/blob/main/docs/spec.md): the syntax and binary format of `.binscheme` files.
- [Python API](https://github.com/kazakan/binscheme/blob/main/docs/python-api.md): loading a schema, and reading and writing binary data from Python.
- [Examples](https://github.com/kazakan/binscheme/tree/main/examples/formats): schemas of 26 formats, such as PNG, ZIP, Ethernet, TLS and Protocol Buffers, which the tests check with sample data.
- [Rust API](https://github.com/kazakan/binscheme/blob/main/crates/binscheme/README.md): using the core, the crate `binscheme`, in a Rust program without Python.

## Development

The parser and the codec are a Rust crate, `crates/binscheme`. `crates/binscheme-py` connects it to the Python package in `python/binscheme_parser` with [PyO3](https://pyo3.rs). Building from source needs a [Rust toolchain](https://rustup.rs).

```bash
cargo test -p binscheme
pip install . pytest
pytest
```

Some functions have contracts that [Kani](https://model-checking.github.io/kani/) proves. [AGENTS.md](https://github.com/kazakan/binscheme/blob/main/AGENTS.md) explains how to run it, and the rules for changing the code.

## License

Copyright 2025 JunHyung Do

Licensed under the [Apache License 2.0](https://github.com/kazakan/binscheme/blob/main/LICENSE). Version 0.1.0 and earlier were released under the MIT License.
