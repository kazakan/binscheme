//! Run by `cargo kani`. See `AGENTS.md`.

use super::*;

/// One more than the longest number, to have data after it.
const SIZE: usize = MAX_BYTES + 1;

#[kani::proof_for_contract(read)]
#[kani::unwind(12)]
fn read_varints() {
    let data: [u8; SIZE] = kani::any();
    let _ = read(kani::slice::any_slice_of_array(&data), kani::any());
}

/// Every number can be read back.
#[kani::proof_for_contract(write)]
#[kani::unwind(12)]
fn write_varints() {
    write(kani::any(), kani::any());
}

/// No form of a number is shorter than the one that is written.
#[kani::proof]
#[kani::unwind(12)]
fn written_varints_are_the_shortest() {
    let data: [u8; MAX_BYTES] = kani::any();
    let ty = kani::any();
    if let Ok((value, size)) = read(&data, ty) {
        let (bytes, shortest) = write(value, ty);
        assert!(shortest <= size);
        // There is only one form of each size.
        let index: usize = kani::any();
        assert!(shortest < size || index >= size || bytes[index] == data[index]);
    }
}
