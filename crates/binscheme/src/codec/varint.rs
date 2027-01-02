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
    if let VarintEncoding::Vlq | VarintEncoding::Sqlite = ty.encoding {
        return read_highest_first(bytes, ty);
    }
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
            _ => raw as i128,
        };
        return check(value, size, ty);
    }
    Err(no_end(bytes, ty))
}

/// Like [`read`], for the encodings that start with the highest bits.
fn read_highest_first(bytes: &[u8], ty: VarintType) -> Result<(i128, usize), Problem> {
    let mut raw = 0_u128;
    for (index, &byte) in bytes.iter().take(ty.max_bytes()).enumerate() {
        let size = index + 1;
        if ty.encoding == VarintEncoding::Sqlite && size == 9 {
            raw = raw << 8 | u128::from(byte);
        } else {
            raw = raw << 7 | u128::from(byte & 0x7f);
            if byte & 0x80 != 0 {
                continue;
            }
        }
        // Only SQLite has signed numbers, which have 64 bits like the unsigned ones.
        let value = if ty.signed {
            i128::from(raw as i64)
        } else {
            raw as i128
        };
        return check(value, size, ty);
    }
    Err(no_end(bytes, ty))
}

#[inline]
fn check(value: i128, size: usize, ty: VarintType) -> Result<(i128, usize), Problem> {
    if value < ty.min() || value > ty.max() {
        return Err(Problem::OutOfRange(value));
    }
    Ok((value, size))
}

/// Why none of the bytes that a number can have is its last one.
fn no_end(bytes: &[u8], ty: VarintType) -> Problem {
    if bytes.len() < ty.max_bytes() {
        Problem::Unfinished
    } else {
        Problem::TooLong
    }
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
        VarintEncoding::Vlq | VarintEncoding::Sqlite => {
            return write_highest_first(value as u64, ty.encoding);
        }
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

/// Like [`write`], for the encodings that start with the highest bits.
fn write_highest_first(value: u64, encoding: VarintEncoding) -> ([u8; MAX_BYTES], usize) {
    let mut bytes = [0; MAX_BYTES];
    let bits = 64 - value.leading_zeros();
    let (mut size, mut rest) = (bits.div_ceil(7).max(1) as usize, value);
    let mut groups = size;
    if encoding == VarintEncoding::Sqlite && bits > 56 {
        (size, groups) = (9, 8);
        bytes[8] = value as u8;
        rest >>= 8;
    }
    for index in (0..groups).rev() {
        // Every byte but the last one says that another one follows.
        let more = if index + 1 < size { 0x80 } else { 0 };
        bytes[index] = (rest & 0x7f) as u8 | more;
        rest >>= 7;
    }
    (bytes, size)
}

#[cfg(kani)]
mod proofs;
