# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

The `Spec:` entries change the language specification (`docs/spec.md`) only.
The Python parser does not implement them yet.

### Added

- `binscheme-core`, a Rust crate that loads `.binscheme` files and their imports into
  the ordered schema model of the spec and checks the schema rules. Errors carry the
  file, line and column. The Python package does not use it yet.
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
- Spec: integers in conditions are compared by mathematical value.
- Spec: which recursive schemes are allowed, and limits on nesting depth and on
  arrays whose elements can be empty. The caller can raise or lower both limits.

### Changed

- The specification moved from `Prd/prd.md` to `docs/spec.md`, and its Python part to
  `docs/python-api.md`. The README links to both.
- Spec: the schema model is language-neutral and keeps declaration order in `body`.
  `Conditional` entries in `body` replace `Scheme.conditional_blocks`.
- Spec: a derived instance names its scheme: `Player p2 = p1 { ... };`.

## [0.0.1] - 2025-09-28

### Added

- `binscheme_parser.load()` parses a `.binscheme` file into a `SchemaCollection` of
  schemes, enums and instances.
- `grammar_checker.py` checks the grammar of a `.binscheme` file.
- Specification of the `.binscheme` language.

[Unreleased]: https://github.com/kazakan/binscheme/compare/ab3e1ba...HEAD
[0.0.1]: https://pypi.org/project/binscheme-parser/0.0.1/
