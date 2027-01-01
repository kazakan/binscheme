# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `view()` finds the fields of a packet and converts each one only when it is read.
- `decode_many()` reads packets that follow each other into a list.
- `decode_columns()` reads some fields of packets that follow each other, such as
  `sequence_id` or `position.x`, into one list per field.
- `Codec::view()`, `Codec::decode_many()` and `Codec::decode_columns()`, the same for
  Rust programs.
- Everything in the `Spec:` entries below works in `decode()`, `encode()`, `view()`,
  `decode_many()` and `decode_columns()`, from Python and from Rust.
- `SchemaCollection.codec()` takes values for the parameters of a scheme, and the limit
  `max_overlap` for data that is read more than once through offsets. In Rust these are
  `Codec::with_parameters()` and `Limits::max_overlap`.
- `Rest`, `Until`, `UntilZero`, `SizedType` and `EndianStatement` in the Python model,
  with `Field.constant`, `Field.offset`, `Scheme.parameters` and `SchemeType.arguments`.
- Spec: calculated sizes, such as `array<uint8_be, $length - 8>`, with `+ - * / %` and
  parentheses. Conditions can calculate too. Omitted size fields are still computed.
- Spec: `...` as a size takes the rest of the data.
- Spec: `sized<Body, $length>` limits a field to a number of bytes.
- Spec: `const` fields, such as `const uint16_be magic = 0xCAFE;`, which are written
  by themselves and checked when read.
- Spec: hexadecimal integers, such as `0xFF`.
- Spec: `array<Chunk, until (type == 0)>` repeats until a condition is true, and
  `string_utf8<until 0>` ends at a zero byte.
- Spec: bit fields of up to 64 bits (`bit64`), and `uint24` and `int24`.
- Spec: types ending in `_dyn`, such as `uint32_dyn`, use the byte order that
  `endian = le;` or `endian = be;` sets while the data is read.
- Spec: `at ($offset) Header header;` reads a field at a position.
- Spec: integers of variable length, such as `uint32_leb128` and `int64_zigzag`, as in
  Protocol Buffers, DWARF and WebAssembly. In Python their type is `VarintType`.
- Spec: the bit operators `&`, `|`, `^`, `<<` and `>>` in sizes and conditions, such as
  `array<uint8_be, $header & 0x0FFF>` and `if (flags & 0x80)`. Next to a comparison,
  `&`, `|` and `^` need parentheses, because languages disagree on what comes first.
- Spec: parameters, such as `scheme Body(type) { ... }`, used as `Body($type)`.

### Changed

- `encode()` writes arrays of integers and floats about twice as fast.
- `binscheme_core::codec::Source` needs a method `list_len()`.
- The low-level functions of the codec have contracts, which Kani proves for every
  change. They are not part of the built package.
- Spec: bit fields that follow each other may cross byte boundaries, as elements of
  bit arrays already did. A schema such as `bit5 a; bit4 b;` is no longer rejected.
- Spec: the new built-in types, such as `bit13`, `uint24_be`, `uint32_dyn` and
  `uint32_leb128`, can no longer be used as names of schemes and enums.
- `binscheme_core::model` has new variants and fields for the additions above, so
  exhaustive matches in Rust programs need an update.

## [0.1.0] - 2027-01-01

The `Spec:` entries change the language specification (`docs/spec.md`), which the
parser and the codec implement.

### Added

- `binscheme-core`, a Rust crate that loads `.binscheme` files and their imports into
  the ordered schema model of the spec and checks the schema rules. Errors carry the
  file, line and column.
- `SchemaCollection.codec()` returns a codec that turns dictionaries into binary data
  (`encode()`) and back (`decode()`, and `decode_prefix()` for packets that follow each
  other). `max_depth` and `max_empty_elements` set its limits.
- `CodecError` with the `message`, the `path` of the field and the `offset` in the input.
- `EnumValue`, the `int` that an enum member decodes to.
- `binscheme_core::Codec`, the same codec for Rust programs.
- Type hints for the whole Python package (`py.typed`).
- `loads()` parses a schema from a string.
- `import` loads the imported files; it was ignored before.
- `SchemaError` with `message`, `file`, `line` and `column`, instead of Lark exceptions.
- Invalid schemas are rejected: unknown types and references, duplicate names, values
  out of range, bit fields that cross a byte boundary, endless recursion and a stray
  `else`.
- `iter_fields()` visits every field of a scheme in declaration order.
- `EnumType`, `Expression`, `Conditional` and `FloatType.endian` in the Python model.
- Spec: `//` and `/* */` comments; the `;` after a `scheme` or `enum` is optional.
- Spec: `float32_be`, `float32_le`, `float64_be` and `float64_le`. `float32` and
  `float64` without a suffix are big endian.
- Spec: import rules for relative paths, the shared namespace, name conflicts and
  circular imports.
- Spec: padding of bit fields and fixed-size strings.
- Spec: size fields are computed when omitted and checked when given; `$header.length`
  refers to a field of a nested scheme.
- Spec: enum values that match no member are kept as integers.
- Spec: precedence of condition operators and which `if` an `else` belongs to.
- Spec: arrays of bit types, such as `array<bit3, 4>`. They are packed like
  consecutive bit fields, but an element may cross a byte boundary.
- Spec: a condition can be a single value: `if (flag)` means `if (flag != 0)`.
- Spec: integers in conditions are compared by mathematical value.
- Spec: which recursive schemes are allowed, and limits on nesting depth and on
  arrays whose elements can be empty. The caller can raise or lower both limits.

### Changed

- The Python package is a PyO3 binding of `binscheme-core`. It no longer depends on Lark
  and needs Python 3.10 or newer.
- **Breaking:** `Scheme.body` and `ConditionalBlock.body` hold fields and conditionals in
  order and replace `conditional_blocks`. A condition is an `Expression`, not a tuple.
- `grammar_checker.py` also checks the schema rules and exits with 1 on failure.
- The specification moved from `Prd/prd.md` to `docs/spec.md`, and its Python part to
  `docs/python-api.md`. The README links to both.
- Spec: the schema model is language-neutral and keeps declaration order in `body`.
  `Conditional` entries in `body` replace `Scheme.conditional_blocks`.
- Spec: a derived instance names its scheme: `Player p2 = p1 { ... };`.

### Fixed

- The installed package failed on `load()` because the grammar file was missing.
- Nested `if` blocks were dropped.
- `&&` did not bind tighter than `||`.
- Default values were Lark tokens instead of numbers, and `true` became `None`.
- In instances, a nested value with one field became a tuple, `true` an empty
  dictionary, and a derived instance an unprocessed tree.
- Negative numbers, and enum members and floats in instances, were syntax errors.
- Field paths such as `h.n` were treated as enum members in conditions and rejected in
  sizes.
- Schema files are always read as UTF-8.

## [0.0.1] - 2025-09-28

### Added

- `binscheme_parser.load()` parses a `.binscheme` file into a `SchemaCollection` of
  schemes, enums and instances.
- `grammar_checker.py` checks the grammar of a `.binscheme` file.
- Specification of the `.binscheme` language.

[Unreleased]: https://github.com/kazakan/binscheme/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/kazakan/binscheme/compare/ab3e1ba...v0.1.0
[0.0.1]: https://pypi.org/project/binscheme-parser/0.0.1/
