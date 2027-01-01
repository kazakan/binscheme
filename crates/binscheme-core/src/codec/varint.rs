//! Integers that take more bytes the further they are from 0.

use crate::model::{VarintEncoding, VarintType};

/// The longest number has 64 bits, in groups of 7.
pub const MAX_BYTES: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Problem {
    /// The bytes end before the number does.
    Unfinished,
    /// The number takes more bytes than any number of its type needs.
    TooLong,
    /// This value does not fit the type.
    OutOfRange(i128),
}

/// Reads the number at the start of `bytes`. Returns how many bytes it takes, too.
#[cfg_attr(kani, kani::requires(ty.is_valid()))]
#[cfg_attr(kani, kani::ensures(|result| result.map_or(true, |(value, size)| {
    ty.min() <= value && value <= ty.max() && 1 <= size && size <= bytes.len() && size <= ty.max_bytes()
})))]
#[cfg_attr(kani, kani::ensures(|result| *result != Err(Problem::Unfinished) || bytes.len() < ty.max_bytes()))]
#[inline]
pub fn read(bytes: &[u8], ty: VarintType) -> Result<(i128, usize), Problem> {
    let max_bytes = ty.max_bytes();
    let mut raw = 0_u128;
    for (index, byte) in bytes.iter().take(max_bytes).enumerate() {
        raw |= u128::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 != 0 {
            continue;
        }
        let size = index + 1;
        let value = match ty.encoding {
            VarintEncoding::ZigZag => (raw >> 1) as i128 ^ -((raw & 1) as i128),
            VarintEncoding::Leb128 if ty.signed => {
                let unused = 128 - 7 * size;
                (raw << unused) as i128 >> unused
            }
            VarintEncoding::Leb128 => raw as i128,
        };
        if value < ty.min() || value > ty.max() {
            return Err(Problem::OutOfRange(value));
        }
        return Ok((value, size));
    }
    Err(if bytes.len() < max_bytes {
        Problem::Unfinished
    } else {
        Problem::TooLong
    })
}

/// The shortest form of a number, which is the first part of the returned bytes.
#[cfg_attr(kani, kani::requires(ty.is_valid() && ty.min() <= value && value <= ty.max()))]
#[cfg_attr(kani, kani::ensures(|(bytes, size)| 1 <= *size && *size <= ty.max_bytes() && read(&bytes[..*size], ty) == Ok((value, *size))))]
#[inline]
pub fn write(value: i128, ty: VarintType) -> ([u8; MAX_BYTES], usize) {
    let mut rest = match ty.encoding {
        // 0, -1, 1, -2 and so on become 0, 1, 2, 3.
        VarintEncoding::ZigZag => (value << 1) ^ (value >> 127),
        VarintEncoding::Leb128 => value,
    };
    let has_sign = ty.signed && ty.encoding == VarintEncoding::Leb128;
    let mut bytes = [0; MAX_BYTES];
    let mut size = 0;
    loop {
        let group = (rest & 0x7f) as u8;
        rest >>= 7;
        // What reading adds in front of the last group.
        let end = if has_sign && group & 0x40 != 0 { -1 } else { 0 };
        bytes[size] = group;
        size += 1;
        // More bytes than this are never needed.
        if rest == end || size == MAX_BYTES {
            return (bytes, size);
        }
        bytes[size - 1] |= 0x80;
    }
}

#[cfg(kani)]
mod proofs;
