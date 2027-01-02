# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `encode_to()` writes many packets into a file or a socket, one after another. It takes
  them from a generator or another iterable, so they do not have to fit in memory together.
  In Rust, `Codec::encode_to()` does this for an iterator and an `io::Write`, and
  `Codec::encode_to_with()` for your own types.
- Schemas of FLAC, SQLite and Java class files in `examples/formats`. The entries below are
  what they needed.
- Spec: numbers in streams of bits: `bit<$width>` and `sbit<$width>`, whose width is in the
  data, `unary` and Rice codes (`rice<$parameter>`).
- Spec: `packed scheme`, whose bit fields continue across its borders, its conditional
  blocks and the elements of an array instead of starting at a full byte.
- Spec: `previous(NAME, FIRST)` in a calculated variable is a value of the array element
  before, such as a total up to there.
- Spec: `count($ITEMS)` is the number of elements of an array.
- Spec: integers of variable length with the highest bits first: `uint32_vlq`, as in MIDI
  files, and `uint64_sqlite` and `int64_sqlite`.
- Spec: floats of 16 bits, `float16_be`, `float16_le` and `float16_dyn`.
- `SizedBitType`, `UnaryType` and `RiceType` in `binscheme_parser.data_structures`, and
  `Scheme.packed`.
- `max_gap_bytes` of `SchemaCollection.codec()`, in Rust `Limits::max_gap_bytes`, sets how
  many bytes that belong to no field can be written. Rust programs that list all fields of
  `Limits` have to add it, or `..Limits::default()`.
- Spec: when writing, fields that a calculated variable is calculated from can be left out.
  They are computed from the variable, or from the size of the data that uses it. With
  `let length = len < 126 ? len : len == 126 ? len16 : len64;`, `length = 300` or 300 bytes
  of data are enough to write `len = 126` and `len16 = 300`. Of several forms, the shortest
  one is written.

### Changed

- Spec: `unary`, `float16` and the other types above are built in, so a scheme or an enum
  can no longer have one of these names.
- The Rust enums `Type`, `VarintEncoding` and `Operand` have new variants, and `Scheme` has
  the new field `packed`.
- Spec: the gaps before fields at offsets (`at`) can take 16 MiB in total when writing,
  unless the caller sets another limit.
- An error for a size that does not fit says when missing fields could not be computed.

### Fixed

- `encode()` no longer takes several GB of memory for a small value with a very large
  offset. It reports an error.

## [0.2.0] - 2027-01-02

The `Spec:` entries change the language. They work in every function that reads or writes
data, from Python and from Rust.

### Added

- `view()` finds the fields of a packet and converts each one only when it is read.
- `decode_many()` reads packets that follow each other into a list.
- `decode_columns()` reads some fields of packets that follow each other, such as
  `sequence_id` or `position.x`, into one list per field.
- `Codec::view()`, `Codec::decode_many()` and `Codec::decode_columns()`, the same for
  Rust programs.
- The Rust crate `binscheme` on [crates.io](https://crates.io/crates/binscheme), with a guide
  and an example that turns binary data into JSON.
- Spec: integers of variable length, such as `uint32_leb128` and `int64_zigzag`, as in
  Protocol Buffers, DWARF and WebAssembly.
- Spec: integers of 24 bits, such as `uint24_be`, and bit fields of up to 64 bits
  (`bit64`).
- Spec: types ending in `_dyn`, such as `uint32_dyn`, use the byte order that
  `endian = le;` or `endian = be;` sets while the data is read.
- Spec: calculations in sizes and conditions, such as `array<uint8_be, $length - 8>` and
  `if (flags & 0x80)`, with `+ - * / %`, `& | ^ << >>` and parentheses. Omitted size
  fields are still computed where the calculation can be undone. `flags & 4 == 4` means
  `(flags & 4) == 4`, as in Python and Rust but not in C.
- Spec: hexadecimal integers, such as `0xFF`.
- Spec: `...` as a size takes the rest of the data.
- Spec: `sized<Body, $length>` limits a field to a number of bytes.
- Spec: `array<Chunk, until (type == 0)>` repeats until a condition is true, and
  `string_utf8<until 0>` ends at a zero byte.
- Spec: `const` fields, such as `const uint16_be magic = 0xCAFE;`, which are written
  by themselves and checked when read.
- Spec: `at ($offset) Header header;` reads a field at a position. The limit
  `max_overlap` of `SchemaCollection.codec()`, in Rust `Limits::max_overlap`, is for data
  that is read more than once this way.
- Spec: parameters, such as `scheme Body(type) { ... }`, used as `Body($type)`. When such
  a scheme is read on its own, `SchemaCollection.codec()`, in Rust
  `Codec::with_parameters()`, takes their values.
- Spec: `remaining()` is the number of bytes up to the end of the data or region, and
  `end()` the offset of this end, as in `array<uint8_be, remaining() - 8>`,
  `if (remaining() > 0)` and `at (end() - 1)`.
- Spec: `$sizes[0]` and `$entries[$i].size` refer to an element of an array. With
  `index()`, each element of an array can use an element of another one:
  `array<Part($sizes[index()]), $count>`.
- Spec: calculated variables, such as `let length = len == 126 ? len16 : len;`. They take
  no bytes, and what comes after them can use them like a field. They are in the result of
  reading, unless their name starts with `_`. When writing, a given value must be the
  calculated one.
- Spec: `a ? b : c` in conditions and calculated variables.
- Spec: `number(size_text, 8)` is the number that a text stands for, as in TAR files.
- `examples/formats` has schemas of 26 real formats, such as PNG, MP4, ZIP, ELF, Ethernet,
  DNS, TLS, CBOR and Protocol Buffers. The tests read samples of them and write them back.
- The Python model has calculated variables apart from the fields of the data, as
  `Variable` in `body`, `variables` and `iter_variables()`. `Choice` stands for `? :`.
- The Python model describes the new syntax with `VarintType`, `SizedType`, `Rest`,
  `Until`, `UntilZero`, `ElementReference`, `FunctionCall`, `EndianStatement`,
  `Field.constant`, `Field.offset`, `Scheme.parameters` and `SchemeType.arguments`.

### Changed

- The license is Apache-2.0 instead of MIT. Version 0.1.0 and earlier stay under MIT.
- Spec: a scheme or enum of your own that has the same name as one of the new types above,
  such as `scheme bit13 { ... }`, no longer loads. Give it another name.
- Spec: an enum can no longer have the name `let`.
- Spec: bit fields that follow each other may cross byte boundaries, as elements of
  bit arrays already did. A schema such as `bit5 a; bit4 b;` used to be rejected.
- Rust: the crate `binscheme-core` is now called `binscheme`, and `binscheme_core` in paths
  is `binscheme`. It needs Rust 1.88 or newer.
- `encode()` writes arrays of integers and floats about twice as fast.
- Rust: `binscheme::model` has new variants and fields for the new syntax, and
  `Enum::base_type` is a `BaseType`. Programs that use them need an update.
- Rust: implementations of `binscheme::codec::Source` need a method `list_len()`.
- The low-level functions of the codec have contracts, which Kani proves for every
  change. They are not part of the built package.
- Spec: schemes and array elements that take no bytes are also limited in total, to
  `max_empty_elements` and 8 more for each byte of the input.
- An expression can have 500 operators instead of 1000.

### Fixed

- One byte of input could take up several GB of memory, if the schema had arrays of
  elements without bytes inside each other.
- Loading a schema with a very long expression could overflow the stack.
- `encode()` could take forever to compute an omitted size field, if the size was a deeply
  nested calculation such as `(($n % 3 + 1) + 1) + 1`, with dozens of levels.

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

[Unreleased]: https://github.com/kazakan/binscheme/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/kazakan/binscheme/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/kazakan/binscheme/compare/ab3e1ba...v0.1.0
[0.0.1]: https://pypi.org/project/binscheme-parser/0.0.1/
