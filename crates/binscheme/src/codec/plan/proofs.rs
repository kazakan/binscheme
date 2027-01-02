//! Run by `cargo kani`. See `AGENTS.md`.

use super::*;

impl Program {
    /// A schema without schemes and enums.
    pub fn empty() -> Self {
        Self {
            schemes: Vec::new(),
            enums: Vec::new(),
            names: Vec::new(),
            name_ids: HashMap::new(),
            scheme_ids: HashMap::new(),
            parameters: Vec::new(),
        }
    }
}

impl kani::Arbitrary for Range {
    fn any() -> Self {
        any_range()
    }
}

impl Range {
    pub fn is_valid(self) -> bool {
        self.min != i128::MIN && self.max != i128::MIN
    }

    fn contains(self, value: i128) -> bool {
        self.min <= value && value <= self.max
    }
}

/// Whether `ranges` hold the values that lead into `target`, and no others.
pub fn undoes(ranges: [Range; 2], target: Range, op: Operator, in_left: bool, other: i128) -> bool {
    let value: i128 = match op {
        Operator::Mul | Operator::Div | Operator::Shl | Operator::Shr => kani::any::<i16>().into(),
        _ => kani::any(),
    };
    if value == i128::MIN {
        return true;
    }
    let result = if in_left {
        op.apply(value, other)
    } else {
        op.apply(other, value)
    };
    let found = ranges.iter().any(|range| range.contains(value));
    match result {
        Ok(result) => found == target.contains(result),
        Err(_) => true,
    }
}

/// Whether `range` holds the distances that shift `number` into `target`, and no others.
pub fn shifts_into(range: Range, target: Range, op: Operator, number: i128) -> bool {
    let distance = kani::any();
    let leads = match op.apply(number, distance) {
        Ok(result) => target.contains(result),
        Err(_) => false,
    };
    range.contains(distance) == leads
}

fn any_range() -> Range {
    Range {
        min: kani::any(),
        max: kani::any(),
    }
}

/// Numbers for calculations that take too long with all 128-bit numbers.
fn small() -> i128 {
    i128::from(kani::any::<i8>())
}

fn small_range() -> Range {
    Range {
        min: small(),
        max: small(),
    }
}

#[kani::proof_for_contract(Range::before)]
#[kani::unwind(3)]
fn undo_addition() {
    any_range().before(Operator::Add, kani::any(), kani::any());
}

#[kani::proof_for_contract(Range::before)]
#[kani::unwind(3)]
fn undo_subtraction() {
    any_range().before(Operator::Sub, kani::any(), kani::any());
}

#[kani::proof_for_contract(Range::before)]
#[kani::unwind(3)]
fn undo_multiplication() {
    small_range().before(Operator::Mul, kani::any(), small());
}

#[kani::proof_for_contract(Range::before)]
#[kani::unwind(3)]
fn undo_division_by_the_value() {
    small_range().before(Operator::Div, false, small());
}

// One proof for each operator, because Kani then leaves out the slow `*` and `/`.
#[kani::proof_for_contract(Range::before)]
#[kani::unwind(3)]
fn undo_shifts_to_the_left() {
    small_range().before(Operator::Shl, true, i128::from(kani::any::<u8>() % 8));
}

#[kani::proof_for_contract(Range::before)]
#[kani::unwind(3)]
fn undo_shifts_to_the_right() {
    small_range().before(Operator::Shr, true, i128::from(kani::any::<u8>() % 8));
}

#[kani::proof_for_contract(Range::shifts)]
#[kani::unwind(9)]
fn distances_to_the_left() {
    small_range().shifts(Operator::Shl, small());
}

#[kani::proof_for_contract(Range::shifts)]
#[kani::unwind(9)]
fn distances_to_the_right() {
    small_range().shifts(Operator::Shr, small());
}

#[kani::proof_for_contract(Range::divisors)]
fn divisors() {
    let _ = small_range().divisors(small());
}

#[kani::proof_for_contract(Range::before)]
#[kani::unwind(3)]
fn undo_division_of_the_value() {
    let (min, max, other): (i8, i8, i8) = kani::any();
    kani::assume(-16 <= min && min < 16 && -16 <= max && max < 16 && -8 <= other && other < 8);
    let target = Range {
        min: min.into(),
        max: max.into(),
    };
    target.before(Operator::Div, true, other.into());
}

/// The documented rule of `solve`. `tests.rs` tries calculations with more operators.
#[kani::proof]
#[kani::unwind(3)]
fn solve_division_by_the_slot() {
    let (dividend, target, slot): (i8, i8, i8) = kani::any();
    kani::assume(-16 <= target && target < 16 && -8 <= dividend && dividend < 8);
    let (target, slot) = (i128::from(target), i128::from(slot));
    let dividend = Box::new(Expr::Constant(dividend.into()));
    let e = Expr::Binary(dividend, Operator::Div, Box::new(Expr::Slot(0)));
    if e.evaluate(&Scope::of(&[slot])) == Ok(target) {
        let value = e.solve(0, target, &Scope::of(&[0])).unwrap();
        assert!(e.evaluate(&Scope::of(&[value])) == Ok(target));
        assert!(value.abs() <= slot.abs());
    }
    std::mem::forget(e);
}

/// Enums with up to three values.
#[kani::proof_for_contract(EnumPlan::member)]
#[kani::unwind(5)]
fn enum_members() {
    let values: [i128; 3] = kani::any();
    kani::assume(values[0] < values[1] && values[1] < values[2]);
    let mut by_value = vec![(values[0], 0), (values[1], 1), (values[2], 2)];
    by_value.truncate(kani::any());
    let plan = EnumPlan {
        name: String::new(),
        members: Vec::new(),
        by_value,
    };
    plan.member(kani::any());
    std::mem::forget(plan);
}
