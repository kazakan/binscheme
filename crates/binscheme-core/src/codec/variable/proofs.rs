//! Run by `cargo kani`. See `AGENTS.md`.

use super::*;

#[kani::proof_for_contract(fits)]
fn variable_range() {
    fits(kani::any());
}

#[kani::proof_for_contract(store)]
fn numbers_in_slots() {
    store(kani::any());
}
