//! Run by `cargo kani`. See `AGENTS.md`.

#[allow(unused_imports)] // `no_text` is only named in attributes.
use super::super::decode::proofs::{no_text, program};
use super::super::decode::{bits_at, sign_extend, unsigned};
use super::super::value::Values;
use super::*;

impl<S> Encoder<'_, S> {
    /// What is always true for an encoder.
    pub fn is_valid(&self) -> bool {
        self.used_bits < 8
            && (self.used_bits == 0 || self.output.last().is_some_and(|b| b << self.used_bits == 0))
            && self.endian != Some(Endian::Dynamic)
    }

    /// How many bits are written, without the unused ones in the last byte.
    pub fn written_bits(&self) -> usize {
        self.output.len() * 8 - usize::from((8 - self.used_bits) % 8)
    }
}

/// An encoder that has written one byte, and has enough memory for more.
fn encoder<'a>(program: &'a Program, source: &'a Values<'a>) -> Encoder<'a, Values<'a>> {
    let mut output = Vec::with_capacity(16);
    output.push(kani::any());
    let encoder = Encoder {
        program,
        limits: Limits::default(),
        stack: StackGuard::new(),
        source,
        output,
        used_bits: kani::any(),
        endian: kani::any(),
        slots: Vec::new(),
        states: Vec::new(),
        arrays: Arrays::default(),
        regions: Vec::new(),
        placed: Vec::new(),
        checks: Vec::new(),
        origin: Expr::Constant(0),
        open: false,
        gaps: 0,
        trying: false,
        guessed: false,
    };
    kani::assume(encoder.is_valid());
    encoder
}

#[kani::proof_for_contract(check_range)]
#[kani::stub(std::fmt::format, no_text)]
fn ranges() {
    let _ = check_range::<CodecError>(kani::any(), kani::any(), kani::any());
}

#[kani::proof_for_contract(place_before)]
fn places_before_the_end() {
    place_before(kani::any(), kani::any(), kani::any());
}

#[kani::proof_for_contract(Limits::add_gap)]
fn add_gap() {
    let limits = Limits {
        max_gap_bytes: kani::any(),
        ..Limits::default()
    };
    limits.add_gap(kani::any(), kani::any());
}

#[kani::proof_for_contract(narrow)]
#[kani::stub(std::fmt::format, no_text)]
fn floats() {
    let _ = narrow::<CodecError>(kani::any());
}

/// What is written at any bit can be read back. More than 16 bits take too long here; the
/// tests in `tests/codec.rs` cover them.
fn check_bits(min: u8, max: u8) {
    let (program, source) = (program(), Values(program()));
    let mut encoder = encoder(program, &source);
    let (value, bits): (u64, u8) = kani::any();
    kani::assume(min <= bits && bits <= max && (bits == 64 || value >> bits == 0));
    let (start, before) = (encoder.written_bits(), encoder.output[0]);
    let result = encoder.bits(value.into(), bits);
    assert!(result.is_ok() && encoder.is_valid());
    assert!(encoder.written_bits() == start + usize::from(bits));
    assert!(bits_at(&encoder.output, start as u64, bits) == value);
    // The bits before stay.
    assert!(start == 0 || encoder.output[0] >> (8 - start) == before >> (8 - start));
    std::mem::forget((encoder, result));
}

#[kani::proof]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(5)]
fn up_to_16_bits_both_ways() {
    check_bits(1, 16);
}

/// The 0 bits of a unary number go where the bits before them end.
#[kani::proof]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(5)]
fn zeros_both_ways() {
    let (program, source) = (program(), Values(program()));
    let mut encoder = encoder(program, &source);
    let count: u64 = kani::any();
    kani::assume(count <= 24);
    let (start, before) = (encoder.written_bits(), encoder.output[0]);
    let result = encoder.zeros(count);
    assert!(result.is_ok() && encoder.is_valid());
    assert!(encoder.written_bits() == start + count as usize);
    assert!(encoder.output[0] == before);
    assert!(encoder.output[1..].iter().all(|&byte| byte == 0));
    std::mem::forget((encoder, result));
}

/// Integers of any type and both byte orders can be read back.
fn check_integers(bits: u8) {
    let (program, source) = (program(), Values(program()));
    let mut encoder = encoder(program, &source);
    let value: i128 = kani::any();
    let ty = IntegerType {
        bits,
        signed: kani::any(),
        endian: kani::any(),
    };
    let result = encoder.integer(value, ty);
    let in_range = ty.min() <= value && value <= ty.max();
    let endian = match ty.endian {
        Endian::Dynamic => encoder.endian,
        endian => Some(endian),
    };
    match endian {
        Some(endian) => {
            assert!(result.is_ok() == in_range);
            if in_range {
                assert!(encoder.output.len() == 1 + usize::from(ty.bits / 8));
                let raw = unsigned(&encoder.output[1..], endian);
                let read = if ty.signed {
                    sign_extend(raw, ty.bits).into()
                } else {
                    i128::from(raw)
                };
                assert!(read == value);
            }
        }
        None => assert!(result.is_err()),
    }
    std::mem::forget((encoder, result));
}

#[kani::proof]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(10)]
fn integers_with_8_bits() {
    check_integers(8);
}

#[kani::proof]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(10)]
fn integers_with_16_bits() {
    check_integers(16);
}

#[kani::proof]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(10)]
fn integers_with_24_bits() {
    check_integers(24);
}

#[kani::proof]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(10)]
fn integers_with_32_bits() {
    check_integers(32);
}

#[kani::proof]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(10)]
fn integers_with_64_bits() {
    check_integers(64);
}
