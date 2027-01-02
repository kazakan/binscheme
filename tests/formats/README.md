# Samples of real formats

Each file has samples for the schema with the same name in [`examples/formats`](../../examples/formats). `tests/test_formats.py` and `crates/binscheme/tests/formats.rs` read them, compare the values and check that writing gives the same bytes.

```
# A comment, such as the program that made the samples.
scheme Png

[title of the first sample]
89 50 4e 47 0d 0a 1a 0a 00*16

chunks = 4 elements
chunks[0].type = ChunkType.HEADER
chunks[0].body.width = 3
```

- The data is hexadecimal. `00*16` is 16 zero bytes.
- The values come from what the sample was made of or from another program, never from binscheme.
- A value is an integer, a float (`1.5`), a text (`"abc"`), bytes (`hex 01 02`), an enum member, `{}` for a scheme without fields, or the length of a list or of bytes (`4 elements`).

To add a format, add the schema and a file with at least one sample. Only use data that you made yourself, and keep it small.
