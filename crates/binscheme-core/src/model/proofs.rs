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

impl Operator {
    pub fn is_condition(self) -> bool {
        !matches!(
            self,
            Self::Add | Self::Sub | Self::Mul | Self::Div | Self::Rem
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
