//! Run by `cargo kani`. See `AGENTS.md`.

use super::*;

impl kani::Arbitrary for IntegerType {
    /// The types that the language has.
    fn any() -> Self {
        let ty = Self {
            bits: kani::any(),
            signed: kani::any(),
            endian: kani::any(),
        };
        kani::assume(ty.is_valid());
        ty
    }
}

impl IntegerType {
    pub fn is_valid(self) -> bool {
        matches!(self.bits, 8 | 16 | 24 | 32 | 64)
    }
}

impl kani::Arbitrary for VarintType {
    /// The types that the language has.
    fn any() -> Self {
        let ty = Self {
            bits: kani::any(),
            signed: kani::any(),
            encoding: kani::any(),
        };
        kani::assume(ty.is_valid());
        ty
    }
}

impl VarintType {
    pub fn is_valid(self) -> bool {
        self.range().is_valid() && (self.signed || self.encoding == VarintEncoding::Leb128)
    }
}

impl Operator {
    pub fn is_condition(self) -> bool {
        matches!(
            self,
            Self::Or | Self::And | Self::Eq | Self::Ne | Self::Lt | Self::Le | Self::Gt | Self::Ge
        )
    }
}

#[kani::proof_for_contract(IntegerType::min)]
fn integer_min() {
    kani::any::<IntegerType>().min();
}

#[kani::proof_for_contract(IntegerType::max)]
fn integer_max() {
    kani::any::<IntegerType>().max();
}

#[kani::proof_for_contract(VarintType::max_bytes)]
fn varint_max_bytes() {
    kani::any::<VarintType>().max_bytes();
}

#[kani::proof_for_contract(shift_left)]
fn left_shifts() {
    let _ = shift_left(kani::any(), kani::any());
}

/// `>>` rounds down, and `&`, `^` and `|` treat every bit on its own.
#[kani::proof]
fn bit_operators() {
    let (left, right): (i128, i128) = kani::any();
    let result = |op: Operator| op.apply(left, right);
    if let Ok(value) = result(Operator::Shr) {
        if right < 127 {
            let lost = left - (value << right);
            assert!(0 <= lost && lost < 1 << right);
        } else {
            assert!(value == if left < 0 { -1 } else { 0 });
        }
    }
    let place: u32 = kani::any();
    kani::assume(place < 128);
    let bit = |number: i128| number >> place & 1 == 1;
    let (a, b) = (bit(left), bit(right));
    assert!(bit(result(Operator::BitAnd).unwrap()) == (a && b));
    assert!(bit(result(Operator::BitOr).unwrap()) == (a || b));
    assert!(bit(result(Operator::BitXor).unwrap()) == (a != b));
}

/// Without `*`, `/` and `%`, which take too long for all 128-bit numbers.
#[kani::proof_for_contract(Operator::apply)]
fn apply() {
    let op: Operator = kani::any();
    kani::assume(!matches!(op, Operator::Mul | Operator::Div | Operator::Rem));
    let _ = op.apply(kani::any(), kani::any());
}

#[kani::proof_for_contract(Operator::apply)]
fn apply_multiplication_and_division() {
    let op: Operator = kani::any();
    kani::assume(matches!(op, Operator::Mul | Operator::Div | Operator::Rem));
    let (left, right): (i8, i8) = kani::any();
    let _ = op.apply(left.into(), right.into());
}
