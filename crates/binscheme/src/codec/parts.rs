//! Computes missing fields from the calculated variables that depend on them.
//!
//! This goes backwards through a calculation: a [`Goal`] for a result becomes goals for its
//! operands, until there are only goals for fields. Where there is a choice, each way is
//! tried. Goals that cannot be passed on are dropped, because every solution is checked by
//! calculating forwards.

use super::plan::{
    Arrays, Branch, Expr, FieldPlan, Node, Part, Program, Range, SchemePlan, Scope, TypePlan,
};
use super::variable::{self, ABSENT};
use crate::model::{Operator, Variable};

/// What is known about a slot.
#[derive(Debug, Clone, Copy)]
pub enum Known {
    /// Its value, and whether the caller gives it.
    Value(i128, bool),
    Unknown,
    /// A calculated variable without a value.
    Pending,
}

/// A variable with a known value. Fields in its calculation are missing.
#[derive(Clone, Copy)]
pub struct Equation<'a> {
    pub field: &'a FieldPlan,
    pub target: i128,
}

impl<'a> Equation<'a> {
    fn calculation(&self) -> &'a Expr {
        match &self.field.ty {
            TypePlan::Variable(e) => e,
            _ => unreachable!("only variables are calculated"),
        }
    }
}

/// How many goals may be looked at, because every choice can double them.
const MAX_STEPS: u32 = 20_000;

/// Finds values for the missing fields. Slots in `open` are left alone, and so is everything
/// that has to be computed together with them. Returns pairs of a slot and its value.
#[cold]
pub fn solve<'a>(
    program: &'a Program,
    plan: &'a SchemePlan,
    known: Vec<Known>,
    arrays: &Arrays,
    mut equations: Vec<Equation<'a>>,
    open: &[usize],
) -> Vec<(usize, i128)> {
    let mut solver = Solver::new(program, plan, known, arrays);
    let open = solver.missing(open.iter().copied());
    let mut found = Vec::new();
    while let Some(first) = equations.pop() {
        // The equations that share missing fields belong together.
        let mut group = vec![first];
        let mut slots = solver.missing_in(&first);
        loop {
            let size = group.len();
            equations.retain(|equation| {
                let more = solver.missing_in(equation);
                let shared = more.iter().any(|slot| slots.contains(slot));
                if shared {
                    slots.extend(more);
                    group.push(*equation);
                }
                !shared
            });
            if group.len() == size {
                break;
            }
        }
        if !slots.iter().any(|slot| open.contains(slot)) {
            slots.sort_unstable();
            slots.dedup();
            found.extend(solver.solve(&group, slots));
        }
    }
    found
}

#[derive(Debug, Clone, Copy)]
enum Goal {
    In(Range),
    Not(i128),
    /// The bits in `mask` have to be those of `value`, which has no others.
    Bits {
        mask: i128,
        value: i128,
    },
}

const TRUE: Goal = Goal::Not(0);
const FALSE: Goal = Goal::In(Range { min: 0, max: 0 });

impl Goal {
    fn exactly(value: i128) -> Self {
        Self::In(Range::new(value, value))
    }

    fn truth(holds: bool) -> Self {
        if holds {
            TRUE
        } else {
            FALSE
        }
    }

    fn holds(self, value: i128) -> bool {
        match self {
            Self::In(range) => range.min <= value && value <= range.max,
            Self::Not(other) => value != other,
            Self::Bits { mask, value: bits } => value & mask == bits,
        }
    }
}

/// The values that a missing field can have.
#[derive(Debug, Clone)]
struct Domain {
    ranges: Vec<Range>,
    mask: i128,
    /// The bits that the value has in `mask`.
    bits: i128,
}

impl Domain {
    fn of(part: Part, program: &Program) -> Self {
        let ranges = match part {
            Part::Bits(bits) => vec![Range::new(0, (1 << bits) - 1)],
            Part::Number(ty) => vec![Range::new(ty.min(), ty.max())],
            Part::Member(id, _) => {
                let members = program.enums[id].members.iter();
                members.map(|m| Range::new(m.1, m.1)).collect()
            }
            Part::Variable => vec![Range::new(Variable::MIN, Variable::MAX)],
        };
        Self {
            ranges,
            mask: 0,
            bits: 0,
        }
    }

    /// Leaves out the values that do not fit the goal. Returns whether there are others.
    fn narrow(&mut self, goal: Goal) -> bool {
        match goal {
            Goal::In(range) => {
                for r in &mut self.ranges {
                    *r = Range::new(r.min.max(range.min), r.max.min(range.max));
                }
            }
            Goal::Not(value) => {
                let split = self.ranges.iter().flat_map(|r| {
                    let (before, after) = around(value);
                    [
                        Range::new(r.min, r.max.min(before.max)),
                        Range::new(r.min.max(after.min), r.max),
                    ]
                });
                self.ranges = split.collect();
            }
            Goal::Bits { mask, value } => {
                if self.mask & mask & (self.bits ^ value) != 0 {
                    return false;
                }
                self.mask |= mask;
                self.bits |= value;
            }
        }
        self.ranges.retain(|range| !range.is_empty());
        self.best().is_some()
    }

    /// The value closest to 0, and the positive one of two.
    fn best(&self) -> Option<i128> {
        let values = self.ranges.iter().flat_map(|range| {
            let up = with_bits(range.min.max(0), self.mask, self.bits);
            // Inverting all bits turns the order around.
            let down = with_bits(!range.max.min(-1), self.mask, !self.bits & self.mask);
            [
                up.filter(|value| *value <= range.max),
                down.map(|value| !value).filter(|value| *value >= range.min),
            ]
        });
        let values = values.flatten();
        values.min_by_key(|value| (value.unsigned_abs(), *value < 0))
    }
}

/// The numbers before and after `value`.
fn around(value: i128) -> (Range, Range) {
    (
        Range::new(i128::MIN, value.saturating_sub(1)),
        Range::new(value.saturating_add(1), i128::MAX),
    )
}

/// The smallest number from `from` on that has these bits in `mask`.
#[cfg_attr(kani, kani::requires(from >= 0 && bits & !mask == 0))]
#[cfg_attr(kani, kani::ensures(|found| found.map_or(true, |n| n >= from && n & mask == bits)))]
#[cfg_attr(kani, kani::ensures(|found| proofs::is_smallest(*found, from, mask, bits)))]
fn with_bits(from: i128, mask: i128, bits: i128) -> Option<i128> {
    if from & mask == bits {
        return Some(from);
    }
    // A larger number has a 1 where `from` has a 0, and the same bits before. The lower this
    // place is, the smaller is the number.
    let wrong = (from ^ bits) & mask;
    let possible = !from & (bits | !mask) & i128::MAX;
    // Only from the highest wrong bit on, there are no wrong bits before.
    let highest = 127 - wrong.leading_zeros().min(127);
    let possible = possible & (-1 << highest);
    if wrong < 0 || possible == 0 {
        return None;
    }
    let place = 1 << possible.trailing_zeros();
    let lower = place - 1;
    Some(from & !lower | place | bits & lower)
}

/// All bits up to the highest one of a number that is not negative.
#[cfg_attr(kani, kani::requires(max >= 0))]
#[cfg_attr(kani, kani::ensures(|bits| *bits >= max && *bits & (*bits).wrapping_add(1) == 0 && *bits / 2 <= max))]
fn bits_up_to(max: i128) -> i128 {
    match max.leading_zeros() {
        128 => 0,
        zeros => (u128::MAX >> zeros) as i128,
    }
}

/// The distance that a shift has to have to be the same as multiplying with `factor`.
fn as_shift(factor: i128) -> Option<i128> {
    (factor > 0 && factor & (factor - 1) == 0).then(|| factor.trailing_zeros().into())
}

/// The branches around something, from the outermost one, each with its position in the chain.
type Place<'a> = Vec<(&'a [Branch], usize)>;

/// Goals that have to be reached together.
type Goals<'a> = Vec<(&'a Expr, Goal)>;

/// What is left to do for a goal.
enum Step<'a> {
    Impossible,
    /// Any of these leads to the goal. The goal is reached if there are none.
    Any(Vec<Goals<'a>>),
}

impl<'a> Step<'a> {
    const DONE: Self = Self::Any(Vec::new());

    fn one(e: &'a Expr, goal: Goal) -> Self {
        Self::Any(vec![vec![(e, goal)]])
    }

    fn any(ways: Vec<Goals<'a>>) -> Self {
        if ways.is_empty() {
            Self::Impossible
        } else {
            Self::Any(ways)
        }
    }
}

#[derive(Clone)]
struct Attempt<'a> {
    goals: Goals<'a>,
    domains: Vec<(usize, Domain)>,
}

/// The fields that are given but not there, and the bits of the missing fields that are there.
type Score = (usize, u64);

struct Solver<'a, 's> {
    program: &'a Program,
    plan: &'a SchemePlan,
    known: Vec<Known>,
    /// The values of the slots, 0 for those that are not known.
    values: Vec<i128>,
    arrays: &'s Arrays,
    /// The calculations of the variables of this scheme, by their slots.
    calculations: Vec<Option<&'a Expr>>,
    /// Where each slot gets its value.
    places: Vec<Place<'a>>,
    /// Where the variables are.
    variables: Vec<(&'a FieldPlan, Place<'a>)>,
    steps: u32,
}

impl<'a, 's> Solver<'a, 's> {
    fn new(
        program: &'a Program,
        plan: &'a SchemePlan,
        known: Vec<Known>,
        arrays: &'s Arrays,
    ) -> Self {
        let value = |known: &Known| match known {
            Known::Value(value, _) => *value,
            _ => 0,
        };
        let mut solver = Self {
            program,
            plan,
            values: known.iter().map(value).collect(),
            calculations: vec![None; known.len()],
            places: vec![Vec::new(); known.len()],
            known,
            arrays,
            variables: Vec::new(),
            steps: 0,
        };
        solver.find_places(&plan.body, &mut Vec::new());
        solver
    }

    fn find_places(&mut self, body: &'a [Node], place: &mut Place<'a>) {
        for node in body {
            match node {
                Node::Field(field) | Node::Hidden(field) => {
                    if let TypePlan::Variable(e) = &field.ty {
                        self.variables.push((field, place.clone()));
                        if let Some(slot) = field.slot {
                            self.calculations[slot] = Some(e);
                        }
                    }
                    let kept = field.kept.iter().flat_map(|kept| kept.slots());
                    for slot in field.slot.into_iter().chain(kept) {
                        self.places[slot].clone_from(place);
                    }
                }
                Node::Endian(_) | Node::Align => {}
                Node::Conditional(branches) => {
                    for (index, branch) in branches.iter().enumerate() {
                        place.push((branches, index));
                        self.find_places(&branch.body, place);
                        place.pop();
                    }
                }
            }
        }
    }

    /// The missing fields among the slots, in the calculations of the variables among them, and
    /// in the conditions for all of them.
    fn missing(&self, slots: impl IntoIterator<Item = usize>) -> Vec<usize> {
        let mut found = Vec::new();
        let mut left: Vec<_> = slots.into_iter().collect();
        let mut seen = vec![false; self.known.len()];
        while let Some(slot) = left.pop() {
            if std::mem::replace(&mut seen[slot], true) {
                continue;
            }
            for (condition, _) in Self::conditions(&self.places[slot]) {
                condition.each_slot(&mut |slot| left.push(slot));
            }
            match (self.known[slot], self.calculations[slot]) {
                (Known::Value(..), _) => {}
                (Known::Pending, Some(e)) => e.each_slot(&mut |slot| left.push(slot)),
                _ => found.push(slot),
            }
        }
        found
    }

    fn missing_in(&self, equation: &Equation<'a>) -> Vec<usize> {
        let mut slots = Vec::new();
        equation
            .calculation()
            .each_slot(&mut |slot| slots.push(slot));
        for (condition, _) in self.conditions_of(equation) {
            condition.each_slot(&mut |slot| slots.push(slot));
        }
        self.missing(slots)
    }

    /// Solves equations that share the missing fields in `slots`.
    fn solve(&mut self, equations: &[Equation<'a>], slots: Vec<usize>) -> Vec<(usize, i128)> {
        let plans = &self.plan.slot_plans;
        let with_default = slots.iter();
        let with_default = with_default.filter_map(|&slot| Some((slot, plans[slot].default?)));
        let mut defaults: Vec<_> = with_default.collect();
        defaults.sort_by_key(|(slot, _)| &plans[*slot].numbers);
        self.steps = MAX_STEPS;
        loop {
            for &(slot, value) in &defaults {
                self.known[slot] = Known::Value(value, false);
                self.values[slot] = value;
            }
            let solution = self.search(equations);
            for &(slot, _) in &defaults {
                self.known[slot] = Known::Unknown;
                self.values[slot] = 0;
            }
            if let Some(mut solution) = solution {
                solution.extend(defaults);
                return solution;
            }
            if defaults.pop().is_none() {
                return Vec::new();
            }
        }
    }

    fn search(&mut self, equations: &[Equation<'a>]) -> Option<Vec<(usize, i128)>> {
        let mut goals = Vec::new();
        for equation in equations {
            goals.extend(self.conditions_of(equation));
        }
        // The last one is the first to look at.
        let targets = equations.iter();
        goals.extend(targets.map(|e| (e.calculation(), Goal::exactly(e.target))));
        let mut best: Option<(Score, Vec<(usize, i128)>)> = None;
        let mut attempts = vec![Attempt {
            goals,
            domains: Vec::new(),
        }];
        while let Some(mut attempt) = attempts.pop() {
            let Some((e, goal)) = attempt.goals.pop() else {
                if let Some((score, values)) = self.check(&attempt.domains, equations) {
                    if best.as_ref().is_none_or(|best| score < best.0) {
                        best = Some((score, values));
                    }
                }
                continue;
            };
            let Some(steps) = self.steps.checked_sub(1) else {
                break;
            };
            self.steps = steps;
            let Step::Any(mut ways) = self.step(e, goal, &mut attempt.domains) else {
                continue;
            };
            let Some(first) = (!ways.is_empty()).then(|| ways.remove(0)) else {
                attempts.push(attempt);
                continue;
            };
            // The first way is the next one to try.
            for way in ways.into_iter().rev() {
                let mut other = attempt.clone();
                other.goals.extend(way);
                attempts.push(other);
            }
            attempt.goals.extend(first);
            attempts.push(attempt);
        }
        best.map(|best| best.1)
    }

    /// The goals for the variable to be there.
    fn conditions_of(&self, equation: &Equation<'a>) -> Goals<'a> {
        let mut variables = self.variables.iter();
        let variable = variables.find(|v| std::ptr::eq(v.0, equation.field));
        variable.map_or(Vec::new(), |(_, place)| Self::conditions(place))
    }

    /// The goals for something in these branches to be there.
    fn conditions(place: &Place<'a>) -> Goals<'a> {
        let mut goals = Vec::new();
        for &(branches, index) in place {
            for (i, branch) in branches[..=index].iter().enumerate() {
                if let Some(condition) = &branch.condition {
                    goals.push((condition, Goal::truth(i == index)));
                }
            }
        }
        goals
    }

    fn scope(&self) -> Scope<'_> {
        Scope {
            arrays: self.arrays,
            ..Scope::of(&self.values)
        }
    }

    /// The value, if it does not depend on missing fields.
    fn value(&self, e: &Expr) -> Option<Result<i128, &'static str>> {
        let mut known = !e.is_measured();
        e.each_slot(&mut |slot| known &= matches!(self.known[slot], Known::Value(..)));
        e.each_optional(&mut |slot| known = known && self.is_certain(slot));
        known.then(|| e.evaluate(&self.scope()))
    }

    /// Whether it is known if the slot is there.
    fn is_certain(&self, slot: usize) -> bool {
        matches!(self.known[slot], Known::Value(ABSENT, _))
            || Self::conditions(&self.places[slot])
                .iter()
                .all(|(condition, _)| self.value(condition).is_some())
    }

    /// Passes a goal on to the parts of an expression, or to the domain of a field.
    fn step(&self, e: &'a Expr, goal: Goal, domains: &mut Vec<(usize, Domain)>) -> Step<'a> {
        if e.is_measured() {
            return Step::DONE;
        }
        if let Some(value) = self.value(e) {
            return match value {
                Ok(value) if goal.holds(value) => Step::DONE,
                _ => Step::Impossible,
            };
        }
        match e {
            Expr::Slot(slot) => {
                if let (Known::Pending, Some(e)) = (self.known[*slot], self.calculations[*slot]) {
                    return Step::one(e, goal);
                }
                self.narrow(*slot, goal, domains)
            }
            Expr::Optional(slot, parts) => {
                let [field, otherwise] = &**parts;
                let mut ways = Vec::new();
                if self.can_be_there(*slot) {
                    let mut way = vec![(field, goal)];
                    way.extend(Self::conditions(&self.places[*slot]));
                    ways.push(way);
                }
                if ways.is_empty() || !self.is_certain(*slot) {
                    ways.push(vec![(otherwise, goal)]);
                }
                Step::any(ways)
            }
            Expr::Choice(parts) => {
                let [condition, then, otherwise] = &**parts;
                Step::any(vec![
                    vec![(then, goal), (condition, TRUE)],
                    vec![(otherwise, goal), (condition, FALSE)],
                ])
            }
            Expr::Binary(left, op, right) => self.step_back(e, left, *op, right, goal),
            _ => Step::DONE,
        }
    }

    /// Branches can have fields with the same name but different types. Then the given value
    /// may only fit one of them.
    fn can_be_there(&self, slot: usize) -> bool {
        match (self.known[slot], self.plan.slot_plans[slot].part) {
            (Known::Value(ABSENT, _), _) => false,
            (Known::Value(value, true), Some(part)) => part.fits(value),
            _ => true,
        }
    }

    fn narrow(&self, slot: usize, goal: Goal, domains: &mut Vec<(usize, Domain)>) -> Step<'a> {
        let index = match domains.iter().position(|(s, _)| *s == slot) {
            Some(index) => index,
            None => {
                let Some(part) = self.plan.slot_plans[slot].part else {
                    return Step::DONE;
                };
                domains.push((slot, Domain::of(part, self.program)));
                domains.len() - 1
            }
        };
        if domains[index].1.narrow(goal) {
            Step::DONE
        } else {
            Step::Impossible
        }
    }

    /// Undoes an operation.
    fn step_back(
        &self,
        e: &'a Expr,
        left: &'a Expr,
        op: Operator,
        right: &'a Expr,
        goal: Goal,
    ) -> Step<'a> {
        if op.is_condition() {
            let ways = [true, false].into_iter();
            let ways = ways.filter(|holds| goal.holds((*holds).into()));
            return Step::any(
                ways.flat_map(|holds| self.decide(left, op, right, holds))
                    .collect(),
            );
        }
        let (inner, other, in_left) = match (self.value(left), self.value(right)) {
            (_, Some(Ok(other))) => (left, other, true),
            (Some(Ok(other)), _) => (right, other, false),
            (None, None) => return self.separate(left, op, right, goal),
            _ => return Step::Impossible,
        };
        match goal {
            Goal::Not(value) => match op {
                Operator::BitXor => Step::one(inner, Goal::Not(value ^ other)),
                // Any of the bits can be set.
                Operator::BitAnd if value == 0 && other > 0 => {
                    let bits = (0..127).map(|i| 1 << i).filter(|bit| other & bit != 0);
                    let goals = bits.map(|bit| Goal::Bits {
                        mask: bit,
                        value: bit,
                    });
                    Step::any(goals.map(|goal| vec![(inner, goal)]).collect())
                }
                _ => {
                    let (before, after) = around(value);
                    let ranges = [after, before].into_iter();
                    Step::any(ranges.map(|range| vec![(e, Goal::In(range))]).collect())
                }
            },
            Goal::In(range) => match range.before(op, in_left, other) {
                Some(ranges) => {
                    let ranges = ranges.into_iter().filter(|range| !range.is_empty());
                    Step::any(ranges.map(|range| vec![(inner, Goal::In(range))]).collect())
                }
                None if range.min == range.max => {
                    Self::bits_before(inner, op, in_left, other, -1, range.min)
                }
                None => Step::DONE,
            },
            Goal::Bits { mask, value } => Self::bits_before(inner, op, in_left, other, mask, value),
        }
    }

    /// Undoes an operation with `other` for a result with these bits in `mask`.
    fn bits_before(
        inner: &'a Expr,
        op: Operator,
        in_left: bool,
        other: i128,
        mask: i128,
        value: i128,
    ) -> Step<'a> {
        let (op, other) = match (op, as_shift(other)) {
            (Operator::Mul, Some(distance)) => (Operator::Shl, distance),
            (Operator::Div, Some(distance)) if in_left => (Operator::Shr, distance),
            (Operator::Rem, Some(_)) if in_left => (Operator::BitAnd, other - 1),
            (Operator::Shl | Operator::Shr, _) if !in_left => return Step::DONE,
            _ => (op, other),
        };
        let (mask, value, possible) = match op {
            Operator::Shl if (0..64).contains(&other) => {
                let possible = value >> other << other == value;
                (mask >> other, value >> other, possible)
            }
            Operator::Shr if (0..64).contains(&other) => (mask << other, value << other, true),
            Operator::BitAnd => (mask & other, value & other, value & !other == 0),
            Operator::BitOr => (mask & !other, value & !other, mask & other & !value == 0),
            Operator::BitXor => (mask, value ^ (other & mask), true),
            _ => return Step::DONE,
        };
        if possible {
            Step::one(inner, Goal::Bits { mask, value })
        } else {
            Step::Impossible
        }
    }

    /// Undoes an operation with two unknown sides, if they use different bits.
    fn separate(&self, left: &'a Expr, op: Operator, right: &'a Expr, goal: Goal) -> Step<'a> {
        if !matches!(op, Operator::Add | Operator::BitOr | Operator::BitXor) {
            return Step::DONE;
        }
        let (mask, value) = match goal {
            Goal::Bits { mask, value } => (mask, value),
            Goal::In(range) if range.min == range.max => (-1, range.min),
            _ => return Step::DONE,
        };
        let (Some(in_left), Some(in_right)) = (self.possible_bits(left), self.possible_bits(right))
        else {
            return Step::DONE;
        };
        if in_left & in_right != 0 {
            return Step::DONE;
        }
        if value & !(in_left | in_right) != 0 {
            return Step::Impossible;
        }
        let part = |possible: i128| {
            if mask & possible == possible {
                Goal::exactly(value & possible)
            } else {
                Goal::Bits {
                    mask: mask & possible,
                    value: value & possible,
                }
            }
        };
        Step::Any(vec![vec![(right, part(in_right)), (left, part(in_left))]])
    }

    /// The bits that the result can have. `None` if it can be negative, or is not known.
    fn possible_bits(&self, e: &Expr) -> Option<i128> {
        if let Some(value) = self.value(e) {
            // A problem has no result.
            return Some(value.unwrap_or(0)).filter(|value| *value >= 0);
        }
        match e {
            Expr::Slot(slot) => match (self.known[*slot], self.calculations[*slot]) {
                (Known::Value(value, _), _) => Some(value).filter(|value| *value >= 0),
                (Known::Pending, Some(e)) => self.possible_bits(e),
                _ => {
                    let domain = Domain::of(self.plan.slot_plans[*slot].part?, self.program);
                    let min = domain.ranges.iter().map(|range| range.min).min()?;
                    let max = domain.ranges.iter().map(|range| range.max).max()?;
                    (min >= 0).then(|| bits_up_to(max))
                }
            },
            Expr::Optional(_, parts) => {
                Some(self.possible_bits(&parts[0])? | self.possible_bits(&parts[1])?)
            }
            Expr::Choice(parts) => {
                Some(self.possible_bits(&parts[1])? | self.possible_bits(&parts[2])?)
            }
            Expr::Binary(_, op, _) if op.is_condition() => Some(1),
            Expr::Binary(left, op, right) => {
                let (left, right) = (self.possible_bits(left), self.possible_bits(right));
                // For these, `right` is only known if it has one value.
                let fixed = match e {
                    Expr::Binary(_, _, right) => self.value(right).and_then(Result::ok),
                    _ => None,
                };
                match (op, left, right) {
                    (Operator::BitAnd, Some(left), Some(right)) => Some(left & right),
                    (Operator::BitAnd, one, other) => one.or(other),
                    (Operator::BitOr | Operator::BitXor, Some(left), Some(right)) => {
                        Some(left | right)
                    }
                    (Operator::Add, Some(left), Some(right)) if left & right == 0 => {
                        Some(left | right)
                    }
                    (Operator::Add, Some(left), Some(right)) => {
                        left.checked_add(right).map(bits_up_to)
                    }
                    (Operator::Shl, Some(left), _) => fixed.and_then(|by| op.apply(left, by).ok()),
                    (Operator::Shr, Some(left), _) => fixed.and_then(|by| op.apply(left, by).ok()),
                    (Operator::Mul, Some(left), Some(right)) => match fixed.and_then(as_shift) {
                        Some(distance) => Operator::Shl.apply(left, distance).ok(),
                        None => left.checked_mul(right).map(bits_up_to),
                    },
                    (Operator::Div, Some(left), Some(_)) => Some(bits_up_to(left)),
                    (Operator::Rem, Some(_), Some(right)) => Some(bits_up_to(right)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The ways in which a condition holds or does not.
    fn decide(&self, left: &'a Expr, op: Operator, right: &'a Expr, holds: bool) -> Vec<Goals<'a>> {
        let truth = Goal::truth(holds);
        match (op, holds) {
            (Operator::And, true) | (Operator::Or, false) => {
                return vec![vec![(right, truth), (left, truth)]];
            }
            (Operator::And, false) | (Operator::Or, true) => {
                let first = vec![(left, truth)];
                return vec![first, vec![(right, truth), (left, Goal::truth(!holds))]];
            }
            _ => {}
        }
        let (e, other, op) = match (self.value(left), self.value(right)) {
            (_, Some(Ok(other))) => (left, other, op),
            (Some(Ok(other)), _) => (right, other, mirrored(op)),
            (None, None) => return vec![Vec::new()],
            _ => return Vec::new(),
        };
        let (below, above) = around(other);
        let goal = match (op, holds) {
            (Operator::Eq, true) | (Operator::Ne, false) => Goal::exactly(other),
            (Operator::Eq, false) | (Operator::Ne, true) => Goal::Not(other),
            (Operator::Lt, true) | (Operator::Ge, false) => Goal::In(below),
            (Operator::Gt, true) | (Operator::Le, false) => Goal::In(above),
            (Operator::Lt, false) | (Operator::Ge, true) => Goal::In(Range::new(other, i128::MAX)),
            _ => Goal::In(Range::new(i128::MIN, other)),
        };
        vec![vec![(e, goal)]]
    }

    /// Calculates the variables with these values for the missing fields. `None` if an
    /// equation does not hold.
    fn check(
        &self,
        domains: &[(usize, Domain)],
        equations: &[Equation<'a>],
    ) -> Option<(Score, Vec<(usize, i128)>)> {
        let mut values = self.values.clone();
        for (slot, plan) in self.plan.slot_plans.iter().enumerate() {
            if let (Known::Unknown, Some(default)) = (self.known[slot], plan.default) {
                values[slot] = default;
            }
        }
        for (slot, domain) in domains {
            values[*slot] = domain.best()?;
        }
        let (mut solved, mut left_out) = (0, 0);
        self.calculate(
            &self.plan.body,
            &mut values,
            equations,
            &mut solved,
            &mut left_out,
        )?;
        if solved != equations.len() {
            return None;
        }
        let computed = domains.iter().map(|(slot, _)| (*slot, values[*slot]));
        let computed: Vec<_> = computed.filter(|(_, value)| *value != ABSENT).collect();
        let missing = self.known.iter().enumerate();
        let missing = missing.filter(|(_, known)| !matches!(known, Known::Value(..)));
        let missing = missing.filter(|(slot, _)| values[*slot] != ABSENT);
        let bits = missing.map(|(slot, _)| match self.plan.slot_plans[slot].part {
            Some(part) if self.calculations[slot].is_none() => part.bits(values[slot]),
            _ => 0,
        });
        Some(((left_out, bits.sum()), computed))
    }

    fn calculate(
        &self,
        body: &[Node],
        values: &mut [i128],
        equations: &[Equation<'a>],
        solved: &mut usize,
        left_out: &mut usize,
    ) -> Option<()> {
        for node in body {
            match node {
                Node::Field(field) | Node::Hidden(field) => {
                    let TypePlan::Variable(e) = &field.ty else {
                        continue;
                    };
                    let scope = Scope {
                        arrays: self.arrays,
                        ..Scope::of(values)
                    };
                    let result = e.evaluate(&scope).ok().filter(|v| variable::fits(*v));
                    let mut equations = equations.iter();
                    if let Some(equation) = equations.find(|e| std::ptr::eq(e.field, field)) {
                        if result != Some(equation.target) {
                            return None;
                        }
                        *solved += 1;
                    }
                    if let (Some(slot), Some(value)) = (field.slot, result) {
                        values[slot] = value;
                    }
                }
                Node::Endian(_) | Node::Align => {}
                Node::Conditional(branches) => match self.active(branches, values) {
                    Some(active) => {
                        for (index, branch) in branches.iter().enumerate() {
                            if Some(index) == active {
                                continue;
                            }
                            for &slot in &branch.optional {
                                *left_out += usize::from(
                                    matches!(self.known[slot], Known::Value(v, true) if v != ABSENT),
                                );
                                values[slot] = ABSENT;
                            }
                        }
                        if let Some(index) = active {
                            let body = &branches[index].body;
                            self.calculate(body, values, equations, solved, left_out)?;
                        }
                    }
                    // The equations can be in any of them.
                    None => {
                        for branch in branches {
                            self.calculate(&branch.body, values, equations, solved, left_out)?;
                        }
                    }
                },
            }
        }
        Some(())
    }

    /// The position of the branch that applies, if any. `None` if it cannot be found out yet.
    fn active(&self, branches: &[Branch], values: &[i128]) -> Option<Option<usize>> {
        let scope = Scope {
            arrays: self.arrays,
            ..Scope::of(values)
        };
        for (index, branch) in branches.iter().enumerate() {
            if let Some(condition) = &branch.condition {
                if condition.is_measured() {
                    return None;
                }
                if condition.evaluate(&scope).ok()? == 0 {
                    continue;
                }
            }
            return Some(Some(index));
        }
        Some(None)
    }
}

/// The comparison with its sides swapped.
fn mirrored(op: Operator) -> Operator {
    match op {
        Operator::Lt => Operator::Gt,
        Operator::Le => Operator::Ge,
        Operator::Gt => Operator::Lt,
        Operator::Ge => Operator::Le,
        op => op,
    }
}

#[cfg(kani)]
mod proofs;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_with_bits() {
        let numbers = -40..40_i128;
        for (min, max) in [(0, 20), (-20, 20), (-30, -3), (5, 5), (7, 39)] {
            for mask in [0, 1, 6, 0b1010, 0b11000, 31, -1, -8, i128::MIN] {
                for bits in numbers.clone().filter(|bits| bits & !mask == 0) {
                    let domain = Domain {
                        ranges: vec![Range::new(min, max)],
                        mask,
                        bits,
                    };
                    let fits = (min..=max).filter(|n| n & mask == bits);
                    let best = fits.min_by_key(|n| (n.abs(), *n < 0));
                    assert_eq!(domain.best(), best, "{domain:?}");
                }
            }
        }
    }

    #[test]
    fn bits_of_smaller_numbers() {
        for (max, bits) in [(0, 0), (1, 1), (4, 7), (255, 255), (256, 511)] {
            assert_eq!(bits_up_to(max), bits);
        }
        assert_eq!(bits_up_to(i128::MAX), i128::MAX);
    }
}
