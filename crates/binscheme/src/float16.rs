//! Floating-point numbers with 16 bits, which stable Rust does not have: a sign, 5 bits of
//! exponent and 10 bits of fraction.

const INFINITY: u16 = 0x7C00;
/// The bits that a 64-bit float has more in its fraction.
const LESS: u32 = 52 - 10;

/// The same number with more bits.
#[cfg_attr(kani, kani::ensures(|value| value.is_nan() == (bits & !(1 << 15) > INFINITY)))]
#[cfg_attr(kani, kani::ensures(|value| from_f64(*value) == Some(bits)))]
pub fn to_f64(bits: u16) -> f64 {
    let sign = u64::from(bits >> 15) << 63;
    let exponent = u64::from(bits >> 10 & 0x1F);
    let fraction = u64::from(bits & 0x3FF);
    f64::from_bits(match exponent {
        0 if fraction == 0 => sign,
        // These numbers have no 1 in front of the fraction. A 64-bit float has one.
        0 => {
            let zeros = fraction.leading_zeros() - 53;
            let exponent = u64::from(1023 - 14 - zeros);
            sign | exponent << 52 | (fraction << zeros & 0x3FF) << LESS
        }
        0x1F => sign | 0x7FF << 52 | fraction << LESS,
        _ => sign | (exponent + 1023 - 15) << 52 | fraction << LESS,
    })
}

/// The nearest number, and the even one of two. `None` if a finite number is too large.
#[cfg_attr(kani, kani::ensures(|bits| bits.is_some() || value.is_finite()))]
#[cfg_attr(kani, kani::ensures(|bits| bits.is_some() == (!value.is_finite() || value.abs() < 65520.0)))]
#[cfg_attr(kani, kani::ensures(|bits| bits.map_or(true, |bits| value.is_finite() == (bits & INFINITY != INFINITY))))]
pub fn from_f64(value: f64) -> Option<u16> {
    let raw = value.to_bits();
    let sign = (raw >> 63) as u16 * (1 << 15);
    let exponent = (raw >> 52 & 0x7FF) as i32 - 1023;
    let fraction = raw & ((1 << 52) - 1);
    if exponent == 1024 {
        // The highest bits of a NaN stay. If they are 0, another one must be 1.
        let fraction = match (fraction >> LESS) as u16 {
            0 if fraction != 0 => 1 << 9,
            kept => kept,
        };
        return Some(sign | INFINITY | fraction);
    }
    if exponent > 15 {
        return None;
    }
    if exponent < -25 {
        // Less than half of the smallest number.
        return Some(sign);
    }
    let digits = fraction | 1 << 52;
    let (lost, smaller) = if exponent < -14 {
        (LESS + (-14 - exponent) as u32, 0)
    } else {
        // The 1 in front of the fraction adds 1 to the exponent.
        (LESS, (exponent + 14) as u16)
    };
    let kept = (digits >> lost) as u16;
    let (rest, half) = (digits & ((1 << lost) - 1), 1 << (lost - 1));
    let up = rest > half || (rest == half && kept & 1 == 1);
    // Rounding up can lead to the next exponent, which is the next number too.
    let bits = (smaller << 10) + kept + u16::from(up);
    (bits < INFINITY).then_some(sign | bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_number_can_be_read_and_written() {
        for bits in 0..=u16::MAX {
            assert_eq!(from_f64(to_f64(bits)), Some(bits), "{bits:#x}");
        }
    }

    #[test]
    fn known_numbers() {
        // From Python's `struct.pack('>e', ...)`.
        for (bits, value) in [
            (0x0001, 5.960464477539063e-08),
            (0x03FF, 6.097555160522461e-05),
            (0x0400, 6.103515625e-05),
            (0x3555, 0.333251953125),
            (0x3C00, 1.0),
            (0xC000, -2.0),
            (0x7BFF, 65504.0),
            (0xFC00, f64::NEG_INFINITY),
        ] {
            assert_eq!(to_f64(bits), value);
        }
        assert!(to_f64(0x7E00).is_nan());
    }

    #[test]
    fn other_numbers_are_rounded() {
        let step = 2_f64.powi(-24);
        for (value, bits) in [
            (1.0 / 3.0, 0x3555),
            (1.0 + 1.0 / 2048.0, 0x3C00), // half way, down to the even one
            (1.0 + 3.0 / 2048.0, 0x3C02), // half way, up to the even one
            (1.0 + 1.0001 / 2048.0, 0x3C01),
            (2047.9999, 0x6800), // up to the next exponent
            (step / 2.0, 0),
            (step * 0.5001, 1),
            (step * 1.5, 2),
            (step * 1023.5, 0x0400), // up to the first number with a 1 in front
            (-f64::MIN_POSITIVE, 0x8000),
            (65519.99, 0x7BFF),
        ] {
            assert_eq!(from_f64(value), Some(bits), "{value}");
        }
        assert_eq!(from_f64(65520.0), None);
        assert_eq!(from_f64(f64::MIN), None);
        assert_eq!(
            from_f64(f64::from_bits(0x7FF0_0000_0000_0001)),
            Some(0x7E00)
        );
    }
}

#[cfg(kani)]
mod proofs {
    //! Run by `cargo kani`. See `AGENTS.md`.

    use super::*;

    #[kani::proof_for_contract(to_f64)]
    fn read_float16() {
        to_f64(kani::any());
    }

    #[kani::proof_for_contract(from_f64)]
    fn write_float16() {
        from_f64(kani::any());
    }

    /// No other number is nearer than the one that is written.
    #[kani::proof]
    fn written_float16_is_the_nearest() {
        let value: f64 = kani::any();
        let other: u16 = kani::any();
        kani::assume(value.is_finite() && other & INFINITY != INFINITY);
        if let Some(bits) = from_f64(value) {
            // The distances are exact: all these numbers are multiples of 2^-24, except for
            // `value`, which loses nothing if it is near.
            kani::assume(value.abs() >= 2_f64.powi(-14));
            let (near, other) = (to_f64(bits), to_f64(other));
            assert!((near - value).abs() <= (other - value).abs());
        }
    }
}
