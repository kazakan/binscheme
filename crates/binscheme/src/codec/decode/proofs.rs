//! Run by `cargo kani`. See `AGENTS.md`.

use super::super::check_end;
use super::super::value::Values;
use super::*;

/// `format!` takes Kani very long, and the text of an error does not matter here.
pub fn no_text(_: std::fmt::Arguments<'_>) -> String {
    String::new()
}

/// Whether something is true for every number below `count`.
pub fn every(count: usize, check: impl Fn(usize) -> bool) -> bool {
    let index = kani::any();
    index >= count || check(index)
}

/// One bit, counted from the highest bit of the first byte.
pub fn bit(bytes: &[u8], position: usize) -> u64 {
    u64::from(bytes[position / 8] >> (7 - position % 8) & 1)
}

impl<B> Decoder<'_, B> {
    /// What is always true for a decoder.
    pub fn is_valid(&self) -> bool {
        let Region { start, end, .. } = self.region;
        start <= self.position
            && self.position <= end
            && end <= self.data.len()
            && self.used_bits < 8
            && (self.used_bits == 0 || start < self.position)
            && self.place.endian != Some(Endian::Dynamic)
    }
}

impl<B: Builder> Decoder<'_, B> {
    pub fn left_bits(&self) -> u128 {
        u128::from(self.left()) * 8 + u128::from(self.unread_bits())
    }
}

const SIZE: usize = 10;

/// Without freeing the memory, which takes Kani long.
pub fn program() -> &'static Program {
    Box::leak(Box::new(Program::empty()))
}

/// A decoder at any place in any data.
fn decoder() -> Decoder<'static, Values<'static>> {
    let data = Box::leak(Box::new(kani::any::<[u8; SIZE]>()));
    let builder = Box::leak(Box::new(Values(program())));
    let mut decoder = Decoder::new(program(), Limits::default(), data, builder);
    decoder.place = Place {
        position: kani::any(),
        used_bits: kani::any(),
        endian: kani::any(),
        region: Region {
            start: kani::any(),
            end: kani::any(),
            last: kani::any(),
        },
        overlap: kani::any(),
        empty: kani::any(),
    };
    kani::assume(decoder.is_valid());
    decoder
}

#[kani::proof_for_contract(unsigned)]
#[kani::unwind(10)]
fn read_bytes() {
    let data: [u8; 8] = kani::any();
    unsigned(kani::slice::any_slice_of_array(&data), kani::any());
}

#[kani::proof_for_contract(bits_at)]
#[kani::unwind(12)]
fn read_bits() {
    let data: [u8; SIZE] = kani::any();
    bits_at(
        kani::slice::any_slice_of_array(&data),
        kani::any(),
        kani::any(),
    );
}

#[kani::proof_for_contract(sign_extend)]
fn signs() {
    sign_extend(kani::any(), kani::any());
}

/// Runs something with a decoder, without freeing its memory afterwards.
fn with_decoder(run: impl FnOnce(&mut Decoder<'_, Values<'static>>)) {
    let mut decoder = decoder();
    run(&mut decoder);
    std::mem::forget(decoder);
}

#[kani::proof_for_contract(Decoder::take)]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(3)]
fn take() {
    with_decoder(|decoder| std::mem::forget(decoder.take(kani::any())));
}

#[kani::proof_for_contract(Decoder::count_empty)]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(3)]
fn count_empty() {
    with_decoder(|decoder| std::mem::forget(decoder.count_empty()));
}

#[kani::proof_for_contract(Limits::max_empty)]
fn max_empty() {
    let limits = Limits {
        max_empty_elements: kani::any(),
        ..Limits::default()
    };
    limits.max_empty(kani::any());
}

#[kani::proof_for_contract(Decoder::take_bits)]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(3)]
fn take_bits() {
    with_decoder(|decoder| std::mem::forget(decoder.take_bits(kani::any())));
}

#[kani::proof_for_contract(Decoder::take_zeros)]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(12)]
fn take_zeros() {
    with_decoder(|decoder| std::mem::forget(decoder.take_zeros()));
}

#[kani::proof_for_contract(Decoder::start_region)]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(3)]
fn start_region() {
    let size = SizePlan::Fixed(kani::any());
    with_decoder(|decoder| std::mem::forget(decoder.start_region(&size, 0)));
}

#[kani::proof_for_contract(Decoder::left)]
#[kani::unwind(3)]
fn left() {
    with_decoder(|decoder| {
        decoder.left();
    });
}

#[kani::proof_for_contract(<Place as Extent>::remaining)]
#[kani::unwind(3)]
fn remaining() {
    with_decoder(|decoder| {
        decoder.place.remaining();
    });
}

#[kani::proof_for_contract(<Place as Extent>::end)]
#[kani::unwind(3)]
fn region_end() {
    with_decoder(|decoder| {
        decoder.place.end();
    });
}

#[kani::proof_for_contract(Decoder::unread_bits)]
#[kani::unwind(3)]
fn unread_bits() {
    with_decoder(|decoder| {
        decoder.unread_bits();
    });
}

/// Any integer type at any place: it takes its size, and its value is in range.
#[kani::proof]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(10)]
fn integers() {
    with_decoder(|decoder| {
        let ty: IntegerType = kani::any();
        let left = decoder.left();
        let result = decoder.integer(ty);
        assert!(decoder.is_valid());
        if let Ok(value) = result {
            assert!(ty.min() <= value && value <= ty.max());
            assert!(left - decoder.left() == u64::from(ty.bits / 8));
        }
        std::mem::forget(result);
    });
}

#[kani::proof_for_contract(Decoder::varint)]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(12)]
fn varints() {
    with_decoder(|decoder| std::mem::forget(decoder.varint(kani::any())));
}

/// Reads any text at any place: it stays in the region.
fn check_text(encoding: Encoding, size: SizePlan) {
    with_decoder(|decoder| {
        let left = decoder.left();
        let result = decoder.string_bytes(encoding, &size, 0);
        assert!(decoder.is_valid());
        if let Ok(bytes) = &result {
            assert!(bytes.len() as u64 <= left - decoder.left());
        }
        std::mem::forget(result);
    });
}

#[kani::proof]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(12)]
fn text_with_a_size() {
    check_text(kani::any(), SizePlan::Fixed(kani::any()));
}

#[kani::proof]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(12)]
fn text_until_zero() {
    check_text(kani::any(), SizePlan::UntilZero);
}

#[kani::proof_for_contract(check_end)]
#[kani::stub(std::fmt::format, no_text)]
#[kani::unwind(3)]
fn end() {
    std::mem::forget(check_end(&[0; SIZE], kani::any()));
}
