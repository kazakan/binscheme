//! Loads changed schemas, and reads data with every scheme in them. The input is the schema,
//! a byte 0xFF, which is never in UTF-8, and the data.
#![no_main]

use std::sync::Arc;

use binscheme::{parse_str, Codec, Program};
use binscheme_fuzz::Random;
use libfuzzer_sys::{fuzz_mutator, fuzz_target, fuzzer_mutate};

fuzz_target!(|input: &[u8]| {
    let (source, data) = split(input);
    let Ok(source) = std::str::from_utf8(source) else {
        return;
    };
    let Ok(schema) = parse_str(source) else {
        return;
    };
    let program = Arc::new(Program::new(&schema));
    for scheme in schema.schemes.iter().take(8) {
        let codec = Codec::new(program.clone(), &scheme.name).expect("the scheme exists");
        let parameters = scheme.parameters.iter().zip(1..);
        let parameters: Vec<_> = parameters.map(|(name, i)| (name, i)).collect();
        let codec = codec.with_parameters(&parameters).expect("they exist");
        binscheme_fuzz::check(&codec, data);
    }
});

fn split(input: &[u8]) -> (&[u8], &[u8]) {
    let end = input.iter().position(|&byte| byte == 0xFF);
    end.map_or((input, &[]), |end| (&input[..end], &input[end + 1..]))
}

// Changing single bytes mostly gives schemas with a syntax error, so this also changes whole
// words and symbols.
fuzz_mutator!(|data: &mut [u8], size: usize, max_size: usize, seed: u32| {
    let mut random = Random::new(seed);
    let (source, rest) = split(&data[..size]);
    let Ok(source) = std::str::from_utf8(source) else {
        return fuzzer_mutate(data, size, max_size);
    };
    if random.below(3) == 0 {
        return fuzzer_mutate(data, size, max_size);
    }
    let mut tokens = tokens(source);
    for _ in 0..=random.below(3) {
        change(&mut tokens, &mut random);
    }
    let mut output = tokens.concat().into_bytes();
    output.push(0xFF);
    output.extend_from_slice(rest);
    output.truncate(max_size);
    data[..output.len()].copy_from_slice(&output);
    output.len()
});

/// Splits a schema into words, spaces and symbols.
fn tokens(source: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut rest = source;
    while let Some(first) = rest.chars().next() {
        let kind = |c: char| match c {
            c if c.is_ascii_alphanumeric() || c == '_' => 1,
            c if c.is_whitespace() => 2,
            _ => 0,
        };
        let end = match kind(first) {
            0 => first.len_utf8(),
            first => rest.find(|c| kind(c) != first).unwrap_or(rest.len()),
        };
        let (token, after) = rest.split_at(end);
        tokens.push(token);
        rest = after;
    }
    tokens
}

const WORDS: [&str; 64] = [
    "0",
    "1",
    "2",
    "7",
    "64",
    "65536",
    "0x7FFFFFFFFFFFFFFF",
    "uint8_be",
    "int8_be",
    "uint16_le",
    "uint24_be",
    "uint32_dyn",
    "int64_be",
    "uint64_le",
    "float32_be",
    "float64_le",
    "bit1",
    "bit7",
    "bit64",
    "uint32_leb128",
    "int64_zigzag",
    "string_utf8<until 0>",
    "string_utf16_le<...>",
    "array<uint8_be, ...>",
    "array<bit3, 5>",
    "sized<",
    "array<",
    ">",
    ",",
    "until (",
    "...",
    "at (0) ",
    "at (end() - 1) ",
    "const ",
    "let v = ",
    "endian = le;",
    "endian = be;",
    "if (",
    "else ",
    "{",
    "}",
    "(",
    ")",
    "remaining()",
    "end()",
    "index()",
    "number(",
    "[0]",
    "[index()]",
    "$",
    ".",
    " ? 1 : 0",
    "?",
    ":",
    "+",
    "-",
    "*",
    "/",
    "%",
    "<<",
    ">>",
    "&",
    "|",
    "==",
];

fn change<'a>(tokens: &mut Vec<&'a str>, random: &mut Random) {
    if tokens.is_empty() {
        tokens.push(WORDS[random.below(WORDS.len())]);
        return;
    }
    let at = random.below(tokens.len());
    let length = 1 + random.below(20);
    let end = tokens.len().min(at + length);
    let other = random.below(tokens.len());
    match random.below(7) {
        0 => tokens[at] = tokens[other],
        1 => tokens[at] = WORDS[random.below(WORDS.len())],
        2 => tokens.insert(at, WORDS[random.below(WORDS.len())]),
        3 => tokens.insert(at, tokens[other]),
        4 => drop(tokens.drain(at..end)),
        5 => {
            let copied = tokens[at..end].to_vec();
            tokens.splice(other..other, copied);
        }
        _ => tokens.swap(at, other),
    }
}
