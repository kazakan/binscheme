//! The values of calculated variables, and of what only they can use: numbers in text and
//! fields that may not be there.

use crate::model::Variable;

/// What a slot holds while nothing has given it a value. Fields and variables never have
/// this value.
pub const ABSENT: i128 = i128::MIN;
/// What a slot holds for text that is not a number, or not one that a variable can have.
const INVALID: i128 = i128::MIN + 1;
const OUT_OF_RANGE: i128 = i128::MIN + 2;

/// Why text has no number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Problem {
    Invalid,
    OutOfRange,
}

/// Whether a variable can have this value.
#[cfg_attr(kani, kani::ensures(|fits| *fits == (i64::try_from(value).is_ok() || u64::try_from(value).is_ok())))]
#[cfg_attr(kani, kani::ensures(|fits| !fits || !matches!(value, ABSENT | INVALID | OUT_OF_RANGE)))]
pub fn fits(value: i128) -> bool {
    (Variable::MIN..=Variable::MAX).contains(&value)
}

pub fn out_of_range(value: i128) -> String {
    let (min, max) = (Variable::MIN, Variable::MAX);
    format!("{value} is out of range ({min} to {max})")
}

/// What a slot holds for the number in a text. A problem is only an error when the number
/// is used.
#[cfg_attr(kani, kani::requires(number.map_or(true, fits)))]
#[cfg_attr(kani, kani::ensures(|slot| *slot != ABSENT && load(*slot) == number))]
fn store(number: Result<i128, Problem>) -> i128 {
    match number {
        Ok(number) => number,
        Err(Problem::Invalid) => INVALID,
        Err(Problem::OutOfRange) => OUT_OF_RANGE,
    }
}

/// The opposite of [`store`].
fn load(slot: i128) -> Result<i128, Problem> {
    match slot {
        INVALID => Err(Problem::Invalid),
        OUT_OF_RANGE => Err(Problem::OutOfRange),
        number => Ok(number),
    }
}

/// The number that [`text_slot`] has put into a slot.
pub fn number(slot: i128) -> Result<i128, &'static str> {
    load(slot).map_err(|problem| match problem {
        Problem::Invalid => "the text is not a number",
        Problem::OutOfRange => "the number in the text is out of range",
    })
}

/// What a slot holds for the number that a text stands for.
pub fn text_slot(text: &str, base: u32) -> i128 {
    store(parse(text, base))
}

/// What a slot holds for text that cannot be decoded.
pub fn invalid_text_slot() -> i128 {
    store(Err(Problem::Invalid))
}

fn parse(text: &str, base: u32) -> Result<i128, Problem> {
    let text = text.trim_matches([' ', '\0']);
    if text.is_empty() {
        return Ok(0);
    }
    // `from_str_radix` also accepts `+`.
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(base)) {
        return Err(Problem::Invalid);
    }
    let number = i128::from_str_radix(text, base).ok();
    number.filter(|n| fits(*n)).ok_or(Problem::OutOfRange)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_a_number() {
        for (text, base, number) in [
            ("00000001750", 8, 1000),
            (" 1750 \0 ", 8, 1000),
            ("-12", 10, -12),
            ("fF", 16, 255),
            ("z", 36, 35),
            ("", 10, 0),
            ("\0 \0", 8, 0),
            ("18446744073709551615", 10, u64::MAX.into()),
            ("-9223372036854775808", 10, i64::MIN.into()),
            (
                "000000000000000000000000000000000000000000000000000000001",
                10,
                1,
            ),
        ] {
            assert_eq!(parse(text, base), Ok(number), "{text:?}");
        }
        for (text, base) in [
            ("8", 8),
            ("+1", 10),
            ("-", 10),
            ("--1", 10),
            ("1 2", 10),
            ("1\0 2", 10),
            ("0x10", 16),
            ("\t1", 10),
            ("\u{661}", 10),
        ] {
            assert_eq!(parse(text, base), Err(Problem::Invalid), "{text:?}");
        }
        for text in [
            "18446744073709551616",
            "-9223372036854775809",
            &"9".repeat(60),
        ] {
            assert_eq!(parse(text, 10), Err(Problem::OutOfRange), "{text:?}");
        }
    }
}

#[cfg(kani)]
mod proofs;
