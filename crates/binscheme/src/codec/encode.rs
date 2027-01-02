use std::borrow::Cow;

use super::bits::split_rice;
use super::parts::{self, Equation, Known};
use super::plan::{
    each_field, sets_endian, Arrays, BitNumber, Branch, EnumId, Expr, FieldPlan, Kept, List,
    NameId, Node, Program, SchemePlan, Scope, SizePlan, SlotPlan, TypePlan,
};
use super::variable::{self, ABSENT};
use super::{in_element, in_field, varint, Codec, CodecError, Failure, Limits, StackGuard};
use crate::float16;
use crate::model::{BaseType, Encoding, Endian, IntegerType, Operator, Value, VarintType};

/// Gives a codec access to the values that it writes.
///
/// The methods that return a value fail when the value has another type.
pub trait Source {
    type Value;
    type Error: Failure;

    /// Checks that the value holds the fields of a scheme, and counts them.
    fn field_count(&self, value: &Self::Value) -> Result<usize, Self::Error>;
    /// Only called after `field_count` succeeded.
    fn field(&self, value: &Self::Value, name: NameId) -> Result<Option<Self::Value>, Self::Error>;
    /// A field for which `known` is false. Only called after `field_count` succeeded.
    fn unknown_field(
        &self,
        value: &Self::Value,
        known: &dyn Fn(&str) -> bool,
    ) -> Result<Option<String>, Self::Error>;
    fn integer(&self, value: &Self::Value) -> Result<i128, Self::Error>;
    /// An integer or a member of this enum.
    fn enumeration(&self, value: &Self::Value, definition: EnumId) -> Result<i128, Self::Error>;
    fn float(&self, value: &Self::Value) -> Result<f64, Self::Error>;
    fn string<'v>(&self, value: &'v Self::Value) -> Result<Cow<'v, str>, Self::Error>;
    /// `None` when the value is not a byte string. It may still be a list.
    fn bytes<'v>(&self, value: &'v Self::Value) -> Option<Cow<'v, [u8]>>;
    fn list(&self, value: &Self::Value) -> Result<Vec<Self::Value>, Self::Error>;
    /// The number of elements that `list` returns.
    fn list_len(&self, value: &Self::Value) -> Result<usize, Self::Error>;

    /// Passes the elements of a list of integers to `write`, until there is an error.
    /// Errors have the index of the element.
    fn integers(
        &self,
        value: &Self::Value,
        mut write: impl FnMut(i128) -> Result<(), Self::Error>,
    ) -> Result<(), Self::Error> {
        each(self.list(value)?, |item| write(self.integer(&item)?))
    }

    /// Like `integers`, for a list of floats.
    fn floats(
        &self,
        value: &Self::Value,
        mut write: impl FnMut(f64) -> Result<(), Self::Error>,
    ) -> Result<(), Self::Error> {
        each(self.list(value)?, |item| write(self.float(&item)?))
    }
}

/// Calls a function for each element, and adds the index of the element to an error.
pub fn each<T, E: Failure>(
    items: impl IntoIterator<Item = T>,
    mut write: impl FnMut(T) -> Result<(), E>,
) -> Result<(), E> {
    for (index, item) in items.into_iter().enumerate() {
        write(item).map_err(|e| in_element(e, index))?;
    }
    Ok(())
}

pub fn run<S: Source>(codec: &Codec, value: &S::Value, source: &S) -> Result<Vec<u8>, S::Error> {
    let mut slots = Vec::new();
    codec.push_arguments(&mut slots)?;
    let program = &*codec.program;
    let mut encoder = Encoder {
        program,
        limits: codec.limits,
        stack: StackGuard::new(),
        source,
        output: Vec::new(),
        used_bits: 0,
        endian: None,
        states: vec![State::Given; slots.len()],
        slots,
        arrays: Arrays::default(),
        regions: Vec::new(),
        placed: Vec::new(),
        checks: Vec::new(),
        origin: Expr::Constant(0),
        open: false,
        gaps: 0,
        trying: false,
        guessed: false,
    };
    encoder.region(|encoder| encoder.scheme(codec.root, Some(value), &[], 0, 1))
}

/// What is known about the value in a slot before the field is written.
#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Unknown,
    /// Nothing gives the value, so it is 0.
    Missing,
    /// The caller gives the value, or it is a default value or a parameter.
    Given,
    /// Computed from the size of the data, or from a calculated variable.
    Computed,
    /// Several fields lead to different values.
    Conflict,
    /// A calculated variable whose calculation is not known yet.
    Pending,
    /// In a branch that does not apply.
    Absent,
}

/// Something that is written at an offset.
struct Placed {
    offset: usize,
    /// The offset, if it depends on the end of the region. See [`Expr::fold`].
    from_end: Option<Expr>,
    bytes: Vec<u8>,
    name: NameId,
    /// Whether it reaches to the end of the region.
    open: bool,
}

/// Something that can only be checked when the end of the region is known.
struct Check<'a> {
    /// See [`Expr::fold`].
    e: Expr,
    /// How the schema writes it.
    text: &'a str,
    expected: Expected,
    /// The fields and elements around it, the innermost first.
    path: Vec<Step>,
}

#[derive(Clone, Copy)]
enum Expected {
    /// A size in elements or bytes.
    Size(usize, &'static str),
    /// Whether the condition of a branch holds.
    Branch(bool),
    /// The condition at the end of an array, after an element that is the last one or not.
    Until(bool),
}

#[derive(Clone, Copy)]
enum Step {
    Field(NameId),
    Element(usize),
}

impl Check<'_> {
    /// Checks the value for a region with `end` bytes.
    fn run(&self, end: usize, names: &[String]) -> Result<(), CodecError> {
        let text = self.text;
        let message = match (self.e.evaluate(&Scope::of(&[end as i128])), self.expected) {
            (Err(problem), _) => format!("`{text}`: {problem}"),
            (Ok(value), Expected::Size(actual, unit)) => {
                if value == actual as i128 {
                    return Ok(());
                }
                wrong_size(actual, unit, text, value)
            }
            (Ok(value), Expected::Branch(holds)) => match (value != 0, holds) {
                (true, false) => {
                    format!("the values are not those of the branch with `{text}`, which applies")
                }
                (false, true) => {
                    format!(
                        "the values are those of the branch with `{text}`, which does not apply"
                    )
                }
                _ => return Ok(()),
            },
            (Ok(value), Expected::Until(last)) => {
                return check_until(value != 0, last, text).map_err(|e| self.located(e, names))
            }
        };
        Err(self.located(CodecError::new(message), names))
    }

    fn located(&self, error: CodecError, names: &[String]) -> CodecError {
        self.path.iter().fold(error, |error, step| match step {
            Step::Field(name) => in_field(error, &names[*name]),
            Step::Element(index) => in_element(error, *index),
        })
    }
}

const DIFFERENT_SIZES: &str = "the fields that use this size have different sizes";

fn wrong_size(actual: usize, unit: &str, text: &str, expected: i128) -> String {
    format!("has {actual} {unit}, but `{text}` is {expected}")
}

/// Checks an element of an array that ends with the first element for which a condition
/// is true.
fn check_until<E: Failure>(ends: bool, last: bool, text: &str) -> Result<(), E> {
    match (ends, last) {
        (true, false) => fail(format!("ends the array (`{text}`), but elements follow")),
        (false, true) => fail(format!("is the last element, but not `{text}`")),
        _ => Ok(()),
    }
}

/// Where something of `size` bytes is, if it lies before `end`.
#[cfg_attr(kani, kani::ensures(|start| start.is_some() == (offset >= 0 && offset <= end as i128 && size as i128 <= end as i128 - offset)))]
#[cfg_attr(kani, kani::ensures(|start| start.map_or(true, |start| start as i128 == offset)))]
fn place_before(offset: i128, size: usize, end: usize) -> Option<usize> {
    let start = usize::try_from(offset).ok()?;
    (start.checked_add(size)? <= end).then_some(start)
}

struct Encoder<'a, S> {
    program: &'a Program,
    limits: Limits,
    stack: StackGuard,
    source: &'a S,
    /// The bytes of the current region.
    output: Vec<u8>,
    /// How many bits of the last byte the current run of bits has used. 0 when the run
    /// goes on with a new byte.
    used_bits: u8,
    /// The byte order of the types that leave it open.
    endian: Option<Endian>,
    /// The slots of the schemes that are being written, the innermost last.
    slots: Vec<i128>,
    states: Vec<State>,
    arrays: Arrays,
    /// Regions that were written early to know their size, with the position of the
    /// slots of their scheme and their name.
    regions: Vec<(usize, NameId, Vec<u8>)>,
    /// What belongs to offsets in the current region.
    placed: Vec<Placed>,
    /// What to check at the end of the current region.
    checks: Vec<Check<'a>>,
    /// The offset in the region where `output` starts. See [`Expr::fold`].
    origin: Expr,
    /// Whether something in `output` reaches to the end of the region.
    open: bool,
    /// How many bytes that count for [`Limits::max_gap_bytes`] were written.
    gaps: u64,
    /// Whether this only finds out variables. See [`Encoder::try_out`].
    trying: bool,
    /// Whether a field was missing that something refers to.
    guessed: bool,
}

/// The state of [`Encoder::settle`].
#[derive(Default)]
struct Pass<'a> {
    /// Whether something has to wait for a value that is not known yet.
    waiting: bool,
    /// The unknown slots in calculations with several unknown values.
    undecided: Vec<usize>,
    /// Whether a value or a region was added.
    progress: bool,
    /// Whether to look into all branches if it is not known which one applies.
    all_branches: bool,
    /// Whether to look into them only for the sizes that variables depend on.
    only_variables: bool,
    /// The variables with known values that have missing fields in their calculations.
    equations: Vec<Equation<'a>>,
    /// What is missing in the calculations of variables without known values.
    open: Vec<usize>,
    /// Whether variables in other schemes count as 0 what is missing there.
    accept_guesses: bool,
    /// The numbers of the fields where this would be necessary.
    guessed: Vec<usize>,
    /// Whether this is such a branch.
    uncertain: bool,
    /// Whether the byte order at this point depends on a condition that is not known.
    uncertain_endian: bool,
    /// Slots that variables refer to, in branches of which it is not known whether they apply.
    unsure: Vec<usize>,
}

fn fail<T, E: Failure>(message: impl Into<String>) -> Result<T, E> {
    Err(CodecError::new(message).into())
}

impl<'a, S: Source> Encoder<'a, S> {
    /// The values of the parameters must be the last slots. `known` holds pairs of another
    /// slot and a slot of the outer scheme at `outer`, which may know its value. Without a
    /// value, no field is given. Leaves the slots of the scheme for the caller, who must
    /// remove them.
    fn scheme(
        &mut self,
        id: usize,
        value: Option<&S::Value>,
        known: &[(usize, usize)],
        outer: usize,
        depth: usize,
    ) -> Result<(), S::Error> {
        if depth > self.limits.max_depth {
            let limit = self.limits.max_depth;
            return fail(format!("schemes are nested more than {limit} levels deep"));
        }
        self.stack.check()?;
        let plan = &self.program.schemes[id];
        let given = value.map_or(Ok(0), |value| self.source.field_count(value))?;
        let base = self.slots.len() - plan.parameters;
        self.add_slots(plan, known, base, outer);
        let endian = self.endian;
        let mut used = 0;
        let written = !plan.variables.is_empty()
            && self.body_with_variables(plan, value, known, outer, base, depth, &mut used)?;
        if !written {
            if let Some(fields) = &plan.plain_sizes {
                self.add_plain_sizes(fields, value, base)?;
            } else if plan.dynamic {
                self.settle(plan, value, base, depth)?;
                self.endian = endian;
            }
            self.body(&plan.body, value, base, depth, &mut used)?;
            self.endian = endian;
        }
        self.arrays.end(plan, &self.slots[base..]);
        if !self.regions.is_empty() {
            self.regions.retain(|(b, ..)| *b != base);
        }
        if used != given {
            let mut names = Vec::new();
            self.active_names(&plan.body, value, base, &mut names);
            let known = |name: &str| names.contains(&name);
            let unknown = value.map(|value| self.source.unknown_field(value, &known));
            if let Some(name) = unknown.transpose()?.flatten() {
                let scheme = &plan.name;
                let message = if contains(&plan.body, &name, self.program.names()) {
                    "must not be set, because its condition does not apply".to_string()
                } else {
                    format!("scheme `{scheme}` has no such field")
                };
                return Err(in_field(CodecError::new(message).into(), &name));
            }
        }
        Ok(())
    }

    /// Adds the slots of a scheme after its parameters. See [`scheme`](Self::scheme).
    #[inline]
    fn add_slots(
        &mut self,
        plan: &SchemePlan,
        known: &[(usize, usize)],
        base: usize,
        outer: usize,
    ) {
        self.slots.resize(base + plan.slots, 0);
        self.states.resize(base + plan.slots, State::Unknown);
        self.arrays.start(plan, &mut self.slots[base..]);
        for &(_, slot) in &plan.previous {
            let state = match self.slots[base + slot] {
                ABSENT => State::Absent,
                _ => State::Given,
            };
            self.states[base + slot] = state;
        }
        for &(slot, from) in known {
            let state = self.states[outer + from];
            if !matches!(state, State::Missing | State::Pending | State::Absent) {
                self.set(base + slot, state, self.slots[outer + from]);
            }
        }
    }

    #[inline]
    fn add_plain_sizes(
        &mut self,
        fields: &[(NameId, TypePlan)],
        value: Option<&S::Value>,
        base: usize,
    ) -> Result<(), S::Error> {
        // A value for a field whose condition does not apply is an error anyway.
        let mut pass = Pass::default();
        for (name, ty) in fields {
            if let Some(value) = self.get(value, *name)? {
                self.measure(ty, &value, base, &mut pass)
                    .map_err(|e| in_field(e, &self.program.names()[*name]))?;
            }
        }
        Ok(())
    }

    /// Writes the body of a scheme with calculated variables, if this takes more or less than for
    /// other schemes. Otherwise returns `false` and writes nothing.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn body_with_variables(
        &mut self,
        plan: &'a SchemePlan,
        value: Option<&S::Value>,
        known: &[(usize, usize)],
        outer: usize,
        base: usize,
        depth: usize,
        used: &mut usize,
    ) -> Result<bool, S::Error> {
        let endian = self.endian;
        if plan.is_flat {
            // Nearly always, nothing is missing, and finding this out first takes longer.
            if self.flat_body(plan, value, base, depth, used)? {
                return Ok(true);
            }
            self.slots.truncate(base + plan.parameters);
            self.states.truncate(base + plan.parameters);
            self.add_slots(plan, known, base, outer);
            self.endian = endian;
            *used = 0;
        } else if plan.plain_sizes.is_none() && plan.dynamic
            || !self.can_compute_parts(plan, value, base)?
        {
            return Ok(false);
        }
        self.settle(plan, value, base, depth)?;
        self.endian = endian;
        self.body(&plan.body, value, base, depth, used)?;
        Ok(true)
    }

    /// Writes a scheme for which [`SchemePlan::is_flat`] is true. Returns `false` and writes
    /// nothing if fields are missing that could be computed from variables.
    fn flat_body(
        &mut self,
        plan: &'a SchemePlan,
        value: Option<&S::Value>,
        base: usize,
        depth: usize,
        used: &mut usize,
    ) -> Result<bool, S::Error> {
        let (end, last) = (self.output.len(), self.output.last().copied());
        let (used_bits, checks, open) = (self.used_bits, self.checks.len(), self.open);
        let gaps = self.gaps;
        let guessed = std::mem::replace(&mut self.guessed, false);
        let mut slots = plan.variables.iter().filter_map(|v| v.1);
        let known = slots.any(|slot| self.states[base + slot] != State::Unknown);
        if let Some(fields) = &plan.plain_sizes {
            self.add_plain_sizes(fields, value, base)?;
        }
        let result = self.body(&plan.body, value, base, depth, used);
        let missing = std::mem::replace(&mut self.guessed, guessed);
        if !missing || !(known || self.gives_variable(plan, value)?) {
            self.guessed |= missing;
            return result.map(|()| true);
        }
        self.output.truncate(end);
        if let (Some(byte), Some(last)) = (self.output.last_mut(), last) {
            *byte = last;
        }
        (self.used_bits, self.open, self.gaps) = (used_bits, open, gaps);
        self.checks.truncate(checks);
        Ok(false)
    }

    /// A field of a scheme, if the caller gives it.
    #[inline]
    fn get(&self, scheme: Option<&S::Value>, name: NameId) -> Result<Option<S::Value>, S::Error> {
        match scheme {
            Some(scheme) => self.source.field(scheme, name),
            None => Ok(None),
        }
    }

    /// Whether the value of a variable is known and something in a calculation is missing.
    fn can_compute_parts(
        &self,
        plan: &SchemePlan,
        value: Option<&S::Value>,
        base: usize,
    ) -> Result<bool, S::Error> {
        for &slot in &plan.parts {
            if self.states[base + slot] == State::Unknown
                && self.given(&plan.slot_plans[slot], value)?.is_none()
            {
                let mut slots = plan.variables.iter().filter_map(|v| v.1);
                return Ok(slots.any(|slot| self.states[base + slot] != State::Unknown)
                    || self.gives_variable(plan, value)?);
            }
        }
        Ok(false)
    }

    fn gives_variable(
        &self,
        plan: &SchemePlan,
        value: Option<&S::Value>,
    ) -> Result<bool, S::Error> {
        for (name, _) in &plan.variables {
            if self.get(value, *name)?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Finds the values of the slots before anything is written, because size fields
    /// come before the data that they describe.
    fn settle(
        &mut self,
        plan: &'a SchemePlan,
        value: Option<&S::Value>,
        base: usize,
        depth: usize,
    ) -> Result<(), S::Error> {
        for (slot, description) in plan.slot_plans.iter().enumerate().skip(plan.parameters) {
            if self.states[base + slot] != State::Unknown {
                continue;
            }
            let given = match &description.element {
                None => self.given(description, value)?,
                Some(path) => self.given_list(description, path, value)?,
            };
            if let Some(given) = given {
                self.set(base + slot, State::Given, given);
            } else if description.calculated {
                self.states[base + slot] = State::Pending;
            } else if !description.in_size && !description.in_calculation {
                self.set_default(base + slot, description);
            }
        }
        let endian = self.endian;
        let mut all_branches = false;
        let mut only_variables = false;
        let mut accept_guesses = false;
        let mut guessed = Vec::new();
        loop {
            let mut pass = Pass {
                all_branches: all_branches || only_variables,
                only_variables,
                accept_guesses,
                guessed,
                ..Pass::default()
            };
            self.endian = endian;
            self.look_ahead(&plan.body, value, base, depth, &mut pass)?;
            guessed = std::mem::take(&mut pass.guessed);
            if !pass.waiting {
                break;
            }
            if pass.progress {
                (only_variables, accept_guesses) = (false, false);
                continue;
            }
            // First everything that variables tell, then default values and 0.
            if !only_variables {
                if self.compute_parts(plan, &pass, &pass.open, base) {
                    continue;
                }
                let unknown = plan.parts.iter();
                let mut unknown = unknown.map(|slot| self.states[base + slot]);
                if !all_branches && unknown.any(|state| state == State::Unknown) {
                    only_variables = true;
                    continue;
                }
            } else {
                only_variables = false;
                if self.compute_parts(plan, &pass, &[], base) {
                    continue;
                }
            }
            if !accept_guesses && !guessed.is_empty() {
                accept_guesses = true;
                continue;
            }
            let mut progress = false;
            for &slot in &plan.parts {
                let description = &plan.slot_plans[slot];
                if self.states[base + slot] == State::Unknown && !description.in_size {
                    self.set_default(base + slot, description);
                    progress = true;
                }
            }
            if progress {
                continue;
            }
            let with_default = pass.undecided.iter().map(|slot| slot - base);
            let with_default = with_default.filter(|&i| plan.slot_plans[i].default.is_some());
            let first = with_default.min_by_key(|&i| &plan.slot_plans[i].numbers);
            if let Some(slot) = first {
                self.set_default(base + slot, &plan.slot_plans[slot]);
            } else if !all_branches {
                all_branches = true;
            } else {
                break;
            }
        }
        for (slot, description) in plan.slot_plans.iter().enumerate() {
            if self.states[base + slot] == State::Unknown {
                self.set_default(base + slot, description);
            }
        }
        Ok(())
    }

    /// Computes missing fields from the variables with known values, except for those in
    /// `open`. Returns whether there are any.
    fn compute_parts(
        &mut self,
        plan: &'a SchemePlan,
        pass: &Pass<'a>,
        open: &[usize],
        base: usize,
    ) -> bool {
        if pass.equations.is_empty() {
            return false;
        }
        let slots = self.states[base..].iter().zip(&self.slots[base..]);
        let known = slots.map(|(state, value)| match state {
            State::Unknown => Known::Unknown,
            State::Pending => Known::Pending,
            state => Known::Value(*value, *state == State::Given),
        });
        let (known, equations) = (known.collect(), pass.equations.clone());
        let found = parts::solve(self.program, plan, known, &self.arrays, equations, open);
        for &(slot, value) in &found {
            self.set(base + slot, State::Computed, value);
        }
        !found.is_empty()
    }

    fn set(&mut self, slot: usize, state: State, value: i128) {
        self.states[slot] = state;
        self.slots[slot] = value;
    }

    /// Whether sizes and conditions can use the value of a slot.
    fn is_known(&self, slot: usize) -> bool {
        !matches!(self.states[slot], State::Unknown | State::Pending)
    }

    fn set_default(&mut self, slot: usize, plan: &SlotPlan) {
        match plan.default {
            Some(value) => self.set(slot, State::Given, value),
            None => self.set(slot, State::Missing, 0),
        }
    }

    /// The value that the caller gives for a slot. Values of a wrong type are ignored
    /// here: writing the field reports them.
    fn given(&self, slot: &SlotPlan, scheme: Option<&S::Value>) -> Result<Option<i128>, S::Error> {
        let Some(value) = self.follow(&slot.path, scheme)? else {
            return Ok(None);
        };
        if slot.count {
            return Ok(self.count(&value));
        }
        if let Some(base) = slot.number {
            let text = self.source.string(&value).ok();
            return Ok(text.map(|text| variable::text_slot(&text, base)));
        }
        Ok(self.number_in(&value, slot.enumeration).ok())
    }

    /// What a slot holds for the number of elements in an array.
    fn count(&self, array: &S::Value) -> Option<i128> {
        let count = match self.source.bytes(array) {
            Some(bytes) => bytes.len(),
            None => self.source.list_len(array).ok()?,
        };
        Some(count as i128)
    }

    /// The value at the end of a path, if the caller gives it.
    fn follow(
        &self,
        path: &[NameId],
        scheme: Option<&S::Value>,
    ) -> Result<Option<S::Value>, S::Error> {
        let Some((first, rest)) = path.split_first() else {
            return Ok(None);
        };
        let Some(mut value) = self.get(scheme, *first)? else {
            return Ok(None);
        };
        for name in rest {
            if self.source.field_count(&value).is_err() {
                return Ok(None);
            }
            match self.source.field(&value, *name)? {
                Some(inner) => value = inner,
                None => return Ok(None),
            }
        }
        Ok(Some(value))
    }

    fn number_in(&self, value: &S::Value, enumeration: Option<EnumId>) -> Result<i128, S::Error> {
        match enumeration {
            Some(id) => self.source.enumeration(value, id),
            None => self.source.integer(value),
        }
    }

    /// Like [`given`](Self::given), for the values of an array. `None` if one is missing.
    fn given_list(
        &mut self,
        slot: &SlotPlan,
        path: &[NameId],
        scheme: Option<&S::Value>,
    ) -> Result<Option<i128>, S::Error> {
        let Some(array) = self.follow(&slot.path, scheme)? else {
            return Ok(None);
        };
        if path.is_empty() {
            let list = self.numbers_in(&array, slot.enumeration).ok();
            return Ok(list.map(|list| self.add_list(list)));
        }
        let Ok(items) = self.source.list(&array) else {
            return Ok(None);
        };
        let mut list = Vec::with_capacity(items.len());
        for item in &items {
            if self.source.field_count(item).is_err() {
                return Ok(None);
            }
            let value = self.follow(path, Some(item))?;
            match value.map(|value| self.number_in(&value, slot.enumeration)) {
                Some(Ok(value)) => list.push(value),
                _ => return Ok(None),
            }
        }
        Ok(Some(self.add_list(list)))
    }

    /// The values of an array of integers or enums.
    fn numbers_in(
        &self,
        array: &S::Value,
        enumeration: Option<EnumId>,
    ) -> Result<Vec<i128>, S::Error> {
        if let Some(bytes) = self.source.bytes(array) {
            return Ok(bytes.iter().map(|&byte| byte.into()).collect());
        }
        let items = self.source.list(array)?;
        let items = items.iter().map(|item| self.number_in(item, enumeration));
        items.collect()
    }

    /// Returns what a slot holds for the list.
    fn add_list(&mut self, list: Vec<i128>) -> i128 {
        self.arrays.lists.push(List::new(list));
        self.arrays.lists.len() as i128
    }

    /// Goes through the fields with dynamic sizes, and computes what their sizes tell.
    fn look_ahead(
        &mut self,
        body: &'a [Node],
        value: Option<&S::Value>,
        base: usize,
        depth: usize,
        pass: &mut Pass<'a>,
    ) -> Result<(), S::Error> {
        for node in body {
            match node {
                Node::Field(field) if field.dynamic || field.has_variables => {
                    let given = self.get(value, field.name)?;
                    if field.has_variables {
                        self.look_at_variables(field, given.as_ref(), base, depth, pass);
                    }
                    if field.dynamic {
                        self.look_at_field(field, given, base, depth, pass)
                            .map_err(|e| in_field(e, &self.program.names()[field.name]))?;
                    }
                }
                Node::Field(field) | Node::Hidden(field) => {
                    if let TypePlan::Variable(e) = &field.ty {
                        self.look_at_variable(field, e, value, base, pass)?;
                    }
                }
                Node::Endian(endian) => {
                    self.endian = Some(*endian);
                    pass.uncertain_endian = pass.uncertain;
                }
                Node::Align => {}
                Node::Conditional(branches) => match self.known_branch(branches, value, base) {
                    Some(body) => {
                        self.leave_out(branches, body, base);
                        self.look_ahead(body, value, base, depth, pass)?;
                    }
                    None => {
                        pass.waiting = true;
                        let before = std::mem::replace(&mut pass.uncertain, true);
                        let looked_at = if pass.all_branches {
                            &branches[..]
                        } else {
                            &[]
                        };
                        for branch in looked_at {
                            self.look_ahead(&branch.body, value, base, depth, pass)?;
                        }
                        let unsure = branches.iter().flat_map(|b| &b.optional);
                        pass.unsure.extend(unsure.map(|slot| base + slot));
                        pass.uncertain = before;
                        pass.uncertain_endian |= branches.iter().any(|b| sets_endian(&b.body));
                    }
                },
            }
        }
        Ok(())
    }

    /// Notes that the fields in the branches other than `body` are not there.
    #[inline]
    fn leave_out(&mut self, branches: &[Branch], body: &[Node], base: usize) {
        for branch in branches {
            if !branch.optional.is_empty() && !std::ptr::eq(&*branch.body, body) {
                for slot in &branch.optional {
                    self.set(base + slot, State::Absent, ABSENT);
                }
            }
        }
    }

    /// Calculates a variable, if everything that it refers to is known.
    fn look_at_variable(
        &mut self,
        field: &'a FieldPlan,
        e: &'a Expr,
        value: Option<&S::Value>,
        base: usize,
        pass: &mut Pass<'a>,
    ) -> Result<(), S::Error> {
        let mut known = true;
        e.each_slot(&mut |s| {
            let s = base + s;
            if self.states[s] == State::Unknown {
                pass.undecided.push(s);
            }
            known &= self.is_known(s) && !pass.unsure.contains(&s);
        });
        let slot = field.slot.map(|slot| base + slot);
        if known {
            let Some(slot) = slot else {
                return Ok(());
            };
            // Writing reports problems with the calculation.
            if let Ok(value) = e.evaluate(&self.scope(base)) {
                if self.states[slot] == State::Conflict && self.uses_missing(e, base) {
                    return Ok(());
                }
                // The fields may not lead to the value that was computed.
                pass.progress |= !self.is_known(slot) || self.slots[slot] != value;
                self.set_variable(e, slot, value, base);
            }
            return Ok(());
        }
        let target = match slot {
            Some(slot) => {
                let has_target = matches!(self.states[slot], State::Given | State::Computed);
                has_target.then(|| self.slots[slot])
            }
            None => {
                let given = self.get(value, field.name)?;
                given.and_then(|given| self.source.integer(&given).ok())
            }
        };
        pass.waiting |= target.is_some() || slot.is_some_and(|slot| !self.is_known(slot));
        match target {
            Some(target) => pass.equations.push(Equation { field, target }),
            None => e.each_slot(&mut |s| {
                if !self.is_known(base + s) {
                    pass.open.push(s);
                }
            }),
        }
        Ok(())
    }

    /// Whether nothing gives a value that the expression uses.
    fn uses_missing(&self, e: &Expr, base: usize) -> bool {
        let mut missing = false;
        e.each_slot(&mut |s| missing |= self.states[base + s] == State::Missing);
        missing
    }

    /// `slot` is the position among all slots.
    fn set_variable(&mut self, e: &Expr, slot: usize, value: i128, base: usize) {
        let state = if self.uses_missing(e, base) {
            State::Missing
        } else {
            State::Given
        };
        self.set(slot, state, value);
    }

    /// Finds out the variables in a scheme or an array that expressions refer to.
    #[cold]
    fn look_at_variables(
        &mut self,
        field: &'a FieldPlan,
        given: Option<&S::Value>,
        base: usize,
        depth: usize,
        pass: &mut Pass<'a>,
    ) {
        let (Some(value), Some(kept)) = (given, &field.kept) else {
            return;
        };
        let states = kept.slots().map(|slot| self.states[base + slot]);
        let (mut pending, mut known) = (false, !pass.uncertain && !pass.uncertain_endian);
        for state in states {
            pending |= state == State::Pending;
            known &= state != State::Unknown;
        }
        if !pending {
            return;
        }
        let ty = field.ty.unwrap_sized();
        ty.each_slot(&mut |slot| known &= self.is_known(base + slot));
        // Without the limit to one level, every level would double the work.
        known &= !self.trying;
        known &= pass.accept_guesses || !pass.guessed.contains(&field.number);
        if known {
            let accept = pass.accept_guesses;
            match self.try_out(field, ty, kept, value, base, depth, accept) {
                Ok(true) => {
                    pass.progress = true;
                    return;
                }
                Ok(false) => pass.guessed.push(field.number),
                Err(_) => {}
            }
        }
        pass.waiting = true;
    }

    /// Writes a field only to find out its variables. If this fails, writing it at its place
    /// reports the problem, or the values that were missing are known then. Unless guesses
    /// are accepted, this returns `false` if a field is missing that could tell them.
    #[allow(clippy::too_many_arguments)]
    fn try_out(
        &mut self,
        field: &'a FieldPlan,
        ty: &'a TypePlan,
        kept: &Kept,
        value: &S::Value,
        base: usize,
        depth: usize,
        accept_guesses: bool,
    ) -> Result<bool, S::Error> {
        let slots = kept.slots().map(|slot| base + slot);
        let before = slots.map(|slot| (slot, self.states[slot], self.slots[slot]));
        let before: Vec<_> = before.collect();
        let output = std::mem::take(&mut self.output);
        let placed = std::mem::take(&mut self.placed);
        let used_bits = std::mem::take(&mut self.used_bits);
        let checks = std::mem::take(&mut self.checks);
        let (open, endian, index) = (self.open, self.endian, self.arrays.index);
        let (inner, regions, gaps) = (self.slots.len(), self.regions.len(), self.gaps);
        self.trying = true;
        self.guessed = false;
        let result = self.exporting(field, ty, value, base, depth);
        self.trying = false;
        // What was written is not kept.
        self.gaps = gaps;
        let result = result.map(|()| accept_guesses || !self.guessed);
        self.regions.truncate(regions);
        self.remove_slots(inner);
        (self.open, self.endian, self.arrays.index) = (open, endian, index);
        self.arrays.follows = false;
        self.checks = checks;
        self.used_bits = used_bits;
        self.placed = placed;
        self.output = output;
        for (slot, state, value) in before {
            // Only the variables are new.
            if !matches!(result, Ok(true)) || state != State::Pending {
                self.set(slot, state, value);
            }
        }
        result
    }

    /// The branch that applies, if the values in the conditions are known.
    fn known_branch(
        &self,
        branches: &'a [Branch],
        value: Option<&S::Value>,
        base: usize,
    ) -> Option<&'a [Node]> {
        for branch in branches {
            if let Some(condition) = &branch.condition {
                let mut known = true;
                condition.each_slot(&mut |s| known &= self.is_known(base + s));
                if !known {
                    return None;
                }
                // Writing reports problems with the calculation.
                if branch.measured.is_some() {
                    return Some(self.guess(branches, value, base).ok()?.0);
                }
                if condition.evaluate(&self.scope(base)).ok()? == 0 {
                    continue;
                }
            }
            return Some(&branch.body);
        }
        Some(&[])
    }

    /// The branch that applies, if a condition depends on the end of the region: the one
    /// whose fields fit the given values best. Returns what to check at the end.
    #[cold]
    #[allow(clippy::type_complexity)]
    fn guess(
        &self,
        branches: &'a [Branch],
        value: Option<&S::Value>,
        base: usize,
    ) -> Result<(&'a [Node], Vec<Check<'a>>), S::Error> {
        let mut candidates: Vec<(Option<(Expr, &str)>, &[Node])> = Vec::new();
        let mut complete = false;
        for branch in branches {
            let condition = match (&branch.condition, &branch.measured) {
                (None, _) => Expr::Constant(1),
                (Some(condition), Some(_)) => self.fold(condition, base),
                (Some(condition), None) => Expr::Constant(self.evaluate(condition, base)?),
            };
            let text = branch.measured.as_deref().unwrap_or_default();
            match condition {
                Expr::Constant(0) => {}
                Expr::Constant(_) => {
                    candidates.push((None, &branch.body));
                    complete = true;
                    break;
                }
                Expr::Problem(problem) => return fail(problem),
                e => candidates.push((Some((e, text)), &branch.body)),
            }
        }
        if !complete {
            candidates.push((None, &[]));
        }
        let mut given = Vec::new();
        for (_, body) in &candidates {
            for name in names_in(body) {
                if !given.contains(&name) && self.get(value, name)?.is_some() {
                    given.push(name);
                }
            }
        }
        let misfit = |body: &[Node]| {
            let names = names_in(body);
            let extra = given.iter().filter(|name| !names.contains(name));
            // Fields in conditional blocks may be absent.
            let missing = body.iter().filter(|node| match node {
                Node::Field(field) => {
                    !given.contains(&field.name) && !matches!(field.ty, TypePlan::Variable(_))
                }
                _ => false,
            });
            (extra.count(), missing.count())
        };
        let best = (0..candidates.len()).min_by_key(|&i| misfit(candidates[i].1));
        let best = best.unwrap_or(0);
        let body = candidates[best].1;
        let conditions = candidates.into_iter().take(best + 1).enumerate();
        let checks = conditions.filter_map(|(i, (condition, _))| {
            let (e, text) = condition?;
            Some(Check {
                e,
                text,
                expected: Expected::Branch(i == best),
                path: Vec::new(),
            })
        });
        Ok((body, checks.collect()))
    }

    fn look_at_field(
        &mut self,
        field: &'a FieldPlan,
        given: Option<S::Value>,
        base: usize,
        depth: usize,
        pass: &mut Pass<'a>,
    ) -> Result<(), S::Error> {
        let Some(value) = given else {
            if let (TypePlan::String { encoding, size }, Some(Value::String(text)), false) =
                (&field.ty, &field.default, pass.uncertain)
            {
                self.add_size(size, encoding.encoded_len(text), base, pass);
            }
            return Ok(());
        };
        let TypePlan::Sized { inner, size } = &field.ty else {
            return self.measure(&field.ty, &value, base, pass);
        };
        self.measure(inner, &value, base, pass)?;
        if pass.uncertain || matches!(size, SizePlan::Fixed(_) | SizePlan::Measured(..)) {
            return Ok(());
        }
        let written = self.regions.iter();
        let mut written = written.filter(|(b, name, _)| *b == base && *name == field.name);
        let len = match written.next() {
            Some((.., bytes)) => bytes.len(),
            None => {
                let mut known = !pass.uncertain_endian;
                inner.each_slot(&mut |s| known &= self.is_known(base + s));
                if !known {
                    pass.waiting = true;
                    return Ok(());
                }
                let bytes = self.write_region(field, inner, &value, base, depth)?;
                let len = bytes.len();
                self.regions.push((base, field.name, bytes));
                pass.progress = true;
                len
            }
        };
        self.add_size(size, len, base, pass);
        Ok(())
    }

    /// Collects the sizes of a field with a dynamic size. Values of a wrong type are
    /// skipped here: another branch may use the name with another type, and writing
    /// the field reports the problem otherwise.
    fn measure(
        &mut self,
        ty: &TypePlan,
        value: &S::Value,
        base: usize,
        pass: &mut Pass<'a>,
    ) -> Result<(), S::Error> {
        match ty {
            TypePlan::Array { element, size } => {
                if let Some(bytes) = self.source.bytes(value) {
                    self.add_size(size, bytes.len(), base, pass);
                } else if let Ok(count) = self.source.list_len(value) {
                    self.add_size(size, count, base, pass);
                    if element.has_dynamic_size() {
                        for (index, item) in self.source.list(value)?.iter().enumerate() {
                            self.arrays.index = index;
                            self.measure(element, item, base, pass)?;
                        }
                    }
                }
            }
            TypePlan::String { encoding, size } => {
                if let Ok(text) = self.source.string(value) {
                    self.add_size(size, encoding.encoded_len(&text), base, pass);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Computes the value of a field from the actual size of the data.
    #[inline]
    fn add_size(&mut self, size: &SizePlan, actual: usize, base: usize, pass: &mut Pass<'a>) {
        // Most sizes are just a field.
        if let SizePlan::Slot(slot, _) = size {
            let (slot, actual) = (base + slot, actual as i128);
            match self.states[slot] {
                State::Unknown if pass.only_variables => {}
                state @ (State::Unknown | State::Pending) => {
                    self.set(slot, State::Computed, actual);
                    pass.progress = true;
                    // The fields in the calculation of a variable are still missing.
                    pass.waiting |= state == State::Pending;
                }
                State::Computed if self.slots[slot] != actual && !pass.only_variables => {
                    self.states[slot] = State::Conflict;
                }
                _ => {}
            }
            return;
        }
        if let SizePlan::Measured(..) = size {
            return;
        }
        let mut unknown = Vec::new();
        let mut computed = Vec::new();
        let mut pending = false;
        size.each_slot(&mut |slot| match self.states[base + slot] {
            State::Unknown => unknown.push(slot),
            State::Computed => computed.push(slot),
            State::Pending => {
                unknown.push(slot);
                pending = true;
            }
            _ => {}
        });
        if (pending && unknown.len() > 1) || (pass.only_variables && !pending) {
            pass.waiting = true;
            return;
        }
        let actual = actual as i128;
        match unknown[..] {
            [] => {
                let result = size.evaluate(&self.scope(base));
                if result.is_some_and(|size| size != Ok(actual)) {
                    for slot in computed {
                        self.states[base + slot] = State::Conflict;
                    }
                }
                return;
            }
            [slot] => {
                if let Some(value) = size.solve(slot, actual, &self.scope(base)) {
                    self.set(base + slot, State::Computed, value);
                    pass.progress = true;
                    pass.waiting |= pending;
                    return;
                }
            }
            _ => {}
        }
        pass.waiting = true;
        if !pending {
            let unknown = unknown.iter().map(|slot| base + slot);
            pass.undecided.extend(unknown);
        }
    }

    /// Writes something with its own output, which offsets refer to.
    fn region(
        &mut self,
        write: impl FnOnce(&mut Self) -> Result<(), S::Error>,
    ) -> Result<Vec<u8>, S::Error> {
        let output = std::mem::take(&mut self.output);
        let placed = std::mem::take(&mut self.placed);
        let used_bits = std::mem::take(&mut self.used_bits);
        let checks = std::mem::take(&mut self.checks);
        let origin = std::mem::replace(&mut self.origin, Expr::Constant(0));
        let open = std::mem::take(&mut self.open);
        write(self)?;
        if !self.placed.is_empty() || !self.checks.is_empty() {
            self.find_end()?;
            self.fill_offsets()?;
        }
        self.open = open;
        self.origin = origin;
        self.checks = checks;
        self.used_bits = used_bits;
        self.placed = placed;
        Ok(std::mem::replace(&mut self.output, output))
    }

    /// Finds out how many bytes the region has, and sets and checks what depends on it.
    fn find_end(&mut self) -> Result<(), S::Error> {
        let mut placed = std::mem::take(&mut self.placed);
        let checks = std::mem::take(&mut self.checks);
        let names = self.program.names();
        let ends = placed.iter().filter(|p| p.from_end.is_none());
        let ends = ends.map(|p| p.offset.saturating_add(p.bytes.len()));
        let written = ends.fold(self.output.len(), usize::max);
        // Fields at offsets from the end follow everything else, if they can. Otherwise
        // they have to lie within what is there.
        let mut after = None;
        if !self.open {
            for p in &placed {
                let end = p.from_end.as_ref().and_then(|offset| {
                    let end = offset.solve(0, written as i128, &Scope::of(&[0]))?;
                    usize::try_from(end).ok()
                });
                after = after.max(end);
            }
        }
        let mut problem = None;
        for end in after.into_iter().chain([written]) {
            let found = place_from_end(&mut placed, written, end, names)
                .and_then(|()| checks.iter().try_for_each(|check| check.run(end, names)));
            match found {
                Ok(()) => {
                    self.placed = placed;
                    return Ok(());
                }
                Err(error) => problem = problem.or(Some(error)),
            }
        }
        Err(problem.expect("there is at least one end to try").into())
    }

    /// Adds what belongs to offsets to the output of the region.
    fn fill_offsets(&mut self) -> Result<(), S::Error> {
        let mut placed = std::mem::take(&mut self.placed);
        placed.sort_by_key(|p| p.offset);
        let sequential = self.output.len();
        for Placed {
            offset,
            bytes,
            name,
            ..
        } in &placed
        {
            let result = if *offset > self.output.len() {
                self.fill_gap(*offset - self.output.len())
            } else {
                // Later offsets are not smaller, so the output is complete up to here.
                let pairs = self.output[*offset..].iter().zip(bytes);
                match pairs.into_iter().position(|(old, new)| old != new) {
                    Some(position) => fail(format!(
                        "overlaps other data at byte {}, which is different",
                        offset + position
                    )),
                    None => Ok(()),
                }
            };
            result.map_err(|e| in_field(e, &self.program.names()[*name]))?;
            let overlap = bytes.len().min(self.output.len() - offset);
            self.output.extend_from_slice(&bytes[overlap..]);
        }
        let end = self.output.len();
        let extended = placed.iter().filter(|p| p.open);
        let mut extended = extended.filter(|p| p.offset + p.bytes.len() < end);
        if let Some(p) = extended.next() {
            let error = CodecError::new(format!(
                "reaches to the end of the data, but {} bytes follow",
                end - p.offset - p.bytes.len()
            ));
            return Err(in_field(error.into(), &self.program.names()[p.name]));
        }
        if self.open && sequential < end {
            return fail(format!(
                "a field reaches to the end of the data, but {} bytes at offsets follow",
                end - sequential
            ));
        }
        Ok(())
    }

    /// Writes bytes that belong to no field.
    fn fill_gap(&mut self, size: usize) -> Result<(), S::Error> {
        let Some(gaps) = self.limits.add_gap(self.gaps, size) else {
            let limit = self.limits.max_gap_bytes;
            return fail(format!("more than {limit} bytes belong to no field"));
        };
        self.gaps = gaps;
        self.pad(size)
    }

    fn pad(&mut self, size: usize) -> Result<(), S::Error> {
        if self.output.try_reserve(size).is_err() {
            return fail("the data is too large for the memory");
        }
        self.output.resize(self.output.len() + size, 0);
        Ok(())
    }

    /// Writes a field at an offset. It is added to the output at the end of the region.
    #[cold]
    fn at_offset(
        &mut self,
        field: &'a FieldPlan,
        offset: &Expr,
        given: Option<S::Value>,
        base: usize,
        depth: usize,
    ) -> Result<(), S::Error> {
        if self.uses_missing(offset, base) {
            return fail("the field with its offset needs a value");
        }
        let (offset, from_end) = match self.fold(offset, base) {
            Expr::Constant(offset) => match usize::try_from(offset) {
                Ok(offset) => (offset, None),
                Err(_) => return fail(format!("the offset {offset} is out of range")),
            },
            Expr::Problem(problem) => return fail(problem),
            e => (0, Some(e)),
        };
        let origin = from_end.clone().unwrap_or(Expr::Constant(offset as i128));
        let origin = std::mem::replace(&mut self.origin, origin);
        let output = std::mem::take(&mut self.output);
        let open = std::mem::take(&mut self.open);
        self.used_bits = 0;
        self.field(field, given, base, depth)?;
        self.used_bits = 0;
        let open = std::mem::replace(&mut self.open, open);
        self.origin = origin;
        let bytes = std::mem::replace(&mut self.output, output);
        self.placed.push(Placed {
            offset,
            from_end,
            bytes,
            name: field.name,
            open,
        });
        Ok(())
    }

    fn evaluate(&self, e: &Expr, base: usize) -> Result<i128, S::Error> {
        e.evaluate(&self.scope(base)).or_else(fail)
    }

    /// What expressions refer to that do not depend on the end of the region.
    fn scope(&self, base: usize) -> Scope<'_> {
        Scope {
            arrays: &self.arrays,
            ..Scope::of(&self.slots[base..])
        }
    }

    fn fold(&self, e: &Expr, base: usize) -> Expr {
        let position = Expr::Constant(self.output.len() as i128);
        let position = match &self.origin {
            Expr::Constant(0) => position,
            origin => Expr::Binary(Box::new(origin.clone()), Operator::Add, Box::new(position)),
        };
        e.fold(&self.scope(base), &position)
    }

    /// Adds a field or an element to the path of the checks after the first `from`.
    #[inline]
    fn locate(&mut self, from: usize, step: Step) {
        for check in &mut self.checks[from..] {
            check.path.push(step);
        }
    }

    fn push_arguments(&mut self, arguments: &[Expr], base: usize) -> Result<(), S::Error> {
        for argument in arguments {
            let value = self.evaluate(argument, base)?;
            self.slots.push(value);
            self.states.push(State::Given);
        }
        Ok(())
    }

    fn write_region(
        &mut self,
        field: &'a FieldPlan,
        inner: &'a TypePlan,
        value: &S::Value,
        base: usize,
        depth: usize,
    ) -> Result<Vec<u8>, S::Error> {
        self.region(|encoder| encoder.exporting(field, inner, value, base, depth))
    }

    /// Writes a value and keeps what expressions need from it: the slots that the field
    /// exports, lists of the values in an array, or the number in a text.
    fn exporting(
        &mut self,
        field: &FieldPlan,
        ty: &'a TypePlan,
        value: &S::Value,
        base: usize,
        depth: usize,
    ) -> Result<(), S::Error> {
        let Some(kept) = &field.kept else {
            return self.value(ty, value, base, depth);
        };
        let (id, arguments) = match ty {
            TypePlan::Scheme(id, arguments) => (id, arguments),
            TypePlan::Array { element, size } => {
                if kept.collects.is_empty() {
                    self.value(ty, value, base, depth)?;
                } else {
                    self.collecting(kept, element, size, value, base, depth)?;
                }
                for slot in &kept.counts {
                    if let Some(count) = self.count(value) {
                        self.set(base + slot, State::Given, count);
                    }
                }
                return Ok(());
            }
            TypePlan::String { encoding, size } => {
                let text = self.source.string(value)?;
                self.keep_numbers(kept, &text, base);
                return self.string(&text, *encoding, size, base);
            }
            _ => unreachable!("only schemes, arrays and strings have parts"),
        };
        self.exporting_scheme(kept, *id, arguments, Some(value), base, depth)
    }

    #[inline]
    fn exporting_scheme(
        &mut self,
        kept: &Kept,
        id: usize,
        arguments: &[Expr],
        value: Option<&S::Value>,
        base: usize,
        depth: usize,
    ) -> Result<(), S::Error> {
        let inner = self.slots.len();
        self.push_arguments(arguments, base)?;
        self.scheme(id, value, &kept.exports, base, depth + 1)?;
        for &(from, to) in &kept.exports {
            self.set(base + to, State::Given, self.slots[inner + from]);
        }
        self.remove_slots(inner);
        Ok(())
    }

    fn keep_numbers(&mut self, kept: &Kept, text: &str, base: usize) {
        for &(number, slot) in &kept.numbers {
            self.set(base + slot, State::Given, variable::text_slot(text, number));
        }
    }

    /// Writes an array and keeps lists of its values.
    #[inline(never)]
    fn collecting(
        &mut self,
        kept: &Kept,
        element: &'a TypePlan,
        size: &'a SizePlan,
        value: &S::Value,
        base: usize,
        depth: usize,
    ) -> Result<(), S::Error> {
        let collects = kept.collects.iter();
        let mut lists: Vec<_> = collects.map(|c| (c.0.unwrap_or(0), Vec::new())).collect();
        let index = self.arrays.index;
        self.array(
            element,
            size,
            value,
            base,
            depth,
            match element {
                TypePlan::Scheme(..) => &mut lists,
                _ => &mut [],
            },
        )?;
        self.arrays.index = index;
        if !matches!(element, TypePlan::Scheme(..)) {
            let enumeration = match element {
                TypePlan::Enum(id, _) => Some(*id),
                _ => None,
            };
            lists = vec![(0, self.numbers_in(value, enumeration)?)];
        }
        for ((_, slot), (_, list)) in kept.collects.iter().zip(lists) {
            let list = self.add_list(list);
            self.set(base + slot, State::Given, list);
        }
        Ok(())
    }

    fn remove_slots(&mut self, base: usize) {
        self.slots.truncate(base);
        self.states.truncate(base);
    }

    fn active_names(
        &self,
        body: &'a [Node],
        value: Option<&S::Value>,
        base: usize,
        names: &mut Vec<&'a str>,
    ) {
        for node in body {
            match node {
                Node::Field(field) => names.push(&self.program.names()[field.name]),
                Node::Hidden(_) | Node::Endian(_) | Node::Align => {}
                Node::Conditional(branches) => {
                    // The conditions were evaluated before, so this does not fail.
                    let body = match self.active(branches, base) {
                        Ok(Some(body)) => body,
                        _ => self.guess(branches, value, base).map_or(&[][..], |g| g.0),
                    };
                    self.active_names(body, value, base, names);
                }
            }
        }
    }

    /// The body of the branch that applies, if any. `None` if this depends on the end of
    /// the region; see [`guess`](Self::guess).
    #[inline]
    fn active(&self, branches: &'a [Branch], base: usize) -> Result<Option<&'a [Node]>, S::Error> {
        for branch in branches {
            if let Some(condition) = &branch.condition {
                if branch.measured.is_some() {
                    return Ok(None);
                }
                if self.evaluate(condition, base)? == 0 {
                    continue;
                }
            }
            return Ok(Some(&branch.body));
        }
        Ok(Some(&[]))
    }

    fn body(
        &mut self,
        body: &'a [Node],
        value: Option<&S::Value>,
        base: usize,
        depth: usize,
        used: &mut usize,
    ) -> Result<(), S::Error> {
        for node in body {
            match node {
                Node::Field(field) => {
                    let given = self.get(value, field.name)?;
                    *used += usize::from(given.is_some());
                    let checks = self.checks.len();
                    match &field.offset {
                        None => self.field(field, given, base, depth),
                        Some(offset) => self.at_offset(field, offset, given, base, depth),
                    }
                    .map_err(|e| in_field(e, &self.program.names()[field.name]))?;
                    self.locate(checks, Step::Field(field.name));
                }
                Node::Hidden(field) => {
                    self.variable(field, None, base)
                        .map_err(|e| in_field(e, &self.program.names()[field.name]))?;
                }
                Node::Endian(endian) => self.endian = Some(*endian),
                Node::Align => self.used_bits = 0,
                Node::Conditional(branches) => {
                    let body = match self.active(branches, base)? {
                        Some(body) => body,
                        None => {
                            let (body, checks) = self.guess(branches, value, base)?;
                            self.checks.extend(checks);
                            body
                        }
                    };
                    self.leave_out(branches, body, base);
                    self.body(body, value, base, depth, used)?;
                }
            }
        }
        Ok(())
    }

    #[inline]
    fn field(
        &mut self,
        field: &'a FieldPlan,
        given: Option<S::Value>,
        base: usize,
        depth: usize,
    ) -> Result<(), S::Error> {
        if field.new_run {
            self.used_bits = 0;
        }
        // What does not lead to other schemes is in functions of its own, because this one takes
        // up the stack at every level.
        match (&field.ty, &given) {
            (
                TypePlan::Integer(_)
                | TypePlan::Varint(_)
                | TypePlan::Bit(_)
                | TypePlan::Bits(_)
                | TypePlan::Enum(..),
                given,
            ) => self.number_field(field, given.as_ref(), base),
            (TypePlan::Sized { inner, size }, Some(value)) => {
                let written = self.regions.iter();
                let mut written = written.map(|(b, name, _)| *b == base && *name == field.name);
                let bytes = match written.position(|found| found) {
                    Some(index) => self.regions.swap_remove(index).2,
                    None => self.write_region(field, inner, value, base, depth)?,
                };
                self.check_size(size, bytes.len(), "bytes", base)?;
                self.output.extend_from_slice(&bytes);
                Ok(())
            }
            (ty @ (TypePlan::Scheme(..) | TypePlan::Array { .. }), Some(value))
                if field.kept.is_some() =>
            {
                self.exporting(field, ty, value, base, depth)
            }
            (TypePlan::Variable(_), _) => self.variable(field, given.as_ref(), base),
            (ty @ TypePlan::String { .. }, Some(value))
                if field.constant || field.kept.is_some() =>
            {
                if field.constant {
                    self.check_constant_text(field, value)?;
                }
                self.exporting(field, ty, value, base, depth)
            }
            (ty, Some(value)) => self.value(ty, value, base, depth),
            (TypePlan::Scheme(id, arguments), None) => {
                self.omitted_scheme(field, *id, arguments, base, depth)
            }
            (_, None) => self.default_value(field, base),
        }
    }

    fn check_constant_text(&self, field: &FieldPlan, value: &S::Value) -> Result<(), S::Error> {
        if let Some(Value::String(expected)) = &field.default {
            if self.source.string(value)? != expected.as_str() {
                return fail(format!("must be {expected:?}"));
            }
        }
        Ok(())
    }

    /// Writes the default value of a missing float or string.
    fn default_value(&mut self, field: &'a FieldPlan, base: usize) -> Result<(), S::Error> {
        match (&field.ty, &field.default) {
            (TypePlan::Float { bits, endian }, Some(Value::Float(value))) => {
                self.float(*value, *bits, *endian)
            }
            (TypePlan::String { encoding, size }, Some(Value::String(text))) => {
                if let Some(kept) = &field.kept {
                    self.keep_numbers(kept, text, base);
                }
                self.string(text, *encoding, size, base)
            }
            _ => fail("a value is missing"),
        }
    }

    /// Writes a field whose value is an integer or an enum member.
    #[inline]
    fn number_field(
        &mut self,
        field: &FieldPlan,
        given: Option<&S::Value>,
        base: usize,
    ) -> Result<(), S::Error> {
        let value = match (&field.ty, given) {
            (TypePlan::Enum(id, _), Some(value)) => self.source.enumeration(value, *id)?,
            (TypePlan::Enum(..), None) => self.omitted_enum(field, base)?,
            (_, Some(value)) => self.source.integer(value)?,
            (_, None) => self.omitted_integer(field, base)?,
        };
        if let (true, Some(expected)) = (field.constant, field.default_integer) {
            if value != expected {
                return fail(format!("must be {expected}, not {value}"));
            }
        }
        match &field.ty {
            TypePlan::Bit(bits) => self.bits(value, *bits)?,
            TypePlan::Bits(number) => self.bit_number(value, number, base)?,
            TypePlan::Integer(ty) => self.integer(value, *ty)?,
            TypePlan::Varint(ty) => self.varint(value, *ty)?,
            TypePlan::Enum(_, ty) => self.base(value, *ty)?,
            _ => unreachable!("other types are no numbers"),
        }
        if let Some(slot) = field.slot {
            self.slots[base + slot] = value;
        }
        Ok(())
    }

    /// Calculates a variable, and compares it with the value that the caller gives.
    #[cold]
    fn variable(
        &mut self,
        field: &FieldPlan,
        given: Option<&S::Value>,
        base: usize,
    ) -> Result<(), S::Error> {
        let TypePlan::Variable(e) = &field.ty else {
            unreachable!("only variables are calculated");
        };
        let conflict = field.slot.map(|slot| self.states[base + slot]) == Some(State::Conflict);
        if conflict && given.is_none() && self.uses_missing(e, base) {
            return fail(DIFFERENT_SIZES);
        }
        let value = match e.evaluate(&self.scope(base)) {
            Ok(value) if variable::fits(value) => value,
            Ok(value) => return fail(variable::out_of_range(value)),
            Err(problem) => return fail(format!("cannot be calculated: {problem}")),
        };
        if let Some(given) = given {
            let given = self.source.integer(given)?;
            if given != value && self.uses_missing(e, base) {
                return fail(format!(
                    "{given} is given, but the fields that are missing cannot be computed from it"
                ));
            }
            if given != value {
                return fail(format!("is calculated as {value}, but {given} is given"));
            }
        }
        if let Some(slot) = field.slot {
            self.set_variable(e, base + slot, value, base);
        }
        Ok(())
    }

    /// The value of a missing enum field: what a variable tells, or the default value.
    #[cold]
    fn omitted_enum(&mut self, field: &FieldPlan, base: usize) -> Result<i128, S::Error> {
        if let Some(slot) = field.slot {
            if self.states[base + slot] == State::Computed {
                return Ok(self.slots[base + slot]);
            }
        }
        self.guessed |= !field.constant;
        field.default_integer.map_or(fail("a value is missing"), Ok)
    }

    /// Writes a missing scheme, if a variable in it is known.
    #[cold]
    fn omitted_scheme(
        &mut self,
        field: &'a FieldPlan,
        id: usize,
        arguments: &[Expr],
        base: usize,
        depth: usize,
    ) -> Result<(), S::Error> {
        match &field.kept {
            Some(kept) if self.is_computed(kept, base) => {
                self.exporting_scheme(kept, id, arguments, None, base, depth)
            }
            _ => fail("a value is missing"),
        }
    }

    /// Whether something else tells a variable in a scheme.
    fn is_computed(&self, kept: &Kept, base: usize) -> bool {
        let mut slots = kept.variables.iter();
        slots.any(|slot| self.states[base + slot] == State::Computed)
    }

    fn omitted_integer(&mut self, field: &FieldPlan, base: usize) -> Result<i128, S::Error> {
        if let Some(slot) = field.slot {
            match self.states[base + slot] {
                State::Given | State::Computed => return Ok(self.slots[base + slot]),
                State::Conflict => return fail(DIFFERENT_SIZES),
                State::Unknown | State::Missing | State::Pending | State::Absent => {}
            }
            self.guessed |= !field.constant;
        }
        Ok(field.default_integer.unwrap_or(0))
    }

    fn value(
        &mut self,
        ty: &'a TypePlan,
        value: &S::Value,
        base: usize,
        depth: usize,
    ) -> Result<(), S::Error> {
        match ty {
            TypePlan::Scheme(id, arguments) => {
                let (inner, kept) = (self.slots.len(), self.arrays.lists.len());
                self.push_arguments(arguments, base)?;
                self.scheme(*id, Some(value), &[], 0, depth + 1)?;
                self.remove_slots(inner);
                self.arrays.lists.truncate(kept);
                Ok(())
            }
            TypePlan::Array { element, size } => {
                self.array(element, size, value, base, depth, &mut [])
            }
            _ => self.plain_value(ty, value, base),
        }
    }

    /// Writes a value that is not a scheme or an array.
    #[inline]
    fn plain_value(
        &mut self,
        ty: &'a TypePlan,
        value: &S::Value,
        base: usize,
    ) -> Result<(), S::Error> {
        match ty {
            TypePlan::Integer(ty) => self.integer(self.source.integer(value)?, *ty),
            TypePlan::Varint(ty) => self.varint(self.source.integer(value)?, *ty),
            TypePlan::Enum(id, ty) => self.base(self.source.enumeration(value, *id)?, *ty),
            TypePlan::Bit(bits) => self.bits(self.source.integer(value)?, *bits),
            TypePlan::Bits(number) => self.bit_number(self.source.integer(value)?, number, base),
            TypePlan::Float { bits, endian } => {
                self.float(self.source.float(value)?, *bits, *endian)
            }
            TypePlan::String { encoding, size } => {
                let text = self.source.string(value)?;
                self.string(&text, *encoding, size, base)
            }
            TypePlan::Scheme(..) | TypePlan::Array { .. } => {
                unreachable!("`value` writes these")
            }
            TypePlan::Sized { .. } | TypePlan::Variable(_) => {
                unreachable!("only fields are regions or variables")
            }
        }
    }

    /// Writes an array. If the elements are schemes, adds their values to `lists`, each of
    /// which is there with its slot in the element.
    #[inline]
    fn array(
        &mut self,
        element: &'a TypePlan,
        size: &'a SizePlan,
        value: &S::Value,
        base: usize,
        depth: usize,
        lists: &mut [(usize, Vec<i128>)],
    ) -> Result<(), S::Error> {
        if let TypePlan::Integer(IntegerType {
            bits: 8,
            signed: false,
            ..
        }) = *element
        {
            if let Some(bytes) = self.source.bytes(value) {
                self.check_size(size, bytes.len(), "elements", base)?;
                self.output.extend_from_slice(&bytes);
                return Ok(());
            }
        }
        if let Some((number, endian)) = self.number(element) {
            let count = self.source.list_len(value)?;
            self.check_size(size, count, "elements", base)?;
            return self.numbers(value, count, number, endian);
        }
        let items = self.source.list(value)?;
        self.check_size(size, items.len(), "elements", base)?;
        if let SizePlan::Until(..) = size {
            if items.is_empty() {
                return fail("needs at least one element");
            }
        }
        for (index, item) in items.iter().enumerate() {
            let start = self.output.len();
            let checks = self.checks.len();
            self.arrays.index = index;
            self.arrays.follows = index > 0;
            let until = match size {
                SizePlan::Until(condition, text, measured) => Some((
                    condition,
                    text.as_str(),
                    *measured,
                    index + 1 == items.len(),
                )),
                _ => None,
            };
            let result = match element {
                TypePlan::Scheme(id, arguments) if until.is_some() || !lists.is_empty() => {
                    self.scheme_element(*id, arguments, item, until, base, depth, lists)
                }
                _ => self.value(element, item, base, depth),
            };
            let result = result.and_then(|()| match size {
                SizePlan::Rest if self.output.len() == start => {
                    fail("takes no bytes, so reading the array would never end")
                }
                _ => Ok(()),
            });
            result.map_err(|e| in_element(e, index))?;
            self.locate(checks, Step::Element(index));
        }
        self.arrays.follows = false;
        Ok(())
    }

    /// The type and the byte order of the elements that `numbers` can write.
    fn number(&self, element: &TypePlan) -> Option<(Number, Endian)> {
        let (number, endian) = match element {
            TypePlan::Integer(ty) => (Number::Integer(*ty), ty.endian),
            TypePlan::Float { bits, endian } => (Number::Float(*bits), *endian),
            _ => return None,
        };
        match endian {
            // Without a byte order, writing the first element reports the problem.
            Endian::Dynamic => Some((number, self.endian?)),
            _ => Some((number, endian)),
        }
    }

    /// Writes an array of numbers. It decides only once how to write them.
    fn numbers(
        &mut self,
        value: &S::Value,
        count: usize,
        number: Number,
        endian: Endian,
    ) -> Result<(), S::Error> {
        let bits = match number {
            Number::Integer(ty) => ty.bits,
            Number::Float(bits) => bits,
        };
        match bits {
            8 => self.numbers_of_size::<1>(value, count, number, endian),
            16 => self.numbers_of_size::<2>(value, count, number, endian),
            24 => self.numbers_of_size::<3>(value, count, number, endian),
            32 => self.numbers_of_size::<4>(value, count, number, endian),
            _ => self.numbers_of_size::<8>(value, count, number, endian),
        }
    }

    fn numbers_of_size<const SIZE: usize>(
        &mut self,
        value: &S::Value,
        count: usize,
        number: Number,
        endian: Endian,
    ) -> Result<(), S::Error> {
        let output = &mut self.output;
        let start = output.len();
        let size = count.saturating_mul(SIZE);
        if output.try_reserve(size).is_err() {
            return fail("the data is too large for the memory");
        }
        let mut write = |value: u64| {
            let mut bytes = [0; SIZE];
            if endian == Endian::Little {
                bytes.copy_from_slice(&value.to_le_bytes()[..SIZE]);
            } else {
                bytes.copy_from_slice(&value.to_be_bytes()[8 - SIZE..]);
            }
            output.extend_from_slice(&bytes);
        };
        match number {
            Number::Integer(ty) => {
                let (min, max) = (ty.min(), ty.max());
                self.source.integers(value, |value| {
                    check_range(value, min, max)?;
                    write(value as u64);
                    Ok(())
                })?;
            }
            Number::Float(64) => self.source.floats(value, |value| {
                write(value.to_bits());
                Ok(())
            })?,
            Number::Float(16) => self.source.floats(value, |value| {
                write(u64::from(narrow16(value)?));
                Ok(())
            })?,
            Number::Float(_) => self.source.floats(value, |value| {
                write(u64::from(narrow(value)?.to_bits()));
                Ok(())
            })?,
        }
        // Converting an element may run code of the host language.
        if self.output.len() - start != size {
            return fail("the list changed while it was written");
        }
        Ok(())
    }

    /// Writes an element that is a scheme, and uses its values. `until` has the condition at
    /// the end of the array, how the schema writes it, whether it depends on the end of the
    /// region, and whether this is the last element. See [`array`](Self::array) for `lists`.
    #[allow(clippy::too_many_arguments)]
    fn scheme_element(
        &mut self,
        id: usize,
        arguments: &'a [Expr],
        value: &S::Value,
        until: Option<(&'a Expr, &'a str, bool, bool)>,
        base: usize,
        depth: usize,
        lists: &mut [(usize, Vec<i128>)],
    ) -> Result<(), S::Error> {
        let (inner, kept) = (self.slots.len(), self.arrays.lists.len());
        self.push_arguments(arguments, base)?;
        self.scheme(id, Some(value), &[], 0, depth + 1)?;
        for (slot, list) in lists {
            list.push(self.slots[inner + *slot]);
        }
        if let Some((condition, text, measured, last)) = until {
            let e = if measured {
                self.fold(condition, inner)
            } else {
                Expr::Constant(self.evaluate(condition, inner)?)
            };
            match e {
                Expr::Constant(value) => check_until(value != 0, last, text)?,
                Expr::Problem(problem) => return fail(problem),
                e => self.checks.push(Check {
                    e,
                    text,
                    expected: Expected::Until(last),
                    path: Vec::new(),
                }),
            }
        }
        self.remove_slots(inner);
        self.arrays.lists.truncate(kept);
        Ok(())
    }

    /// Continues the current run of bits, from the highest bit of each byte down.
    /// The unused bits of the last byte must be 0. `bits` is 1 to 64.
    fn bits(&mut self, value: i128, bits: u8) -> Result<(), S::Error> {
        check_range(value, 0, (1 << bits) - 1)?;
        let end = self.used_bits + bits;
        if end <= 8 {
            // Most bit fields lie in one byte.
            let part = (value as u8) << (8 - end);
            match self.output.last_mut() {
                Some(byte) if self.used_bits > 0 => *byte |= part,
                _ => self.output.push(part),
            }
            self.used_bits = end % 8;
            return Ok(());
        }
        let mut left = bits;
        while left > 0 {
            if self.used_bits == 0 {
                self.output.push(0);
            }
            let free = 8 - self.used_bits;
            let count = free.min(left);
            left -= count;
            let part = (value >> left) as u8 & (u8::MAX >> (8 - count));
            let byte = self.output.last_mut().expect("a byte was added above");
            *byte |= part << (free - count);
            self.used_bits = (self.used_bits + count) % 8;
        }
        Ok(())
    }

    /// Writes a bit type whose size or value decides how many bits it has.
    fn bit_number(&mut self, value: i128, number: &BitNumber, base: usize) -> Result<(), S::Error> {
        match number {
            BitNumber::Sized { signed, size } => {
                let bits = self.width(size, 64, base)?;
                let (min, max) = match (signed, bits) {
                    (_, 0) => (0, 0),
                    (true, _) => (-(1 << (bits - 1)), (1 << (bits - 1)) - 1),
                    (false, _) => (0, (1 << bits) - 1),
                };
                check_range(value, min, max)?;
                self.some_bits(value & ((1 << bits) - 1), bits)
            }
            BitNumber::Unary => {
                check_range(value, 0, u64::MAX.into())?;
                self.zeros(value as u64)?;
                self.bits(1, 1)
            }
            BitNumber::Rice(size) => {
                let bits = self.width(size, 63, base)?;
                check_range(value, i64::MIN.into(), i64::MAX.into())?;
                let (high, low) = split_rice(value as i64, bits);
                self.zeros(high)?;
                self.bits(1, 1)?;
                self.some_bits(low.into(), bits)
            }
        }
    }

    /// Like [`bits`](Self::bits), but `bits` may be 0.
    fn some_bits(&mut self, value: i128, bits: u8) -> Result<(), S::Error> {
        if bits == 0 {
            return Ok(());
        }
        self.bits(value, bits)
    }

    /// Writes this many 0 bits.
    fn zeros(&mut self, count: u64) -> Result<(), S::Error> {
        // What is free in the last byte is 0 already.
        let free = u64::from((8 - self.used_bits) % 8);
        let Some(more) = count.checked_sub(free) else {
            self.used_bits += count as u8;
            return Ok(());
        };
        self.used_bits = (more % 8) as u8;
        match usize::try_from(more.div_ceil(8)) {
            Ok(0) => Ok(()),
            Ok(bytes) => {
                // The value itself takes more memory than the first 8.
                let Some(gaps) = self.limits.add_gap(self.gaps, bytes.saturating_sub(8)) else {
                    let limit = self.limits.max_gap_bytes;
                    return fail(format!(
                        "the 0 bits of the numbers take more than {limit} bytes"
                    ));
                };
                self.gaps = gaps;
                self.pad(bytes)
            }
            Err(_) => fail("the data is too large for the memory"),
        }
    }

    /// The size of a bit type.
    fn width(&self, size: &SizePlan, max: u8, base: usize) -> Result<u8, S::Error> {
        let size = match size.evaluate(&self.scope(base)) {
            Some(Ok(size)) => size,
            Some(Err(problem)) => return fail(format!("the size cannot be computed: {problem}")),
            None => unreachable!("bit types have a size"),
        };
        match u8::try_from(size) {
            Ok(bits) if bits <= max => Ok(bits),
            _ => fail(format!("a size of {size} bits is not 0 to {max}")),
        }
    }

    fn check_size(
        &mut self,
        size: &'a SizePlan,
        actual: usize,
        unit: &'static str,
        base: usize,
    ) -> Result<(), S::Error> {
        if let SizePlan::Rest = size {
            self.open = true;
        }
        if let SizePlan::Measured(e, text) = size {
            match self.fold(e, base) {
                Expr::Constant(_) => {}
                Expr::Problem(problem) => {
                    return fail(format!("the size cannot be computed: {problem}"));
                }
                e => {
                    self.checks.push(Check {
                        e,
                        text,
                        expected: Expected::Size(actual, unit),
                        path: Vec::new(),
                    });
                    return Ok(());
                }
            }
        }
        let expected = match size.evaluate(&self.scope(base)) {
            None => return Ok(()),
            Some(Ok(expected)) => expected,
            Some(Err(problem)) => return fail(format!("the size cannot be computed: {problem}")),
        };
        if expected == actual as i128 {
            return Ok(());
        }
        match size {
            SizePlan::Slot(_, text) | SizePlan::Expression(_, text) => {
                let mut message = wrong_size(actual, unit, text, expected);
                let mut missing = false;
                size.each_slot(&mut |s| missing |= self.states[base + s] == State::Missing);
                if missing {
                    message += ", and the fields that are missing cannot be computed from it";
                }
                fail(message)
            }
            _ => fail(format!("has {actual} {unit}, but needs {expected}")),
        }
    }

    fn integer(&mut self, value: i128, ty: IntegerType) -> Result<(), S::Error> {
        check_range(value, ty.min(), ty.max())?;
        self.write(value as u64, ty.bits, ty.endian)
    }

    fn varint(&mut self, value: i128, ty: VarintType) -> Result<(), S::Error> {
        check_range(value, ty.min(), ty.max())?;
        let (bytes, size) = varint::write(value, ty);
        self.output.extend_from_slice(&bytes[..size]);
        Ok(())
    }

    fn base(&mut self, value: i128, ty: BaseType) -> Result<(), S::Error> {
        match ty {
            BaseType::Integer(ty) => self.integer(value, ty),
            BaseType::Varint(ty) => self.varint(value, ty),
        }
    }

    fn float(&mut self, value: f64, bits: u8, endian: Endian) -> Result<(), S::Error> {
        let raw = match bits {
            16 => u64::from(narrow16(value)?),
            32 => u64::from(narrow(value)?.to_bits()),
            _ => value.to_bits(),
        };
        self.write(raw, bits, endian)
    }

    /// Writes the lowest bits of a value.
    fn write(&mut self, value: u64, bits: u8, endian: Endian) -> Result<(), S::Error> {
        let size = usize::from(bits / 8);
        let endian = match (endian, self.endian) {
            (Endian::Dynamic, Some(endian)) => endian,
            _ => endian,
        };
        match endian {
            Endian::Dynamic => return fail("no `endian` statement has set the byte order"),
            Endian::Big => self.output.extend(&value.to_be_bytes()[8 - size..]),
            Endian::Little => self.output.extend(&value.to_le_bytes()[..size]),
        }
        Ok(())
    }

    fn string(
        &mut self,
        text: &str,
        encoding: Encoding,
        size: &'a SizePlan,
        base: usize,
    ) -> Result<(), S::Error> {
        let actual = encoding.encoded_len(text);
        let mut padding = 0;
        match size {
            SizePlan::Fixed(size) => match size.checked_sub(actual as u64) {
                Some(rest) => padding = rest,
                None => {
                    return fail(format!(
                        "the text takes {actual} bytes, but the field has {size}"
                    ));
                }
            },
            SizePlan::UntilZero if text.contains('\0') => {
                return fail("the text contains a zero, which would end it");
            }
            SizePlan::UntilZero if encoding == Encoding::Utf8 => padding = 1,
            SizePlan::UntilZero => padding = 2,
            _ => self.check_size(size, actual, "bytes", base)?,
        }
        match encoding {
            Encoding::Utf8 => self.output.extend_from_slice(text.as_bytes()),
            Encoding::Utf16Le => {
                let units = text.encode_utf16().flat_map(u16::to_le_bytes);
                self.output.extend(units);
            }
            Encoding::Utf16Be => {
                let units = text.encode_utf16().flat_map(u16::to_be_bytes);
                self.output.extend(units);
            }
        }
        match usize::try_from(padding) {
            Ok(padding) => self.pad(padding),
            Err(_) => fail("the data is too large for the memory"),
        }
    }
}

/// A number type of array elements. Floats have this many bits.
#[derive(Clone, Copy)]
enum Number {
    Integer(IntegerType),
    Float(u8),
}

#[cfg_attr(kani, kani::ensures(|result| result.is_ok() == (!value.is_finite() || (value as f32).is_finite())))]
#[cfg_attr(kani, kani::ensures(|result| result.as_ref().map_or(true, |v| v.to_bits() == (value as f32).to_bits() || value.is_nan())))]
fn narrow<E: Failure>(value: f64) -> Result<f32, E> {
    let narrow = value as f32;
    if value.is_finite() && !narrow.is_finite() {
        return fail(format!("{value} is out of range for a 32-bit float"));
    }
    Ok(narrow)
}

/// Like [`narrow`], for the bits of a 16-bit float.
fn narrow16<E: Failure>(value: f64) -> Result<u16, E> {
    match float16::from_f64(value) {
        Some(bits) => Ok(bits),
        None => fail(format!("{value} is out of range for a 16-bit float")),
    }
}

#[inline]
#[cfg_attr(kani, kani::ensures(|result| result.is_ok() == (min <= value && value <= max)))]
fn check_range<E: Failure>(value: i128, min: i128, max: i128) -> Result<(), E> {
    if (min..=max).contains(&value) {
        Ok(())
    } else {
        fail(format!("{value} is out of range ({min} to {max})"))
    }
}

/// Sets the offsets that depend on the end of the region, for a region with `end` bytes.
/// `written` is how many bytes there are without these fields.
fn place_from_end(
    placed: &mut [Placed],
    written: usize,
    end: usize,
    names: &[String],
) -> Result<(), CodecError> {
    let mut last = written;
    for p in placed {
        let Some(offset) = &p.from_end else {
            continue;
        };
        let offset = offset.evaluate(&Scope::of(&[end as i128]));
        let size = p.bytes.len();
        let start = match offset {
            Ok(offset) => place_before(offset, size, end).ok_or_else(|| {
                format!("takes {size} bytes at the offset {offset}, but the data ends at {end}")
            }),
            Err(problem) => Err(problem.to_string()),
        };
        match start {
            Ok(start) => p.offset = start,
            Err(message) => return Err(in_field(CodecError::new(message), &names[p.name])),
        }
        last = last.max(p.offset + size);
    }
    if last != end {
        return Err(CodecError::new(format!(
            "the data ends at {last}, but the offsets need it to end at {end}"
        )));
    }
    Ok(())
}

/// The names of all fields in a body, also those in conditional blocks.
fn names_in(body: &[Node]) -> Vec<NameId> {
    let mut names = Vec::new();
    each_field(body, &mut |field| names.push(field.name));
    names
}

fn contains(body: &[Node], name: &str, names: &[String]) -> bool {
    body.iter().any(|node| match node {
        Node::Field(field) => names[field.name] == name,
        Node::Hidden(_) | Node::Endian(_) | Node::Align => false,
        Node::Conditional(branches) => branches.iter().any(|b| contains(&b.body, name, names)),
    })
}

#[cfg(kani)]
mod proofs;
