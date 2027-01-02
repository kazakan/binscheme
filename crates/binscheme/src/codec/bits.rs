//! Numbers in streams of bits whose length depends on the number itself.

/// How many 0 bits there are from the bit `start` of the first byte up to the next 1.
/// `None` if there is no 1.
#[cfg_attr(kani, kani::requires(start < 8))]
#[cfg_attr(kani, kani::ensures(|count| proofs::every(count.unwrap_or(bytes.len() as u64 * 8) as usize, |i| {
    let position = usize::from(start) + i;
    position >= bytes.len() * 8 || proofs::bit(bytes, position) == 0
})))]
#[cfg_attr(kani, kani::ensures(|count| count.map_or(true, |count| {
    let position = usize::from(start) + count as usize;
    position < bytes.len() * 8 && proofs::bit(bytes, position) == 1
})))]
#[inline]
pub fn zeros(bytes: &[u8], start: u8) -> Option<u64> {
    let (first, rest) = bytes.split_first()?;
    let first = first << start;
    if first != 0 {
        return Some(u64::from(first.leading_zeros()));
    }
    let full = rest.iter().position(|&byte| byte != 0)?;
    Some(u64::from(8 - start) + full as u64 * 8 + u64::from(rest[full].leading_zeros()))
}

/// The number that a Rice code stands for, from its unary part and the `size` bits after
/// it. `None` if it does not fit.
#[cfg_attr(kani, kani::requires(size < 64 && low >> size == 0))]
#[cfg_attr(kani, kani::ensures(|value| value.is_some() == (u128::from(high) << size <= u128::from(u64::MAX))))]
#[cfg_attr(kani, kani::ensures(|value| value.map_or(true, |value| split_rice(value, size) == (high, low))))]
#[inline]
pub fn join_rice(high: u64, low: u64, size: u8) -> Option<i64> {
    if high > u64::MAX >> size {
        return None;
    }
    let number = high << size | low;
    // 0, 1, 2, 3 and so on stand for 0, -1, 1, -2.
    Some((number >> 1) as i64 ^ -((number & 1) as i64))
}

/// The opposite of [`join_rice`].
#[cfg_attr(kani, kani::requires(size < 64))]
#[cfg_attr(kani, kani::ensures(|(_, low)| low >> size == 0))]
#[inline]
pub fn split_rice(value: i64, size: u8) -> (u64, u64) {
    let number = (value << 1 ^ value >> 63) as u64;
    (number >> size, number & ((1 << size) - 1))
}

#[cfg(kani)]
mod proofs {
    //! Run by `cargo kani`. See `AGENTS.md`.

    pub use super::super::decode::proofs::{bit, every};
    use super::*;

    #[kani::proof_for_contract(zeros)]
    #[kani::unwind(6)]
    fn count_zeros() {
        let data: [u8; 4] = kani::any();
        zeros(kani::slice::any_slice_of_array(&data), kani::any());
    }

    #[kani::proof_for_contract(join_rice)]
    fn read_rice() {
        join_rice(kani::any(), kani::any(), kani::any());
    }

    #[kani::proof_for_contract(split_rice)]
    fn write_rice() {
        split_rice(kani::any(), kani::any());
    }

    #[kani::proof]
    fn every_number_has_a_rice_code() {
        let (value, size): (i64, u8) = kani::any();
        kani::assume(size < 64);
        let (high, low) = split_rice(value, size);
        assert!(join_rice(high, low, size) == Some(value));
    }
}
