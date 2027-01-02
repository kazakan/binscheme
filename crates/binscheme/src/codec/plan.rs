//! Compiles the schema model into plans that refer to names, schemes and earlier
//! values by number.

// Kani 0.69 cannot compile `HashMap`.
#[cfg(kani)]
use std::collections::{BTreeMap as HashMap, BTreeSet as HashSet};
#[cfg(not(kani))]
use std::collections::{HashMap, HashSet};

use std::cell::Cell;
use std::sync::Arc;

use super::variable::{self, ABSENT};
use super::varint;
use crate::model::{
    BaseType, Body, Choice, Conditional, ElementReference, Encoding, Endian, Expression,
    FieldReference, Function, IntegerType, Item, Operand, Operator, Previous, SchemaCollection,
    Size, TextNumber, Type, Value, VarintType,
};

/// An index into [`Program::names`].
pub type NameId = usize;
/// The position of an enum in the schema.
pub type EnumId = usize;

/// A schema compiled for reading and writing.
#[derive(Debug)]
pub struct Program {
    pub(super) schemes: Vec<SchemePlan>,
    pub(super) enums: Vec<EnumPlan>,
    names: Vec<String>,
    name_ids: HashMap<String, NameId>,
    scheme_ids: HashMap<String, usize>,
    /// The names of the parameters of each scheme.
    parameters: Vec<Vec<String>>,
}

#[derive(Debug)]
pub(super) struct SchemePlan {
    pub name: String,
    pub body: Vec<Node>,
    /// How many values of this scheme are needed later by sizes and conditions. Each
    /// has a slot while the scheme is read or written.
    pub slots: usize,
    pub slot_plans: Vec<SlotPlan>,
    /// Pairs of a slot and another one, which gets its value in the next element if this
    /// scheme is the element of an array. In the first element, it is [`ABSENT`].
    pub previous: Vec<(usize, usize)>,
    /// How many parameters the scheme has. They are in the first slots.
    pub parameters: usize,
    /// Whether writing has to find out about sizes or offsets first.
    pub dynamic: bool,
    /// The fields with dynamic sizes, if every such size is just a field and the sizes can
    /// be found without looking at the conditions. This is faster than the general way.
    pub plain_sizes: Option<Vec<(NameId, TypePlan)>>,
    /// The calculated variables that the caller can give, with their slots.
    pub variables: Vec<(NameId, Option<usize>)>,
    /// Whether it has such variables, no other schemes, no offsets and no `previous`, and
    /// `plain_sizes` if there are dynamic sizes.
    pub is_flat: bool,
    /// The slots of the fields that can be computed from variables.
    pub parts: Vec<usize>,
    /// Whether the scheme continues the run of bits around it.
    pub packed: bool,
    /// For a packed scheme, a lower bound of the bits it takes.
    pub min_bits: u64,
    /// A lower bound of the bytes the scheme takes.
    pub min_size: u64,
    /// When the scheme always takes `min_size` bytes: how many levels of schemes it
    /// has, itself included.
    pub fixed_levels: Option<usize>,
}

#[derive(Debug)]
pub(super) struct EnumPlan {
    pub name: String,
    pub members: Vec<(String, i128)>,
    /// The first member with each value, sorted by value.
    by_value: Vec<(i128, usize)>,
}

impl EnumPlan {
    /// The position of the first member with a value.
    #[cfg_attr(kani, kani::requires(self.by_value.is_sorted_by(|a, b| a.0 < b.0)))]
    #[cfg_attr(kani, kani::ensures(|found| *found == self.by_value.iter().find(|m| m.0 == value).map(|m| m.1)))]
    #[inline]
    pub fn member(&self, value: i128) -> Option<usize> {
        let index = self.by_value.binary_search_by_key(&value, |m| m.0).ok()?;
        Some(self.by_value[index].1)
    }
}

/// Nearly every node is a field, so fields are not boxed.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub(super) enum Node {
    /// A field or a calculated variable.
    Field(FieldPlan),
    /// A calculated variable that is not part of the value.
    Hidden(FieldPlan),
    Conditional(Vec<Branch>),
    Endian(Endian),
    /// In a packed scheme: what follows starts at a new byte.
    Align,
}

#[derive(Debug)]
pub(super) struct Branch {
    pub condition: Option<Expr>,
    /// How the schema writes the condition, if it depends on the end of the region. Then
    /// it cannot be evaluated while writing.
    pub measured: Option<String>,
    /// The slots of what is in `body`, if variables after it refer to them.
    pub optional: Vec<usize>,
    pub body: Vec<Node>,
}

/// The values of an array that an expression refers to. Its slot holds the number of the
/// list, counted from 1. Without a list, it holds 0.
pub(super) type List = Arc<Vec<i128>>;

/// What an expression can refer to.
#[derive(Clone, Copy)]
pub(super) struct Scope<'a> {
    /// The slots of the scheme with the expression.
    pub slots: &'a [i128],
    pub arrays: &'a Arrays,
    pub extent: &'a dyn Extent,
}

/// What expressions can refer to in arrays.
#[derive(Default)]
pub(super) struct Arrays {
    pub lists: Vec<List>,
    /// The position of the current element in the innermost array.
    pub index: usize,
    /// How many elements the last array had that was read.
    pub count: usize,
    /// Whether the next scheme follows another element of its array. Then `previous` has
    /// what the slots in [`SchemePlan::previous`] held there.
    pub follows: bool,
    pub previous: Vec<i128>,
}

impl Arrays {
    /// Puts the values of the element before into the slots of a scheme that starts.
    pub fn start(&mut self, plan: &SchemePlan, slots: &mut [i128]) {
        let follows = std::mem::take(&mut self.follows);
        for (index, (_, slot)) in plan.previous.iter().enumerate() {
            slots[*slot] = match self.previous.get(index) {
                Some(value) if follows => *value,
                _ => ABSENT,
            };
        }
    }

    /// Keeps the values of a scheme that ends, if the next element needs them.
    pub fn end(&mut self, plan: &SchemePlan, slots: &[i128]) {
        if !plan.previous.is_empty() {
            self.previous.clear();
            let values = plan.previous.iter().map(|(slot, _)| slots[*slot]);
            self.previous.extend(values);
        }
    }
}

/// The place of an expression in its region.
pub(super) trait Extent {
    /// How many bytes are left in the region.
    fn remaining(&self) -> i128;
    /// The size of the region.
    fn end(&self) -> i128;
}

/// For expressions that do not depend on the end of the region.
pub(super) struct NoExtent;

impl Extent for NoExtent {
    fn remaining(&self) -> i128 {
        unreachable!("sizes and conditions with `remaining()` are checked at the end")
    }

    fn end(&self) -> i128 {
        unreachable!("sizes and conditions with `end()` are checked at the end")
    }
}

impl<'a> Scope<'a> {
    /// A scope for expressions that only refer to slots with numbers.
    pub fn of(slots: &'a [i128]) -> Self {
        Self {
            slots,
            arrays: const {
                &Arrays {
                    lists: Vec::new(),
                    index: 0,
                    count: 0,
                    follows: false,
                    previous: Vec::new(),
                }
            },
            extent: &NoExtent,
        }
    }

    /// An element of the list in a slot.
    fn element(&self, slot: usize, index: i128) -> Result<i128, &'static str> {
        let list = usize::try_from(self.slots[slot]).ok();
        let list = list.and_then(|number| self.arrays.lists.get(number.checked_sub(1)?));
        let Some(list) = list else {
            return Err("the array has no values yet");
        };
        match usize::try_from(index).ok().and_then(|i| list.get(i)) {
            Some(value) => Ok(*value),
            None => Err("the index is outside of the array"),
        }
    }
}

/// A condition, a size, an offset, an argument or the calculation of a variable.
#[derive(Debug, Clone)]
pub(super) enum Expr {
    Constant(i128),
    Slot(usize),
    /// An element of the list in a slot.
    Element(usize, Box<Expr>),
    Function(Function),
    Binary(Box<Expr>, Operator, Box<Expr>),
    /// The first expression if the slot is not [`ABSENT`], otherwise the second one. The
    /// first one refers to a field of a conditional block.
    Optional(usize, Box<[Expr; 2]>),
    /// The number in a text, which a slot holds as described in [`variable`].
    Number(usize),
    /// A condition and the values if it is true and if it is not.
    Choice(Box<[Expr; 3]>),
    /// A calculation that has failed.
    Problem(&'static str),
}

impl Expr {
    /// Fails for a division by zero, an index outside of an array, and when a result has
    /// more than 128 bits.
    #[inline]
    pub fn evaluate(&self, scope: &Scope) -> Result<i128, &'static str> {
        match self {
            Self::Constant(value) => Ok(*value),
            Self::Slot(slot) => Ok(scope.slots[*slot]),
            Self::Binary(left, op, right) => Self::calculate(left, *op, right, scope),
            _ => self.evaluate_other(scope),
        }
    }

    /// The expressions that are rare, so that [`evaluate`](Self::evaluate) stays small.
    #[cold]
    #[inline(never)]
    fn evaluate_other(&self, scope: &Scope) -> Result<i128, &'static str> {
        match self {
            Self::Element(slot, index) => scope.element(*slot, index.evaluate(scope)?),
            Self::Function(Function::Remaining) => Ok(scope.extent.remaining()),
            Self::Function(Function::End) => Ok(scope.extent.end()),
            Self::Function(Function::Index) => Ok(scope.arrays.index as i128),
            Self::Problem(problem) => Err(problem),
            Self::Number(slot) => variable::number(scope.slots[*slot]),
            Self::Optional(..) | Self::Choice(_) => self.choose(scope)?.evaluate(scope),
            Self::Constant(_) | Self::Slot(_) | Self::Binary(..) => self.evaluate(scope),
        }
    }

    /// The part of a choice that applies.
    fn choose(&self, scope: &Scope) -> Result<&Self, &'static str> {
        match self {
            Self::Optional(slot, parts) => {
                let [field, otherwise] = &**parts;
                Ok(if scope.slots[*slot] != ABSENT {
                    field
                } else {
                    otherwise
                })
            }
            Self::Choice(parts) => {
                let [condition, then, otherwise] = &**parts;
                Ok(if condition.evaluate(scope)? != 0 {
                    then
                } else {
                    otherwise
                })
            }
            _ => unreachable!("only these are choices"),
        }
    }

    fn calculate(
        left: &Self,
        op: Operator,
        right: &Self,
        scope: &Scope,
    ) -> Result<i128, &'static str> {
        let left = left.evaluate(scope)?;
        match op {
            Operator::Or if left != 0 => Ok(1),
            Operator::And if left == 0 => Ok(0),
            _ => op.apply(left, right.evaluate(scope)?),
        }
    }

    /// Whether the value depends on the position of an array element.
    pub fn uses_index(&self) -> bool {
        match self {
            Self::Function(function) => *function == Function::Index,
            Self::Element(_, index) => index.uses_index(),
            Self::Binary(left, _, right) => left.uses_index() || right.uses_index(),
            // Only variables have the others, and `index()` cannot be there.
            _ => false,
        }
    }

    /// Whether the value depends on the end of the region.
    pub fn is_measured(&self) -> bool {
        match self {
            Self::Function(function) => *function != Function::Index,
            // The loader checks that an index does not depend on it.
            Self::Constant(_)
            | Self::Slot(_)
            | Self::Element(..)
            | Self::Optional(..)
            | Self::Number(_)
            | Self::Problem(_) => false,
            Self::Binary(left, _, right) => left.is_measured() || right.is_measured(),
            Self::Choice(parts) => parts.iter().any(Self::is_measured),
        }
    }

    /// Calculates what is possible before the end of the region is known. The result has
    /// the end in slot 0 and does not refer to anything else. `position` is the current
    /// position, in the same form.
    pub fn fold(&self, scope: &Scope, position: &Expr) -> Expr {
        match self {
            Self::Function(Function::End) => Self::Slot(0),
            Self::Function(Function::Remaining) => {
                let position = Box::new(position.clone());
                Self::Binary(Box::new(Self::Slot(0)), Operator::Sub, position)
            }
            Self::Binary(left, op, right) if self.is_measured() => {
                let (left, right) = (left.fold(scope, position), right.fold(scope, position));
                match (&left, op, &right) {
                    (Self::Problem(_), ..) => left,
                    (Self::Constant(0), Operator::And, _) => left,
                    (Self::Constant(value), Operator::Or, _) if *value != 0 => Self::Constant(1),
                    _ => Self::Binary(Box::new(left), *op, Box::new(right)),
                }
            }
            Self::Choice(parts) if self.is_measured() => {
                let [condition, then, otherwise] = &**parts;
                match condition.fold(scope, position) {
                    Self::Constant(0) => otherwise.fold(scope, position),
                    Self::Constant(_) => then.fold(scope, position),
                    Self::Problem(problem) => Self::Problem(problem),
                    condition => Self::Choice(Box::new([
                        condition,
                        then.fold(scope, position),
                        otherwise.fold(scope, position),
                    ])),
                }
            }
            _ => match self.evaluate(scope) {
                Ok(value) => Self::Constant(value),
                Err(problem) => Self::Problem(problem),
            },
        }
    }

    /// Calls `visit` with every slot that occurs, as often as it occurs.
    pub fn each_slot(&self, visit: &mut impl FnMut(usize)) {
        match self {
            Self::Constant(_) | Self::Function(_) | Self::Problem(_) => {}
            Self::Slot(slot) | Self::Number(slot) => visit(*slot),
            Self::Element(slot, index) => {
                visit(*slot);
                index.each_slot(visit);
            }
            Self::Optional(..) | Self::Choice(_) => self.each_slot_in_parts(visit),
            Self::Binary(left, _, right) => {
                left.each_slot(visit);
                right.each_slot(visit);
            }
        }
    }

    fn each_slot_in_parts(&self, visit: &mut impl FnMut(usize)) {
        let parts = match self {
            Self::Optional(_, parts) => &parts[..],
            Self::Choice(parts) => &parts[..],
            _ => &[],
        };
        parts.iter().for_each(|e| e.each_slot(visit));
    }

    /// Calls `visit` with the slots that may be [`ABSENT`].
    pub fn each_optional(&self, visit: &mut impl FnMut(usize)) {
        match self {
            Self::Constant(_)
            | Self::Slot(_)
            | Self::Number(_)
            | Self::Function(_)
            | Self::Problem(_) => {}
            Self::Element(_, index) => index.each_optional(visit),
            Self::Optional(slot, parts) => {
                visit(*slot);
                parts.iter().for_each(|e| e.each_optional(visit));
            }
            Self::Binary(left, _, right) => {
                left.each_optional(visit);
                right.each_optional(visit);
            }
            Self::Choice(parts) => parts.iter().for_each(|e| e.each_optional(visit)),
        }
    }

    /// The value of a slot that makes the result `target`: the one closest to 0, and the
    /// positive one of two. The slot must occur once. `None` when it cannot be computed.
    /// When no value leads to `target`, the returned one does not either.
    pub fn solve(&self, slot: usize, target: i128, scope: &Scope) -> Option<i128> {
        if !self.can_solve(slot, scope) {
            return None;
        }
        let range = Range::new(target, target);
        let attempts = Cell::new(MAX_ATTEMPTS);
        self.solve_range(slot, range, scope, &attempts)
            .map(|s| s.value)
    }

    /// Whether every operation around the slot can be undone. [`solve_range`](Self::solve_range)
    /// tries several ranges for each of them, so it would take very long to find out that an
    /// inner one cannot.
    fn can_solve(&self, slot: usize, scope: &Scope) -> bool {
        let mut e = self;
        while let Self::Binary(left, op, right) = e {
            let in_left = left.has_slot(slot);
            let (inner, other) = if in_left {
                (left, right)
            } else {
                (right, left)
            };
            let Ok(other) = other.evaluate(scope) else {
                return false;
            };
            if Range::new(0, 0).before(*op, in_left, other).is_none() {
                return false;
            }
            e = inner;
        }
        matches!(e, Self::Slot(_))
    }

    fn has_slot(&self, slot: usize) -> bool {
        let mut found = false;
        self.each_slot(&mut |s| found |= s == slot);
        found
    }

    /// Like [`solve`](Self::solve), for a result in a range. Inside a division, several
    /// results lead to the same target, and only some of them may be possible. Each call
    /// takes one of the `attempts`, and there is no solution without them.
    fn solve_range(
        &self,
        slot: usize,
        target: Range,
        scope: &Scope,
        attempts: &Cell<u32>,
    ) -> Option<Solution> {
        attempts.set(attempts.get().checked_sub(1)?);
        let (left, op, right) = match self {
            Self::Constant(_)
            | Self::Element(..)
            | Self::Function(_)
            | Self::Optional(..)
            | Self::Number(_)
            | Self::Choice(_)
            | Self::Problem(_) => return None,
            Self::Slot(_) => {
                return Some(Solution {
                    exact: true,
                    value: 0.clamp(target.min, target.max),
                })
            }
            Self::Binary(left, op, right) => (left, *op, right),
        };
        let in_left = left.has_slot(slot);
        let (inner, other) = if in_left {
            (left, right)
        } else {
            (right, left)
        };
        let other = other.evaluate(scope).ok()?;
        let ranges = target.before(op, in_left, other)?;
        let possible = ranges.iter().filter(|range| !range.is_empty());
        let solutions =
            possible.filter_map(|range| inner.solve_range(slot, *range, scope, attempts));
        let best = solutions.min_by_key(|s| (!s.exact, s.value.unsigned_abs(), s.value < 0));
        if best.is_some() {
            return best;
        }
        // Something close to the target, which shows the problem in the error message.
        let Range { min, max } = ranges[0];
        let close = match op {
            Operator::Mul | Operator::Shl => min.min(max),
            _ => min.max(max),
        };
        let solution = inner.solve_range(slot, Range::new(close, close), scope, attempts)?;
        Some(Solution {
            exact: false,
            ..solution
        })
    }
}

/// How many steps [`Expr::solve`] may take. Nested divisions have two ranges each, so the
/// steps could double with every level.
const MAX_ATTEMPTS: u32 = 10_000;

struct Solution {
    /// Whether the value leads to the target.
    exact: bool,
    value: i128,
}

/// The integers from `min` to `max`. Empty if `min` is larger.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Range {
    pub min: i128,
    pub max: i128,
}

impl Range {
    const EMPTY: Self = Self { min: 1, max: 0 };

    /// Leaves out `i128::MIN`, so that every bound can be negated.
    pub fn new(min: i128, max: i128) -> Self {
        if max == i128::MIN {
            return Self::EMPTY;
        }
        let min = min.max(-i128::MAX);
        Self { min, max }
    }

    pub fn is_empty(self) -> bool {
        self.min > self.max
    }

    fn negated(self) -> Self {
        Self::new(-self.max, -self.min)
    }

    /// Adds a number to every number in the range. Leaves out those that do not fit, and
    /// is `None` if nothing fits.
    fn moved(self, by: i128) -> Option<Self> {
        let min = self.min.checked_add(by);
        let max = self.max.checked_add(by);
        Some(if by > 0 {
            Self::new(min?, max.unwrap_or(i128::MAX))
        } else {
            Self::new(min.unwrap_or(i128::MIN), max?)
        })
    }

    /// The values that an operation with `other` takes into this range, in up to two
    /// ranges. `in_left` tells on which side of the operator they are. `None` if the
    /// operation cannot be undone.
    #[cfg_attr(kani, kani::requires(self.is_valid()))]
    #[cfg_attr(kani, kani::ensures(|ranges| ranges.iter().flatten().all(|range| range.is_valid())))]
    #[cfg_attr(kani, kani::ensures(|ranges| ranges.map_or(true, |ranges| proofs::undoes(ranges, self, op, in_left, other))))]
    pub fn before(self, op: Operator, in_left: bool, other: i128) -> Option<[Self; 2]> {
        if other == i128::MIN {
            return None;
        }
        // A shift to the left is a multiplication. Shifts by more than 126 are left out.
        let (op, other) = match (op, in_left) {
            (Operator::Shl, true) if (0..127).contains(&other) => (Operator::Mul, 1 << other),
            _ => (op, other),
        };
        // The sign of a factor or a divisor is that of the result.
        let signed = op == Operator::Mul || (op == Operator::Div && in_left);
        let (Self { min, max }, other) = if signed && other < 0 {
            (self.negated(), -other)
        } else {
            (self, other)
        };
        let range = match (op, in_left) {
            (Operator::Add, _) => self.moved(-other)?,
            (Operator::Sub, true) => self.moved(other)?,
            (Operator::Sub, false) => self.negated().moved(other)?,
            (Operator::Mul, _) if other > 0 => {
                // Rounds into the range.
                let up = i128::from(min > 0 && min % other != 0);
                let down = i128::from(max < 0 && max % other != 0);
                Self::new(min / other + up, max / other - down)
            }
            (Operator::Div, true) if other > 0 => {
                // `/` rounds towards zero.
                let most = other - 1;
                let first = match min {
                    1.. => min.checked_mul(other)?,
                    _ => min.saturating_mul(other).saturating_sub(most),
                };
                let last = match max {
                    0.. => max.saturating_mul(other).saturating_add(most),
                    _ => max.checked_mul(other)?,
                };
                Self::new(first, last)
            }
            // `>>` rounds down.
            (Operator::Shr, true) if (0..127).contains(&other) => {
                let (factor, most) = (1 << other, (1 << other) - 1);
                let first = match min {
                    1.. => min.checked_mul(factor)?,
                    _ => min.saturating_mul(factor),
                };
                let last = match max {
                    0.. => max.saturating_mul(factor).saturating_add(most),
                    // The product is a multiple of `factor`, so this cannot overflow.
                    _ => max.checked_mul(factor)? + most,
                };
                Self::new(first, last)
            }
            (Operator::Shl | Operator::Shr, false) if other != 0 => self.shifts(op, other),
            (Operator::Div, false) => {
                let quotients = if other < 0 { self.negated() } else { self };
                let positive = quotients.divisors(other.abs())?;
                let negative = quotients.negated().divisors(other.abs())?;
                let negative = if negative.is_empty() {
                    negative
                } else {
                    negative.negated()
                };
                return Some([positive, negative]);
            }
            _ => return None,
        };
        Some([range, Self::EMPTY])
    }

    /// The distances by which `op` shifts `number`, which is not 0, into this range.
    #[cfg_attr(kani, kani::requires(self.is_valid() && number != 0 && matches!(op, Operator::Shl | Operator::Shr)))]
    #[cfg_attr(kani, kani::ensures(|range| range.is_valid() && (range.is_empty() || range.min >= 0)))]
    #[cfg_attr(kani, kani::ensures(|range| proofs::shifts_into(*range, self, op, number)))]
    fn shifts(self, op: Operator, number: i128) -> Self {
        // With the distance, the results only grow or only shrink. Too far is an error.
        let grows = (op == Operator::Shl) == (number > 0);
        let result = |distance| op.apply(number, distance);
        let first = first_distance(|distance| match result(distance) {
            Ok(result) if grows => result >= self.min,
            Ok(result) => result <= self.max,
            Err(_) => true,
        });
        let after = first_distance(|distance| match result(distance) {
            Ok(result) if grows => result > self.max,
            Ok(result) => result < self.min,
            Err(_) => true,
        });
        match (first, after) {
            (None, _) => Self::EMPTY,
            (Some(first), Some(after)) => Self::new(first, after - 1),
            // Nothing changes after the last bit.
            (Some(first), None) => Self::new(first, i128::MAX),
        }
    }

    /// The positive divisors for which `dividend`, which is not negative, gives a quotient
    /// in this range.
    #[cfg_attr(kani, kani::requires(self.is_valid() && dividend >= 0))]
    #[cfg_attr(kani, kani::ensures(|range| range.map_or(true, |range| range.is_valid() && range.min > 0)))]
    fn divisors(self, dividend: i128) -> Option<Self> {
        if self.max < 0 {
            return Some(Self::EMPTY);
        }
        let min = match self.max.checked_add(1) {
            Some(above) => (dividend / above).checked_add(1)?,
            None => 1,
        };
        let max = if self.min > 0 {
            dividend / self.min
        } else {
            i128::MAX
        };
        Some(Self::new(min, max))
    }
}

/// The first number below 128 for which `test` is true, if it stays true from there on.
fn first_distance(test: impl Fn(i128) -> bool) -> Option<i128> {
    let mut first = 0;
    for step in [64, 32, 16, 8, 4, 2, 1] {
        if !test(first + step - 1) {
            first += step;
        }
    }
    test(first).then_some(first)
}

/// The body of the branch that applies, if any.
pub(super) fn active<'a>(
    branches: &'a [Branch],
    scope: &Scope,
) -> Result<&'a [Node], &'static str> {
    for branch in branches {
        let applies = match &branch.condition {
            Some(condition) => condition.evaluate(scope)? != 0,
            None => true,
        };
        if applies {
            return Ok(&branch.body);
        }
    }
    Ok(&[])
}

#[derive(Debug)]
pub(super) struct FieldPlan {
    pub name: NameId,
    /// The position among all fields of the scheme, in declaration order.
    pub number: usize,
    pub ty: TypePlan,
    pub default: Option<Value>,
    /// The default of an integer, bit or enum field.
    pub default_integer: Option<i128>,
    /// Whether the value is always the default.
    pub constant: bool,
    /// The offset in the region, if the field does not follow the one before it.
    pub offset: Option<Expr>,
    /// Whether a size in the type depends on other fields.
    pub dynamic: bool,
    /// Whether this starts a run of bit fields and arrays of bit types, at a new byte.
    pub new_run: bool,
    /// The slot for the value of an integer, bit or enum field.
    pub slot: Option<usize>,
    /// What expressions need from a scheme, an array or a string, if they need something.
    pub kept: Option<Box<Kept>>,
    /// Whether `kept` has calculated variables, also those of the elements of an array.
    pub has_variables: bool,
}

#[derive(Debug, Default)]
pub(super) struct Kept {
    /// For a scheme field, also in a region: pairs of a slot in that scheme and a slot in this one.
    pub exports: Vec<(usize, usize)>,
    /// For an array, also in a region: the slots for lists of its values. If the elements
    /// are schemes, also the slot there that has the value.
    pub collects: Vec<(Option<usize>, usize)>,
    /// For a string, also in a region: pairs of a base and a slot for the number in the text.
    pub numbers: Vec<(u32, usize)>,
    /// Those of the slots that are for calculated variables of a scheme. The caller does not
    /// have to give them.
    pub variables: Vec<usize>,
    /// For an array, also in a region: the slots for the number of its elements.
    pub counts: Vec<usize>,
}

#[derive(Debug, Clone)]
pub(super) enum TypePlan {
    Integer(IntegerType),
    Varint(VarintType),
    Float {
        bits: u8,
        endian: Endian,
    },
    /// A bit type with this many bits.
    Bit(u8),
    /// A bit type whose size or value decides how many bits it has.
    Bits(BitNumber),
    /// A scheme and the values of its parameters.
    Scheme(usize, Vec<Expr>),
    Enum(EnumId, BaseType),
    Array {
        element: Box<TypePlan>,
        size: SizePlan,
    },
    String {
        encoding: Encoding,
        size: SizePlan,
    },
    /// A region. Only the type of a field, not of an element or inside another region.
    Sized {
        inner: Box<TypePlan>,
        size: SizePlan,
    },
    /// A calculated variable, which takes no bytes. Only the type of a field.
    Variable(Expr),
}

/// A number in a run of bits.
#[derive(Debug, Clone)]
pub(super) enum BitNumber {
    Sized {
        signed: bool,
        size: SizePlan,
    },
    /// The number of 0 bits before the next 1.
    Unary,
    /// A Rice code with this many bits after the unary part.
    Rice(SizePlan),
}

impl BitNumber {
    pub fn size(&self) -> Option<&SizePlan> {
        match self {
            Self::Sized { size, .. } | Self::Rice(size) => Some(size),
            Self::Unary => None,
        }
    }

    /// A lower bound of the bits it takes if its size is `size`.
    pub fn min_bits(&self, size: u64) -> u64 {
        match self {
            Self::Sized { .. } => size,
            Self::Unary => 1,
            Self::Rice(_) => size.saturating_add(1),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum SizePlan {
    Fixed(u64),
    /// The slot and the path of the size field.
    Slot(usize, String),
    /// A calculation and how the schema writes it.
    Expression(Expr, String),
    /// Like `Expression`, but it depends on the end of the region. Then it cannot be
    /// evaluated while writing.
    Measured(Expr, String),
    /// Everything up to the end of the region.
    Rest,
    /// A condition on the slots of the last element, which is a scheme, and how the
    /// schema writes it. The last value tells whether it depends on the end of the region.
    Until(Expr, String, bool),
    /// A string up to a zero.
    UntilZero,
}

/// The type of something that can be computed from a calculated variable.
#[derive(Debug, Clone, Copy)]
pub(super) enum Part {
    Bits(u8),
    Number(BaseType),
    Member(EnumId, BaseType),
    Variable,
}

impl Part {
    fn of(ty: &TypePlan) -> Option<Self> {
        match ty {
            TypePlan::Bit(bits) => Some(Self::Bits(*bits)),
            TypePlan::Integer(ty) => Some(Self::Number(BaseType::Integer(*ty))),
            TypePlan::Varint(ty) => Some(Self::Number(BaseType::Varint(*ty))),
            TypePlan::Enum(id, ty) => Some(Self::Member(*id, *ty)),
            TypePlan::Variable(_) => Some(Self::Variable),
            _ => None,
        }
    }

    /// Whether the type can have this value.
    pub fn fits(self, value: i128) -> bool {
        match self {
            Self::Bits(bits) => value >= 0 && value >> bits == 0,
            Self::Number(ty) | Self::Member(_, ty) => ty.min() <= value && value <= ty.max(),
            Self::Variable => variable::fits(value),
        }
    }

    /// How many bits a value takes in the data. It has to fit the type.
    pub fn bits(self, value: i128) -> u64 {
        match self {
            Self::Bits(bits) => bits.into(),
            Self::Number(BaseType::Integer(ty)) | Self::Member(_, BaseType::Integer(ty)) => {
                ty.bits.into()
            }
            Self::Number(BaseType::Varint(ty)) | Self::Member(_, BaseType::Varint(ty)) => {
                varint::write(value, ty).1 as u64 * 8
            }
            // Its scheme takes at least a byte.
            Self::Variable => 8,
        }
    }
}

/// What a slot holds.
#[derive(Debug, Clone)]
pub(super) struct SlotPlan {
    /// The field, as the names on the path to it. Empty for a parameter.
    pub path: Vec<NameId>,
    /// If the field is an array: the path in each element to the values, which is empty
    /// unless the elements are schemes.
    pub element: Option<Vec<NameId>>,
    /// The position of each of them in its scheme, for the declaration order.
    pub numbers: Vec<usize>,
    /// For a field whose type is an enum.
    pub enumeration: Option<EnumId>,
    pub default: Option<i128>,
    /// Whether a size depends on it, so that it may have to be computed when writing.
    pub in_size: bool,
    /// The base, if this is the number in the text of a string.
    pub number: Option<u32>,
    /// Whether this is the number of elements of an array.
    pub count: bool,
    /// Whether this is a calculated variable.
    pub calculated: bool,
    /// Its type, if it can be computed from a variable.
    pub part: Option<Part>,
    /// Whether the calculation of a variable uses it, or a condition for a part of it, so that
    /// it may have to be computed from the variable when writing.
    pub in_calculation: bool,
}

impl SlotPlan {
    fn part_is_variable(&self) -> bool {
        matches!(self.part, Some(Part::Variable))
    }
}

impl Program {
    /// Compiles a schema that [`load`](crate::load) or [`parse_str`](crate::parse_str)
    /// returned. Panics when its parts were replaced so that names no longer resolve.
    pub fn new(schema: &SchemaCollection) -> Self {
        let mut compiler = Compiler::new(schema);
        let bodies = schema.schemes.iter().enumerate();
        let bodies: Vec<_> = bodies
            .map(|(id, scheme)| compiler.scheme_body(id, &scheme.body))
            .collect();
        // Later schemes may ask for values of earlier ones, so the slots are only
        // complete now.
        let mut schemes = Vec::new();
        let mut origins = Vec::new();
        for (id, mut body) in bodies.into_iter().enumerate() {
            let slots = &compiler.slots[id];
            let mut origin = HashMap::new();
            set_slots(&mut body, slots, &mut 0, &mut origin);
            origins.push(origin);
            let mut dynamic = false;
            each_field(&body, &mut |field| {
                dynamic |= field.dynamic || field.offset.is_some();
            });
            let previous = slots.iter().filter(|((field, _), _)| *field == PREVIOUS);
            let previous = previous.filter_map(|((_, from), slot)| Some(((*from)?, *slot)));
            schemes.push(SchemePlan {
                name: compiler.scheme_names[id].to_string(),
                body,
                slots: slots.len(),
                previous: previous.collect(),
                packed: compiler.packed[id],
                min_bits: 0,
                slot_plans: Vec::new(),
                parameters: compiler.parameters(id).len(),
                dynamic,
                plain_sizes: None,
                variables: Vec::new(),
                is_flat: false,
                parts: Vec::new(),
                min_size: 0,
                fixed_levels: None,
            });
        }
        let slot_plans = slot_plans(&schemes, &origins);
        for (scheme, plans) in schemes.iter_mut().zip(slot_plans) {
            each_field_mut(&mut scheme.body, &mut |field| {
                field.has_variables = field.kept.as_ref().is_some_and(|kept| {
                    let mut slots = kept.slots();
                    slots.any(|slot| plans[slot].calculated)
                });
                if let Some(kept) = &mut field.kept {
                    let slots = kept.exports.iter().map(|e| e.1);
                    let variables = slots.filter(|slot| plans[*slot].part_is_variable());
                    kept.variables = variables.collect();
                }
            });
            let mut optional = HashSet::new();
            each_field_mut(&mut scheme.body, &mut |field| {
                if let TypePlan::Variable(e) = &field.ty {
                    e.each_optional(&mut |slot| {
                        optional.insert(slot);
                    });
                }
            });
            set_optional(&mut scheme.body, &optional, &mut Vec::new());
            each_field(&scheme.body, &mut |field| {
                if let TypePlan::Variable(_) = field.ty {
                    scheme.variables.push((field.name, field.slot));
                }
            });
            let slots = plans.iter().enumerate();
            let parts = slots.filter(|(_, plan)| plan.in_calculation && !plan.calculated);
            scheme.parts = parts.map(|(slot, _)| slot).collect();
            scheme.slot_plans = plans;
        }
        set_plain_sizes(&mut schemes);
        set_flat(&mut schemes);
        set_sizes(&mut schemes);
        let enums = schema.enums.iter().map(|e| {
            let members = e.values.iter().enumerate();
            let mut by_value: Vec<_> = members.map(|(i, m)| (m.value, i)).collect();
            by_value.sort_unstable();
            by_value.dedup_by_key(|m| m.0);
            EnumPlan {
                name: e.name.clone(),
                members: e.values.iter().map(|m| (m.name.clone(), m.value)).collect(),
                by_value,
            }
        });
        Self {
            enums: enums.collect(),
            schemes,
            name_ids: compiler
                .name_ids
                .iter()
                .map(|(name, &id)| (name.to_string(), id))
                .collect(),
            names: compiler.names,
            parameters: schema
                .schemes
                .iter()
                .map(|s| s.parameters.clone())
                .collect(),
            scheme_ids: schema
                .schemes
                .iter()
                .enumerate()
                .map(|(id, s)| (s.name.clone(), id))
                .collect(),
        }
    }

    pub(super) fn scheme(&self, name: &str) -> Option<usize> {
        self.scheme_ids.get(name).copied()
    }

    pub(super) fn parameters(&self, scheme: usize) -> &[String] {
        &self.parameters[scheme]
    }

    pub(super) fn name_id(&self, name: &str) -> Option<NameId> {
        self.name_ids.get(name).copied()
    }

    /// The members of every enum, as pairs of a path like `PacketType.LOGIN` and a
    /// value. An [`EnumId`] is an index into this list.
    pub fn enum_members(&self) -> impl Iterator<Item = Vec<(String, i128)>> + '_ {
        self.enums.iter().map(|e| {
            let members = e.members.iter();
            members
                .map(|(name, value)| (format!("{}.{name}", e.name), *value))
                .collect()
        })
    }

    /// Every field name in the schema. A [`NameId`] is an index into this list.
    pub fn names(&self) -> &[String] {
        &self.names
    }
}

/// A value that is needed later: a field of the scheme, by its number, and for a
/// scheme field the slot in that scheme. For the number in a string, the base. For the
/// number of elements of an array, [`COUNT`].
type Need = (usize, Option<usize>);

const COUNT: usize = usize::MAX;
/// Stands for a field in a [`Need`] of something from the array element before. What follows
/// is the slot that has it there.
const PREVIOUS: usize = usize::MAX / 2;

/// A name, and the number and the type of its field.
type Declared<'a> = (&'a str, (usize, &'a Type));

/// What parameters and variables look like to the expressions that use them.
static NUMBER: Type = Type::Bit { bits: 64 };

struct Compiler<'a> {
    schema: &'a SchemaCollection,
    scheme_ids: HashMap<&'a str, usize>,
    scheme_names: Vec<&'a str>,
    enum_ids: HashMap<&'a str, EnumId>,
    /// Whether each scheme is packed.
    packed: Vec<bool>,
    /// For each scheme, its unconditional fields and variables with their numbers and types.
    fields: Vec<HashMap<&'a str, (usize, &'a Type)>>,
    /// For each scheme, the slot of each need.
    slots: Vec<HashMap<Need, usize>>,
    names: Vec<String>,
    name_ids: HashMap<&'a str, NameId>,
}

/// The fields that an expression can refer to, with their numbers and types.
#[derive(Default)]
struct Names<'a> {
    always: HashMap<&'a str, (usize, &'a Type)>,
    /// Those of the conditional blocks before the expression, which may not be there.
    /// Several branches can have the same name.
    sometimes: HashMap<&'a str, Vec<(usize, &'a Type)>>,
}

impl<'a> Compiler<'a> {
    fn new(schema: &'a SchemaCollection) -> Self {
        let scheme_names: Vec<_> = schema.schemes.iter().map(|s| s.name.as_str()).collect();
        let fields = schema.schemes.iter().map(|scheme| {
            let mut fields = HashMap::new();
            let mut number = 0;
            for item in &scheme.body.items {
                match item {
                    Item::Field(field) => {
                        fields.insert(field.name.as_str(), (number, &field.ty));
                        number += 1;
                    }
                    Item::Variable(variable) => {
                        fields.insert(variable.name.as_str(), (number, &NUMBER));
                        number += 1;
                    }
                    Item::Conditional(conditional) => number += count_fields(conditional),
                    Item::Endian(_) => {}
                }
            }
            fields
        });
        let enums = schema.enums.iter().enumerate();
        // Parameters get the first slots, with numbers that no field has.
        let slots = schema.schemes.iter().map(|scheme| {
            let parameters = 0..scheme.parameters.len();
            parameters.map(|i| ((usize::MAX - i, None), i)).collect()
        });
        Self {
            schema,
            scheme_ids: scheme_names
                .iter()
                .enumerate()
                .map(|(i, &n)| (n, i))
                .collect(),
            enum_ids: enums.map(|(i, e)| (e.name.as_str(), i)).collect(),
            packed: schema.schemes.iter().map(|s| s.packed).collect(),
            fields: fields.collect(),
            slots: slots.collect(),
            scheme_names,
            names: Vec::new(),
            name_ids: HashMap::new(),
        }
    }

    fn name(&mut self, name: &'a str) -> NameId {
        *self.name_ids.entry(name).or_insert_with(|| {
            self.names.push(name.to_string());
            self.names.len() - 1
        })
    }

    fn scheme_body(&mut self, scheme: usize, body: &'a Body) -> Vec<Node> {
        let parameters = self.parameters(scheme).iter().enumerate();
        let parameters = parameters.map(|(i, name)| (name.as_str(), (usize::MAX - i, &NUMBER)));
        let mut scope = Names {
            always: parameters.collect(),
            ..Names::default()
        };
        self.body(scheme, body, &mut scope, &mut 0, &mut Vec::new())
    }

    fn parameters(&self, scheme: usize) -> &'a [String] {
        &self.schema.schemes[self.scheme_names[scheme]].parameters
    }

    /// Adds the names of all fields and variables to `declared`.
    fn body(
        &mut self,
        scheme: usize,
        body: &'a Body,
        scope: &mut Names<'a>,
        number: &mut usize,
        declared: &mut Vec<Declared<'a>>,
    ) -> Vec<Node> {
        let mut nodes = Vec::new();
        let mut added: Vec<Declared> = Vec::new();
        let mut in_branches: Vec<Declared> = Vec::new();
        // A packed scheme can start and go on in a run that came before. It notes where a run
        // has ended.
        let packed = self.packed[scheme];
        // Whether the last item was a bit field or an array of a bit type.
        let mut in_run = packed;
        for item in &body.items {
            match item {
                Item::Field(field) => {
                    let ty = self.field_type(scheme, &field.ty, scope);
                    let is_bits = self.is_bits(&ty);
                    let offset = field.offset.as_ref();
                    let offset = offset.map(|e| self.operand(scheme, e, scope));
                    let new_run = is_bits && (!in_run || offset.is_some());
                    let ends_run = packed && !is_bits && offset.is_none();
                    in_run = packed || (is_bits && offset.is_none());
                    scope.always.insert(&field.name, (*number, &field.ty));
                    added.push((&field.name, (*number, &field.ty)));
                    *number += 1;
                    nodes.push(Node::Field(FieldPlan {
                        name: self.name(&field.name),
                        number: 0,
                        dynamic: ty.has_dynamic_size(),
                        ty,
                        constant: field.constant,
                        offset,
                        default_integer: match &field.default {
                            Some(Value::Integer(value)) => Some(*value),
                            Some(Value::EnumMember(m)) => {
                                Some(self.schema.enums[&m.enum_name].values[&m.member].value)
                            }
                            _ => None,
                        },
                        default: field.default.clone(),
                        new_run,
                        slot: None,
                        kept: None,
                        has_variables: false,
                    }));
                    if ends_run {
                        nodes.push(Node::Align);
                    }
                }
                // This does not end a run of bits.
                Item::Variable(variable) => {
                    let e = self.operand(scheme, &variable.value, scope);
                    scope.always.insert(&variable.name, (*number, &NUMBER));
                    added.push((&variable.name, (*number, &NUMBER)));
                    *number += 1;
                    let plan = FieldPlan {
                        name: self.name(&variable.name),
                        number: 0,
                        ty: TypePlan::Variable(e),
                        default: None,
                        default_integer: None,
                        constant: false,
                        offset: None,
                        dynamic: false,
                        new_run: false,
                        slot: None,
                        kept: None,
                        has_variables: false,
                    };
                    nodes.push(if variable.is_hidden() {
                        Node::Hidden(plan)
                    } else {
                        Node::Field(plan)
                    });
                }
                Item::Endian(endian) => {
                    in_run = packed;
                    nodes.push(Node::Endian(*endian));
                    if packed {
                        nodes.push(Node::Align);
                    }
                }
                Item::Conditional(conditional) => {
                    in_run = packed;
                    let mut branches = Vec::new();
                    let mut in_chain = Vec::new();
                    for block in &conditional.branches {
                        let condition = block.condition.as_ref();
                        let condition = condition.map(|c| self.condition(scheme, c, scope));
                        let body = self.body(scheme, &block.body, scope, number, &mut in_chain);
                        let measured = condition.as_ref().is_some_and(Expr::is_measured);
                        let text = |c: &Expression| show_condition(c);
                        branches.push(Branch {
                            condition,
                            measured: block.condition.as_ref().filter(|_| measured).map(text),
                            optional: Vec::new(),
                            body,
                        });
                    }
                    for &(name, field) in &in_chain {
                        scope.sometimes.entry(name).or_default().push(field);
                    }
                    in_branches.extend(in_chain);
                    nodes.push(Node::Conditional(branches));
                }
            }
        }
        for (name, _) in &added {
            scope.always.remove(name);
        }
        for (name, _) in &in_branches {
            scope.sometimes.remove(name);
        }
        declared.extend(added);
        declared.extend(in_branches);
        nodes
    }

    /// Whether this is a bit type, a packed scheme or an array of them.
    fn is_bits(&self, ty: &TypePlan) -> bool {
        match ty {
            TypePlan::Bit(_) | TypePlan::Bits(_) => true,
            TypePlan::Array { element, .. } => self.is_bits(element),
            TypePlan::Scheme(id, _) => self.packed[*id],
            _ => false,
        }
    }

    fn field_type(&mut self, scheme: usize, ty: &Type, scope: &Names<'a>) -> TypePlan {
        match ty {
            Type::Integer(integer) => TypePlan::Integer(*integer),
            Type::Varint(varint) => TypePlan::Varint(*varint),
            &Type::Float { bits, endian } => TypePlan::Float { bits, endian },
            &Type::Bit { bits } => TypePlan::Bit(bits),
            Type::SizedBit { signed, size } => TypePlan::Bits(BitNumber::Sized {
                signed: *signed,
                size: self.size(scheme, size, scope),
            }),
            Type::Unary => TypePlan::Bits(BitNumber::Unary),
            Type::Rice { size } => TypePlan::Bits(BitNumber::Rice(self.size(scheme, size, scope))),
            Type::Scheme { name, arguments } => TypePlan::Scheme(
                self.scheme_ids[name.as_str()],
                arguments
                    .iter()
                    .map(|e| self.operand(scheme, e, scope))
                    .collect(),
            ),
            Type::Enum(name) => TypePlan::Enum(
                self.enum_ids[name.as_str()],
                self.schema.enums[name].base_type,
            ),
            Type::Array { element, size } => {
                let element = Box::new(self.field_type(scheme, element, scope));
                let size = match (size, &*element) {
                    (Size::Until(condition), &TypePlan::Scheme(id, _)) => {
                        // The condition refers to the fields of the element.
                        let fields = Names {
                            always: self.fields[id].clone(),
                            ..Names::default()
                        };
                        let text = show_condition(condition);
                        let condition = self.condition(id, condition, &fields);
                        let measured = condition.is_measured();
                        SizePlan::Until(condition, text, measured)
                    }
                    _ => self.size(scheme, size, scope),
                };
                TypePlan::Array { element, size }
            }
            Type::Sized { inner, size } => TypePlan::Sized {
                inner: Box::new(self.field_type(scheme, inner, scope)),
                size: self.size(scheme, size, scope),
            },
            Type::String { encoding, size } => TypePlan::String {
                encoding: *encoding,
                size: self.size(scheme, size, scope),
            },
        }
    }

    fn size(&mut self, scheme: usize, size: &Size, scope: &Names<'a>) -> SizePlan {
        let operand = match size {
            Size::Fixed(size) => return SizePlan::Fixed(*size),
            Size::Field(field) => {
                let first = scope.always[field.segments[0].as_str()];
                let slot = self.slot(scheme, first, &field.segments[1..], None);
                return SizePlan::Slot(slot, field.path());
            }
            Size::Expression(e) => Operand::Expression(e.clone()),
            Size::Element(element) => Operand::Element(element.clone()),
            Size::Function(function) => Operand::Function(*function),
            Size::Count(array) => Operand::Count(array.clone()),
            Size::Rest => return SizePlan::Rest,
            Size::UntilZero => return SizePlan::UntilZero,
            Size::Until(_) => unreachable!("only arrays of schemes have a condition"),
        };
        let e = self.operand(scheme, &operand, scope);
        if e.is_measured() {
            SizePlan::Measured(e, show(&operand))
        } else {
            SizePlan::Expression(e, show(&operand))
        }
    }

    fn condition(&mut self, scheme: usize, e: &Expression, scope: &Names<'a>) -> Expr {
        // Long calculations are deep on the left side, so this is not a recursion there.
        let mut chain = vec![e];
        let mut first = &e.left;
        while let Operand::Expression(e) = first {
            chain.push(e);
            first = &e.left;
        }
        let mut left = self.operand(scheme, first, scope);
        for e in chain.into_iter().rev() {
            let right = self.operand(scheme, &e.right, scope);
            left = Expr::Binary(Box::new(left), e.op, Box::new(right));
        }
        left
    }

    fn operand(&mut self, scheme: usize, operand: &Operand, scope: &Names<'a>) -> Expr {
        match operand {
            Operand::Expression(e) => self.condition(scheme, e, scope),
            _ => self.single_operand(scheme, operand, scope),
        }
    }

    /// Like [`operand`](Self::operand), for everything but an operator with two sides. It is
    /// apart because it needs more of the stack.
    #[inline(never)]
    fn single_operand(&mut self, scheme: usize, operand: &Operand, scope: &Names<'a>) -> Expr {
        match operand {
            Operand::Expression(_) => self.operand(scheme, operand, scope),
            Operand::Field(field) => self.reference(field, scope, |compiler, first| {
                let slot = compiler.slot(scheme, first, &field.segments[1..], None);
                (slot, Expr::Slot(slot))
            }),
            Operand::Number(TextNumber { text, base }) => {
                self.reference(text, scope, |compiler, first| {
                    let base = Some(*base as usize);
                    let slot = compiler.slot(scheme, first, &text.segments[1..], base);
                    (slot, Expr::Number(slot))
                })
            }
            Operand::Count(array) => self.reference(array, scope, |compiler, first| {
                let slot = compiler.slot(scheme, first, &array.segments[1..], Some(COUNT));
                (slot, Expr::Slot(slot))
            }),
            Operand::Previous(previous) => {
                let Previous { field, first } = &**previous;
                let own = self.fields[scheme][field.segments[0].as_str()];
                let from = self.slot(scheme, own, &field.segments[1..], None);
                let slots = &mut self.slots[scheme];
                let next = slots.len();
                let slot = *slots.entry((PREVIOUS, Some(from))).or_insert(next);
                let first = self.operand(scheme, first, scope);
                Expr::Optional(slot, Box::new([Expr::Slot(slot), first]))
            }
            Operand::Choice(choice) => {
                let Choice {
                    condition,
                    then,
                    otherwise,
                } = &**choice;
                let parts = [condition, then, otherwise];
                Expr::Choice(Box::new(parts.map(|e| self.operand(scheme, e, scope))))
            }
            Operand::Element(element) => {
                let ElementReference {
                    array,
                    index,
                    member,
                } = &**element;
                let index = self.operand(scheme, index, scope);
                let member = member.iter().flat_map(|m| &m.segments);
                let rest: Vec<_> = array.segments[1..].iter().chain(member).cloned().collect();
                self.reference(array, scope, |compiler, first| {
                    let slot = compiler.slot(scheme, first, &rest, None);
                    (slot, Expr::Element(slot, Box::new(index.clone())))
                })
            }
            Operand::Function(function) => Expr::Function(*function),
            Operand::EnumMember(m) => {
                Expr::Constant(self.schema.enums[&m.enum_name].values[&m.member].value)
            }
            Operand::Integer(value) => Expr::Constant(*value),
        }
    }

    /// An expression for the field that the first name on a path refers to. `compile` makes
    /// it for a field with this number and type, and returns it with its slot.
    fn reference(
        &mut self,
        field: &FieldReference,
        scope: &Names<'a>,
        mut compile: impl FnMut(&mut Self, (usize, &'a Type)) -> (usize, Expr),
    ) -> Expr {
        let name = field.segments[0].as_str();
        if let Some(first) = scope.always.get(name) {
            return compile(self, *first).1;
        }
        let none = Expr::Problem("it uses a field that is not there");
        let fields = scope.sometimes[name].iter();
        fields.rfold(none, |otherwise, first| {
            let (slot, field) = compile(self, *first);
            Expr::Optional(slot, Box::new([field, otherwise]))
        })
    }

    /// The slot in `scheme` for the field at the end of a path. `first` is the number and
    /// the type of the first field, and `rest` the names after it. `part` is for something
    /// else than the value: the base for the number in a string, or [`COUNT`].
    fn slot(
        &mut self,
        scheme: usize,
        (number, mut ty): (usize, &'a Type),
        rest: &[String],
        part: Option<usize>,
    ) -> usize {
        // The scheme and the field number of every step on the path.
        let mut steps = vec![(scheme, number)];
        for segment in rest {
            while let Type::Sized { inner, .. } | Type::Array { element: inner, .. } = ty {
                ty = inner;
            }
            let Type::Scheme { name, .. } = ty else {
                unreachable!("the loader checks that only schemes have `{segment}`");
            };
            let id = self.scheme_ids[name.as_str()];
            let (number, next) = self.fields[id][segment.as_str()];
            steps.push((id, number));
            ty = next;
        }
        let mut inner = part;
        for (scheme, number) in steps.into_iter().rev() {
            let slots = &mut self.slots[scheme];
            let next = slots.len();
            inner = Some(*slots.entry((number, inner)).or_insert(next));
        }
        inner.expect("a path has at least one segment")
    }
}

fn count_fields(conditional: &Conditional) -> usize {
    let items = conditional.branches.iter().flat_map(|b| &b.body.items);
    let counts = items.map(|item| match item {
        Item::Field(_) | Item::Variable(_) => 1,
        Item::Endian(_) => 0,
        Item::Conditional(inner) => count_fields(inner),
    });
    counts.sum()
}

/// Where a slot gets its value.
enum Origin {
    Field(SlotPlan),
    /// The name and number of a field, its scheme and the slot there.
    Inner(NameId, usize, usize, usize),
    /// The name and number of an array. If its elements are schemes, the scheme and the
    /// slot there. If they are enums, the enum.
    List(NameId, usize, Option<(usize, usize)>, Option<EnumId>),
}

/// Numbers the fields in the same order as the compiler and gives them their slots.
fn set_slots(
    body: &mut [Node],
    slots: &HashMap<Need, usize>,
    number: &mut usize,
    origins: &mut HashMap<usize, Origin>,
) {
    let mut by_field: HashMap<usize, Vec<(Option<usize>, usize)>> = HashMap::new();
    for (&(field, inner), &slot) in slots {
        by_field.entry(field).or_default().push((inner, slot));
    }
    let mut visit = |field: &mut FieldPlan| {
        field.number = *number;
        for &(inner, slot) in by_field.get(number).into_iter().flatten() {
            let origin = match (inner, field.ty.unwrap_sized()) {
                (Some(inner), &TypePlan::Scheme(id, _)) => {
                    field
                        .kept
                        .get_or_insert_default()
                        .exports
                        .push((inner, slot));
                    Origin::Inner(field.name, *number, id, inner)
                }
                (Some(COUNT), TypePlan::Array { .. }) => {
                    field.kept.get_or_insert_default().counts.push(slot);
                    Origin::Field(SlotPlan {
                        path: vec![field.name],
                        element: None,
                        numbers: vec![*number],
                        enumeration: None,
                        default: None,
                        in_size: false,
                        number: None,
                        count: true,
                        calculated: false,
                        part: None,
                        in_calculation: false,
                    })
                }
                (inner, TypePlan::Array { element, .. }) => {
                    field
                        .kept
                        .get_or_insert_default()
                        .collects
                        .push((inner, slot));
                    let (scheme, enumeration) = match **element {
                        TypePlan::Scheme(id, _) => (Some(id), None),
                        TypePlan::Enum(id, _) => (None, Some(id)),
                        _ => (None, None),
                    };
                    Origin::List(field.name, *number, scheme.zip(inner), enumeration)
                }
                (Some(base), TypePlan::String { .. }) => {
                    let base = base as u32;
                    field
                        .kept
                        .get_or_insert_default()
                        .numbers
                        .push((base, slot));
                    Origin::Field(SlotPlan {
                        path: vec![field.name],
                        element: None,
                        numbers: vec![*number],
                        enumeration: None,
                        default: match &field.default {
                            Some(Value::String(text)) => Some(variable::text_slot(text, base)),
                            _ => None,
                        },
                        in_size: false,
                        number: Some(base),
                        count: false,
                        calculated: false,
                        part: None,
                        in_calculation: false,
                    })
                }
                (_, ty) => {
                    let calculated = matches!(ty, TypePlan::Variable(_));
                    field.slot = Some(slot);
                    let enumeration = match ty {
                        TypePlan::Enum(id, _) => Some(*id),
                        _ => None,
                    };
                    Origin::Field(SlotPlan {
                        path: vec![field.name],
                        element: None,
                        numbers: vec![*number],
                        enumeration,
                        default: field.default_integer,
                        in_size: false,
                        number: None,
                        count: false,
                        calculated,
                        // A constant always has its value.
                        part: Part::of(ty).filter(|_| !field.constant),
                        in_calculation: false,
                    })
                }
            };
            origins.insert(slot, origin);
        }
        *number += 1;
    };
    each_field_mut(body, &mut visit);
}

/// Also visits the variables that are not part of the value.
fn each_field_mut(body: &mut [Node], visit: &mut impl FnMut(&mut FieldPlan)) {
    for node in body {
        match node {
            Node::Field(field) | Node::Hidden(field) => visit(field),
            Node::Endian(_) | Node::Align => {}
            Node::Conditional(branches) => {
                for branch in branches {
                    each_field_mut(&mut branch.body, visit);
                }
            }
        }
    }
}

pub(super) fn each_field<'a>(body: &'a [Node], visit: &mut impl FnMut(&'a FieldPlan)) {
    for node in body {
        match node {
            Node::Field(field) => visit(field),
            Node::Hidden(_) | Node::Endian(_) | Node::Align => {}
            Node::Conditional(branches) => {
                for branch in branches {
                    each_field(&branch.body, visit);
                }
            }
        }
    }
}

/// Calls `visit` with the calculations of all variables.
fn each_calculation(body: &[Node], visit: &mut impl FnMut(&Expr)) {
    for node in body {
        match node {
            Node::Field(field) | Node::Hidden(field) => {
                if let TypePlan::Variable(e) = &field.ty {
                    visit(e);
                }
            }
            Node::Endian(_) | Node::Align => {}
            Node::Conditional(branches) => {
                for branch in branches {
                    each_calculation(&branch.body, visit);
                }
            }
        }
    }
}

/// Adds the slots in the conditions that decide whether variables and the slots in `optional`
/// are there. Returns whether the body has any of them.
fn add_conditions(body: &[Node], optional: &HashSet<usize>, found: &mut HashSet<usize>) -> bool {
    let mut any = false;
    for node in body {
        any |= match node {
            Node::Field(field) | Node::Hidden(field) => {
                let kept = field.kept.iter().flat_map(|kept| kept.slots());
                let mut slots = field.slot.into_iter().chain(kept);
                matches!(field.ty, TypePlan::Variable(_)) || slots.any(|s| optional.contains(&s))
            }
            Node::Endian(_) | Node::Align => false,
            Node::Conditional(branches) => {
                let mut decides = false;
                for branch in branches {
                    decides |= add_conditions(&branch.body, optional, found);
                }
                let conditions = branches.iter().flat_map(|branch| &branch.condition);
                for condition in conditions.filter(|_| decides) {
                    condition.each_slot(&mut |slot| {
                        found.insert(slot);
                    });
                }
                decides
            }
        };
    }
    any
}

/// Sets [`Branch::optional`]. Adds the slots of everything in the body that are in
/// `optional` to `found`.
fn set_optional(body: &mut [Node], optional: &HashSet<usize>, found: &mut Vec<usize>) {
    for node in body {
        match node {
            Node::Field(field) | Node::Hidden(field) => {
                let kept = field.kept.iter().flat_map(|kept| kept.slots());
                found.extend(
                    field
                        .slot
                        .into_iter()
                        .chain(kept)
                        .filter(|s| optional.contains(s)),
                );
            }
            Node::Endian(_) | Node::Align => {}
            Node::Conditional(branches) => {
                for branch in branches {
                    set_optional(&mut branch.body, optional, &mut branch.optional);
                    found.extend(&branch.optional);
                }
            }
        }
    }
}

/// Sets [`SchemePlan::plain_sizes`].
fn set_plain_sizes(schemes: &mut [SchemePlan]) {
    let plain = schemes.iter().map(|scheme| {
        let mut names = HashMap::new();
        each_field(&scheme.body, &mut |field| {
            *names.entry(field.name).or_insert(0) += 1;
        });
        let mut plain = true;
        let mut fields = Vec::new();
        each_field(&scheme.body, &mut |field| {
            plain &= field.offset.is_none() && !matches!(field.ty, TypePlan::Sized { .. });
            if field.dynamic {
                plain &= names[&field.name] == 1 && field.default.is_none();
                fields.push((field.name, field.ty.clone()));
            }
            field.ty.each_size(&mut |size| {
                plain &= match size {
                    SizePlan::Slot(slot, _) => !scheme.slot_plans[*slot].calculated,
                    _ => false,
                };
            });
        });
        plain.then_some(fields)
    });
    let plain: Vec<_> = plain.collect();
    for (scheme, fields) in schemes.iter_mut().zip(plain) {
        scheme.plain_sizes = fields;
    }
    // An inner scheme that has to look ahead needs to know which values the caller gives.
    loop {
        let needs_more = |scheme: &SchemePlan| {
            let mut found = false;
            each_field(&scheme.body, &mut |field| {
                if let (TypePlan::Scheme(id, _), false) = (&field.ty, field.kept.is_none()) {
                    found |= schemes[*id].dynamic && schemes[*id].plain_sizes.is_none();
                }
            });
            scheme.plain_sizes.is_some() && found
        };
        let Some(id) = schemes.iter().position(needs_more) else {
            break;
        };
        schemes[id].plain_sizes = None;
    }
}

/// Sets [`SchemePlan::is_flat`].
fn set_flat(schemes: &mut [SchemePlan]) {
    for scheme in schemes {
        let simple = scheme.plain_sizes.is_some() || !scheme.dynamic;
        // The values of the element before are only there when the scheme starts.
        let mut flat = simple && !scheme.variables.is_empty() && scheme.previous.is_empty();
        each_field(&scheme.body, &mut |field| {
            let mut ty = field.ty.unwrap_sized();
            while let TypePlan::Array { element, .. } = ty {
                ty = element;
            }
            flat &= field.offset.is_none() && !matches!(ty, TypePlan::Scheme(..));
        });
        scheme.is_flat = flat;
    }
}

/// Describes the slots of every scheme.
fn slot_plans(schemes: &[SchemePlan], origins: &[HashMap<usize, Origin>]) -> Vec<Vec<SlotPlan>> {
    let in_sizes = schemes.iter().map(|scheme| {
        let mut found = HashSet::new();
        each_field(&scheme.body, &mut |field| {
            field.ty.each_size(&mut |size| {
                // Nothing is computed from a size that is only known at the end.
                if !matches!(size, SizePlan::Measured(..)) {
                    size.each_slot(&mut |slot| {
                        found.insert(slot);
                    });
                }
            });
        });
        found
    });
    let in_sizes: Vec<_> = in_sizes.collect();
    let in_calculations = schemes.iter().map(|scheme| {
        let mut found = HashSet::new();
        let mut optional = HashSet::new();
        each_calculation(&scheme.body, &mut |e| {
            e.each_slot(&mut |slot| {
                found.insert(slot);
            });
            e.each_optional(&mut |slot| {
                optional.insert(slot);
            });
        });
        add_conditions(&scheme.body, &optional, &mut found);
        found
    });
    let in_calculations: Vec<_> = in_calculations.collect();
    let describe = |mut scheme: usize, mut slot: usize| {
        let mut path = Vec::new();
        let mut numbers = Vec::new();
        let mut in_size = false;
        let mut in_calculation = false;
        // The length of the path to the array.
        let mut array = None;
        loop {
            in_size |= in_sizes[scheme].contains(&slot);
            in_calculation |= in_calculations[scheme].contains(&slot);
            match origins[scheme].get(&slot) {
                Some(Origin::Inner(name, number, inner, inner_slot)) => {
                    path.push(*name);
                    numbers.push(*number);
                    (scheme, slot) = (*inner, *inner_slot);
                }
                Some(Origin::List(name, number, inner, enumeration)) => {
                    path.push(*name);
                    numbers.push(*number);
                    array = Some(path.len());
                    let Some(inner) = inner else {
                        return SlotPlan {
                            path,
                            element: Some(Vec::new()),
                            numbers,
                            enumeration: *enumeration,
                            default: None,
                            in_size,
                            number: None,
                            count: false,
                            calculated: false,
                            part: None,
                            in_calculation: false,
                        };
                    };
                    (scheme, slot) = *inner;
                }
                Some(Origin::Field(plan)) => {
                    path.extend(&plan.path);
                    numbers.extend(&plan.numbers);
                    return SlotPlan {
                        element: array.map(|length| path.split_off(length)),
                        default: plan.default.filter(|_| array.is_none()),
                        path,
                        numbers,
                        in_size,
                        part: plan.part.filter(|_| array.is_none()),
                        in_calculation: in_calculation && plan.part.is_some() && array.is_none(),
                        ..plan.clone()
                    };
                }
                // Parameters are not in the body.
                None => {
                    return SlotPlan {
                        path,
                        element: None,
                        numbers,
                        enumeration: None,
                        default: None,
                        in_size,
                        number: None,
                        count: false,
                        calculated: false,
                        part: None,
                        in_calculation: false,
                    };
                }
            }
        }
    };
    let slots = schemes.iter().enumerate();
    slots
        .map(|(id, s)| (0..s.slots).map(|slot| describe(id, slot)).collect())
        .collect()
}

pub(super) fn sets_endian(body: &[Node]) -> bool {
    body.iter().any(|node| match node {
        Node::Endian(_) => true,
        Node::Field(_) | Node::Hidden(_) | Node::Align => false,
        Node::Conditional(branches) => branches.iter().any(|b| sets_endian(&b.body)),
    })
}

impl Kept {
    /// The slots that this sets.
    pub fn slots(&self) -> impl Iterator<Item = usize> + '_ {
        let exports = self.exports.iter().map(|e| e.1);
        let collects = self.collects.iter().map(|c| c.1);
        let numbers = self.numbers.iter().map(|n| n.1);
        let counts = self.counts.iter().copied();
        exports.chain(collects).chain(numbers).chain(counts)
    }
}

impl TypePlan {
    /// The inner type of a region, or the type itself.
    pub fn unwrap_sized(&self) -> &TypePlan {
        match self {
            Self::Sized { inner, .. } => inner,
            _ => self,
        }
    }

    /// Calls `visit` with the sizes that depend on other fields.
    pub fn each_size<'a>(&'a self, visit: &mut impl FnMut(&'a SizePlan)) {
        let size = match self {
            Self::Array { element, size } => {
                element.each_size(visit);
                size
            }
            Self::Sized { inner, size } => {
                inner.each_size(visit);
                size
            }
            Self::String { size, .. } => size,
            _ => return,
        };
        if let SizePlan::Slot(..) | SizePlan::Expression(..) | SizePlan::Measured(..) = size {
            visit(size);
        }
    }

    /// Calls `visit` with the slots that the sizes and arguments refer to.
    pub fn each_slot(&self, visit: &mut impl FnMut(usize)) {
        self.each_size(&mut |size| size.each_slot(visit));
        let mut ty = self.unwrap_sized();
        while let Self::Array { element, .. } = ty {
            ty = element;
        }
        match ty {
            Self::Scheme(_, arguments) => arguments.iter().for_each(|e| e.each_slot(visit)),
            Self::Bits(number) => number.size().iter().for_each(|size| size.each_slot(visit)),
            _ => {}
        }
    }

    pub fn has_dynamic_size(&self) -> bool {
        let mut found = false;
        self.each_size(&mut |_| found = true);
        found
    }
}

impl SizePlan {
    pub fn each_slot(&self, visit: &mut impl FnMut(usize)) {
        match self {
            Self::Slot(slot, _) => visit(*slot),
            Self::Expression(e, _) | Self::Measured(e, _) => e.each_slot(visit),
            Self::Fixed(_) | Self::Rest | Self::Until(..) | Self::UntilZero => {}
        }
    }

    /// `None` if the data itself shows the end.
    pub fn evaluate(&self, scope: &Scope) -> Option<Result<i128, &'static str>> {
        Some(match self {
            Self::Fixed(size) => Ok(i128::from(*size)),
            Self::Slot(slot, _) => Ok(scope.slots[*slot]),
            Self::Expression(e, _) | Self::Measured(e, _) => e.evaluate(scope),
            Self::Rest | Self::Until(..) | Self::UntilZero => return None,
        })
    }

    /// See [`Expr::solve`].
    pub fn solve(&self, slot: usize, target: i128, scope: &Scope) -> Option<i128> {
        match self {
            Self::Slot(..) => Some(target),
            Self::Expression(e, _) => e.solve(slot, target, scope),
            _ => None,
        }
    }
}

/// Writes an expression like the schema does.
fn show(operand: &Operand) -> String {
    match operand {
        Operand::Integer(value) => value.to_string(),
        Operand::Field(field) => format!("${}", field.path()),
        Operand::Element(element) => {
            let member = element.member.iter();
            let member: String = member.map(|m| format!(".{}", m.path())).collect();
            format!(
                "${}[{}]{member}",
                element.array.path(),
                show(&element.index)
            )
        }
        Operand::Function(function) => format!("{}()", function.as_str()),
        Operand::Count(array) => format!("count(${})", array.path()),
        Operand::Previous(previous) => {
            format!(
                "previous({}, {})",
                previous.field.path(),
                show(&previous.first)
            )
        }
        Operand::Number(number) => format!("number({}, {})", number.text.path(), number.base),
        Operand::Choice(choice) => {
            let part = |part: &Operand| match part {
                Operand::Choice(_) => format!("({})", show(part)),
                _ => show(part),
            };
            format!(
                "{} ? {} : {}",
                part(&choice.condition),
                part(&choice.then),
                part(&choice.otherwise)
            )
        }
        Operand::EnumMember(member) => member.path(),
        Operand::Expression(e) => {
            let side = |side: &Operand| match side {
                Operand::Expression(_) | Operand::Choice(_) => format!("({})", show(side)),
                _ => show(side),
            };
            format!("{} {} {}", side(&e.left), e.op, side(&e.right))
        }
    }
}

fn show_condition(condition: &Expression) -> String {
    show(&Operand::Expression(Box::new(condition.clone()))).replace('$', "")
}

/// Computes `min_size` and `min_bits` from 0 upwards, so that every intermediate result is a valid
/// lower bound. One pass is exact unless schemes contain each other in a circle; those
/// get more passes, up to a fixed number. Then sets `fixed_levels`, which such schemes
/// do not have.
fn set_sizes(schemes: &mut [SchemePlan]) {
    const MAX_PASSES: usize = 64;
    let order = inner_first(schemes);
    for _ in 0..MAX_PASSES {
        let mut changed = false;
        for &id in &order {
            let (size, bits) = if schemes[id].packed {
                let bits = body_min_bits(&schemes[id].body, schemes);
                (bits.div_ceil(8), bits)
            } else {
                (body_min_size(&schemes[id].body, schemes), 0)
            };
            changed |= (size, bits) != (schemes[id].min_size, schemes[id].min_bits);
            schemes[id].min_size = size;
            schemes[id].min_bits = bits;
        }
        if !changed {
            break;
        }
    }
    for id in order {
        let levels = schemes[id].body.iter().map(|node| match node {
            // Constants have to be compared.
            Node::Field(field) if !field.constant && field.offset.is_none() => {
                fixed_levels(&field.ty, schemes)
            }
            _ => None,
        });
        let inner = levels.collect::<Option<Vec<_>>>();
        // Values that take no bytes are limited, so they have to be counted.
        let inner = inner.filter(|_| schemes[id].min_size > 0 && !schemes[id].packed);
        schemes[id].fixed_levels = inner.map(|l| 1 + l.into_iter().max().unwrap_or(0));
    }
}

/// How many levels of schemes a type has, if it always takes its minimum size and the
/// only problem with reading it can be the end of the data.
pub(super) fn fixed_levels(ty: &TypePlan, schemes: &[SchemePlan]) -> Option<usize> {
    match ty {
        TypePlan::Scheme(id, arguments) if arguments.is_empty() => schemes[*id].fixed_levels,
        TypePlan::Scheme(..)
        | TypePlan::Sized { .. }
        | TypePlan::Variable(_)
        | TypePlan::Bits(_)
        | TypePlan::Varint(_)
        | TypePlan::Enum(_, BaseType::Varint(_)) => None,
        // Without a byte order, these cannot be read.
        TypePlan::Integer(ty) | TypePlan::Enum(_, BaseType::Integer(ty))
            if ty.endian == Endian::Dynamic =>
        {
            None
        }
        TypePlan::Float { endian, .. } if *endian == Endian::Dynamic => None,
        TypePlan::Array { element, size } => {
            // The number of empty elements is limited, so they have to be counted.
            let empty =
                min_bits(element, schemes).unwrap_or_else(|| min_size(element, schemes)) == 0;
            match size {
                SizePlan::Fixed(_) if !empty => fixed_levels(element, schemes),
                _ => None,
            }
        }
        TypePlan::String { size, .. } => matches!(size, SizePlan::Fixed(_)).then_some(0),
        TypePlan::Integer(_) | TypePlan::Float { .. } | TypePlan::Bit(_) | TypePlan::Enum(..) => {
            Some(0)
        }
    }
}

/// The schemes in an order that puts a scheme after those it contains, where possible.
fn inner_first(schemes: &[SchemePlan]) -> Vec<usize> {
    fn contained(body: &[Node], found: &mut Vec<usize>) {
        for node in body {
            match node {
                Node::Field(field) => {
                    let mut ty = field.ty.unwrap_sized();
                    while let TypePlan::Array { element, .. } = ty {
                        ty = element;
                    }
                    if let TypePlan::Scheme(id, _) = ty {
                        found.push(*id);
                    }
                }
                Node::Hidden(_) | Node::Endian(_) | Node::Align => {}
                Node::Conditional(branches) => {
                    for branch in branches {
                        contained(&branch.body, found);
                    }
                }
            }
        }
    }
    let inner = |id: usize| {
        let mut found = Vec::new();
        contained(&schemes[id].body, &mut found);
        found
    };
    let mut seen = vec![false; schemes.len()];
    let mut order = Vec::new();
    for start in 0..schemes.len() {
        if std::mem::replace(&mut seen[start], true) {
            continue;
        }
        let mut stack = vec![(start, inner(start))];
        while let Some((id, rest)) = stack.last_mut() {
            match rest.pop() {
                Some(next) => {
                    if !std::mem::replace(&mut seen[next], true) {
                        stack.push((next, inner(next)));
                    }
                }
                None => {
                    order.push(*id);
                    stack.pop();
                }
            }
        }
    }
    order
}

fn body_min_size(body: &[Node], schemes: &[SchemePlan]) -> u64 {
    let mut size = 0_u64;
    // The bits of the current run.
    let mut run = 0_u64;
    for node in body {
        size = size.saturating_add(match node {
            Node::Field(field) if field.offset.is_some() => 0,
            Node::Hidden(_) | Node::Endian(_) | Node::Align => 0,
            Node::Field(field) => match min_bits(&field.ty, schemes) {
                Some(bits) => {
                    let before = if field.new_run { 0 } else { run };
                    run = before.saturating_add(bits);
                    run.div_ceil(8) - before.div_ceil(8)
                }
                None => min_size(&field.ty, schemes),
            },
            // Without an `else`, nothing may apply.
            Node::Conditional(branches) if branches.iter().all(|b| b.condition.is_some()) => 0,
            Node::Conditional(branches) => {
                let sizes = branches.iter().map(|b| body_min_size(&b.body, schemes));
                sizes.min().unwrap_or(0)
            }
        });
    }
    size
}

/// Like [`body_min_size`], for a packed scheme and in bits. Leaves out the padding.
fn body_min_bits(body: &[Node], schemes: &[SchemePlan]) -> u64 {
    let bits = body.iter().map(|node| match node {
        Node::Field(field) if field.offset.is_some() => 0,
        Node::Hidden(_) | Node::Endian(_) | Node::Align => 0,
        Node::Field(field) => min_bits(&field.ty, schemes)
            .unwrap_or_else(|| min_size(&field.ty, schemes).saturating_mul(8)),
        Node::Conditional(branches) if branches.iter().all(|b| b.condition.is_some()) => 0,
        Node::Conditional(branches) => {
            let sizes = branches.iter().map(|b| body_min_bits(&b.body, schemes));
            sizes.min().unwrap_or(0)
        }
    });
    bits.fold(0, u64::saturating_add)
}

/// For a bit type, a packed scheme and arrays of them, a lower bound of the bits it takes.
pub(super) fn min_bits(ty: &TypePlan, schemes: &[SchemePlan]) -> Option<u64> {
    match ty {
        TypePlan::Bit(bits) => Some(u64::from(*bits)),
        TypePlan::Bits(number) => Some(number.min_bits(match number.size() {
            Some(SizePlan::Fixed(size)) => *size,
            _ => 0,
        })),
        TypePlan::Scheme(id, _) if schemes[*id].packed => Some(schemes[*id].min_bits),
        TypePlan::Array { element, size } => {
            let bits = min_bits(element, schemes)?;
            Some(match size {
                SizePlan::Fixed(size) => size.saturating_mul(bits),
                SizePlan::Until(..) => bits,
                _ => 0,
            })
        }
        _ => None,
    }
}

/// A lower bound of the bytes a type takes for which [`min_bits`] has none.
pub(super) fn min_size(ty: &TypePlan, schemes: &[SchemePlan]) -> u64 {
    match ty {
        TypePlan::Integer(ty) | TypePlan::Enum(_, BaseType::Integer(ty)) => u64::from(ty.bits / 8),
        TypePlan::Varint(_) | TypePlan::Enum(_, BaseType::Varint(_)) => 1,
        TypePlan::Float { bits, .. } => u64::from(bits / 8),
        TypePlan::Bit(_) => 1,
        TypePlan::Bits(_) | TypePlan::Variable(_) => 0,
        TypePlan::Scheme(id, _) => schemes[*id].min_size,
        TypePlan::Array { element, size } => match size {
            SizePlan::Fixed(size) => size.saturating_mul(min_size(element, schemes)),
            SizePlan::Until(..) => min_size(element, schemes),
            _ => 0,
        },
        TypePlan::String { encoding, size } => match size {
            SizePlan::Fixed(size) => *size,
            SizePlan::UntilZero if *encoding == Encoding::Utf8 => 1,
            SizePlan::UntilZero => 2,
            _ => 0,
        },
        TypePlan::Sized { size, .. } => match size {
            SizePlan::Fixed(size) => *size,
            _ => 0,
        },
    }
}

#[cfg(kani)]
mod proofs;
#[cfg(test)]
mod tests;
