//! Run by `cargo kani`. See `AGENTS.md`.

use super::*;

/// Whether no smaller number from `from` on has the bits.
pub fn is_smallest(found: Option<i128>, from: i128, mask: i128, bits: i128) -> bool {
    let other: i128 = kani::any();
    let fits = other >= from && other & mask == bits;
    !fits || found.is_some_and(|found| found <= other)
}

#[kani::proof_for_contract(with_bits)]
fn smallest_number_with_bits() {
    with_bits(kani::any(), kani::any(), kani::any());
}

#[kani::proof_for_contract(bits_up_to)]
fn all_bits_up_to() {
    bits_up_to(kani::any());
}
