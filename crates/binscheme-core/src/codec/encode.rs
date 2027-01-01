use std::borrow::Cow;

use super::plan::{
    active, sets_endian, Branch, EnumId, Expr, FieldPlan, NameId, Node, Program, SchemePlan,
    SizePlan, SlotPlan, TypePlan,
};
use super::{in_element, in_field, varint, Codec, CodecError, Failure, Limits, StackGuard};
use crate::model::{BaseType, Encoding, Endian, IntegerType, Value, VarintType};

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
        regions: Vec::new(),
        placed: Vec::new(),
    };
    let open = program.schemes[codec.root].open;
    encoder.region(open, |encoder| encoder.scheme(codec.root, value, &[], 0, 1))
}

/// What is known about the value in a slot before the field is written.
#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Unknown,
    /// Nothing gives the value, so it is 0.
    Missing,
    /// The caller gives the value, or it is a default value or a parameter.
    Given,
    /// Computed from the size of the data.
    Computed,
    /// Several fields lead to different values.
    Conflict,
}

/// Something that is written at an offset.
struct Placed {
    offset: usize,
    bytes: Vec<u8>,
    name: NameId,
    /// Whether it reaches to the end of the region.
    open: bool,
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
    /// Regions that were written early to know their size, with the position of the
    /// slots of their scheme and their name.
    regions: Vec<(usize, NameId, Vec<u8>)>,
    /// What belongs to offsets in the current region.
    placed: Vec<Placed>,
}

/// The state of [`Encoder::settle`].
#[derive(Default)]
struct Pass {
    /// Whether something has to wait for a value that is not known yet.
    waiting: bool,
    /// The unknown slots in calculations with several unknown values.
    undecided: Vec<usize>,
    /// Whether a value or a region was added.
    progress: bool,
    /// Whether to look into all branches if it is not known which one applies.
    all_branches: bool,
    /// Whether this is such a branch.
    uncertain: bool,
    /// Whether the byte order at this point depends on a condition that is not known.
    uncertain_endian: bool,
}

fn fail<T, E: Failure>(message: impl Into<String>) -> Result<T, E> {
    Err(CodecError::new(message).into())
}

impl<'a, S: Source> Encoder<'a, S> {
    /// The values of the parameters must be the last slots. `known` holds pairs of another
    /// slot and a slot of the outer scheme at `outer`, which may know its value. Leaves the slots of the scheme for the caller,
    /// who must remove them.
    fn scheme(
        &mut self,
        id: usize,
        value: &S::Value,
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
        let given = self.source.field_count(value)?;
        let base = self.slots.len() - plan.parameters;
        self.slots.resize(base + plan.slots, 0);
        self.states.resize(base + plan.slots, State::Unknown);
        for &(slot, from) in known {
            let state = self.states[outer + from];
            if state != State::Missing {
                self.set(base + slot, state, self.slots[outer + from]);
            }
        }
        let endian = self.endian;
        if let Some(fields) = &plan.plain_sizes {
            // A value for a field whose condition does not apply is an error anyway.
            let mut pass = Pass::default();
            for (name, ty) in fields {
                if let Some(value) = self.source.field(value, *name)? {
                    self.measure(ty, &value, base, &mut pass)
                        .map_err(|e| in_field(e, &self.program.names()[*name]))?;
                }
            }
        } else if plan.dynamic {
            self.settle(plan, value, base, depth)?;
            self.endian = endian;
        }
        let mut used = 0;
        self.body(&plan.body, value, base, depth, &mut used)?;
        self.endian = endian;
        if !self.regions.is_empty() {
            self.regions.retain(|(b, ..)| *b != base);
        }
        if used != given {
            let mut names = Vec::new();
            self.active_names(&plan.body, base, &mut names);
            let known = |name: &str| names.contains(&name);
            if let Some(name) = self.source.unknown_field(value, &known)? {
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

    /// Finds the values of the slots before anything is written, because size fields
    /// come before the data that they describe.
    fn settle(
        &mut self,
        plan: &'a SchemePlan,
        value: &S::Value,
        base: usize,
        depth: usize,
    ) -> Result<(), S::Error> {
        for (slot, description) in plan.slot_plans.iter().enumerate().skip(plan.parameters) {
            if self.states[base + slot] != State::Unknown {
                continue;
            }
            if let Some(given) = self.given(description, value)? {
                self.set(base + slot, State::Given, given);
            } else if !description.in_size {
                self.set_default(base + slot, description);
            }
        }
        let endian = self.endian;
        let mut all_branches = false;
        loop {
            let mut pass = Pass {
                all_branches,
                ..Pass::default()
            };
            self.endian = endian;
            self.look_ahead(&plan.body, value, base, depth, &mut pass)?;
            if !pass.waiting {
                break;
            }
            if pass.progress {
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

    fn set(&mut self, slot: usize, state: State, value: i128) {
        self.states[slot] = state;
        self.slots[slot] = value;
    }

    fn set_default(&mut self, slot: usize, plan: &SlotPlan) {
        match plan.default {
            Some(value) => self.set(slot, State::Given, value),
            None => self.set(slot, State::Missing, 0),
        }
    }

    /// The value that the caller gives for a slot. Values of a wrong type are ignored
    /// here: writing the field reports them.
    fn given(&self, slot: &SlotPlan, scheme: &S::Value) -> Result<Option<i128>, S::Error> {
        let Some((first, rest)) = slot.path.split_first() else {
            return Ok(None);
        };
        let Some(mut value) = self.source.field(scheme, *first)? else {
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
        let value = match slot.enumeration {
            Some(id) => self.source.enumeration(&value, id),
            None => self.source.integer(&value),
        };
        Ok(value.ok())
    }

    /// Goes through the fields with dynamic sizes, and computes what their sizes tell.
    fn look_ahead(
        &mut self,
        body: &'a [Node],
        value: &S::Value,
        base: usize,
        depth: usize,
        pass: &mut Pass,
    ) -> Result<(), S::Error> {
        for node in body {
            match node {
                Node::Field(field) if field.dynamic => {
                    let given = self.source.field(value, field.name)?;
                    self.look_at_field(field, given, base, depth, pass)
                        .map_err(|e| in_field(e, &self.program.names()[field.name]))?;
                }
                Node::Field(_) => {}
                Node::Endian(endian) => {
                    self.endian = Some(*endian);
                    pass.uncertain_endian = pass.uncertain;
                }
                Node::Conditional(branches) => match self.known_branch(branches, base) {
                    Some(body) => self.look_ahead(body, value, base, depth, pass)?,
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
                        pass.uncertain = before;
                        pass.uncertain_endian |= branches.iter().any(|b| sets_endian(&b.body));
                    }
                },
            }
        }
        Ok(())
    }

    /// The branch that applies, if the values in the conditions are known.
    fn known_branch(&self, branches: &'a [Branch], base: usize) -> Option<&'a [Node]> {
        for branch in branches {
            if let Some(condition) = &branch.condition {
                let mut known = true;
                condition.each_slot(&mut |s| known &= self.states[base + s] != State::Unknown);
                if !known {
                    return None;
                }
                // Writing reports problems with the calculation.
                if condition.evaluate(&self.slots[base..]).ok()? == 0 {
                    continue;
                }
            }
            return Some(&branch.body);
        }
        Some(&[])
    }

    fn look_at_field(
        &mut self,
        field: &'a FieldPlan,
        given: Option<S::Value>,
        base: usize,
        depth: usize,
        pass: &mut Pass,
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
        if pass.uncertain || matches!(size, SizePlan::Fixed(_)) {
            return Ok(());
        }
        let written = self.regions.iter();
        let mut written = written.filter(|(b, name, _)| *b == base && *name == field.name);
        let len = match written.next() {
            Some((.., bytes)) => bytes.len(),
            None => {
                let mut known = !pass.uncertain_endian;
                inner.each_slot(&mut |s| known &= self.states[base + s] != State::Unknown);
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
        pass: &mut Pass,
    ) -> Result<(), S::Error> {
        match ty {
            TypePlan::Array { element, size } => {
                if let Some(bytes) = self.source.bytes(value) {
                    self.add_size(size, bytes.len(), base, pass);
                } else if let Ok(count) = self.source.list_len(value) {
                    self.add_size(size, count, base, pass);
                    if element.has_dynamic_size() {
                        for item in &self.source.list(value)? {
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
    fn add_size(&mut self, size: &SizePlan, actual: usize, base: usize, pass: &mut Pass) {
        // Most sizes are just a field.
        if let SizePlan::Slot(slot, _) = size {
            let (slot, actual) = (base + slot, actual as i128);
            match self.states[slot] {
                State::Unknown => {
                    self.set(slot, State::Computed, actual);
                    pass.progress = true;
                }
                State::Computed if self.slots[slot] != actual => {
                    self.states[slot] = State::Conflict;
                }
                _ => {}
            }
            return;
        }
        let mut unknown = Vec::new();
        let mut computed = Vec::new();
        size.each_slot(&mut |slot| match self.states[base + slot] {
            State::Unknown => unknown.push(slot),
            State::Computed => computed.push(slot),
            _ => {}
        });
        let actual = actual as i128;
        match unknown[..] {
            [] => {
                let result = size.evaluate(&self.slots[base..]);
                if result.is_some_and(|size| size != Ok(actual)) {
                    for slot in computed {
                        self.states[base + slot] = State::Conflict;
                    }
                }
                return;
            }
            [slot] => {
                if let Some(value) = size.solve(slot, actual, &self.slots[base..]) {
                    self.set(base + slot, State::Computed, value);
                    pass.progress = true;
                    return;
                }
            }
            _ => {}
        }
        pass.waiting = true;
        pass.undecided
            .extend(unknown.iter().map(|slot| base + slot));
    }

    /// Writes something with its own output, which offsets refer to.
    fn region(
        &mut self,
        open: bool,
        write: impl FnOnce(&mut Self) -> Result<(), S::Error>,
    ) -> Result<Vec<u8>, S::Error> {
        let output = std::mem::take(&mut self.output);
        let placed = std::mem::take(&mut self.placed);
        let used_bits = std::mem::take(&mut self.used_bits);
        write(self)?;
        if !self.placed.is_empty() {
            self.fill_offsets(open)?;
        }
        self.used_bits = used_bits;
        self.placed = placed;
        Ok(std::mem::replace(&mut self.output, output))
    }

    /// Adds what belongs to offsets to the output of the region. `open` tells whether
    /// what is there so far reaches to the end of the region.
    fn fill_offsets(&mut self, open: bool) -> Result<(), S::Error> {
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
                self.pad(*offset - self.output.len())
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
        if open && sequential < end {
            return fail(format!(
                "a field reaches to the end of the data, but {} bytes at offsets follow",
                end - sequential
            ));
        }
        Ok(())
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
        let mut missing = false;
        offset.each_slot(&mut |s| missing |= self.states[base + s] == State::Missing);
        if missing {
            return fail("the field with its offset needs a value");
        }
        let offset = self.evaluate(offset, base)?;
        let Ok(offset) = usize::try_from(offset) else {
            return fail(format!("the offset {offset} is out of range"));
        };
        let output = std::mem::take(&mut self.output);
        self.used_bits = 0;
        self.field(field, given, base, depth)?;
        self.used_bits = 0;
        let bytes = std::mem::replace(&mut self.output, output);
        self.placed.push(Placed {
            offset,
            bytes,
            name: field.name,
            open: field.ty.is_open(&self.program.schemes),
        });
        Ok(())
    }

    fn evaluate(&self, e: &Expr, base: usize) -> Result<i128, S::Error> {
        e.evaluate(&self.slots[base..]).or_else(fail)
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
        let open = inner.is_open(&self.program.schemes);
        self.region(open, |encoder| {
            encoder.exporting(field, inner, value, base, depth)
        })
    }

    /// Writes a value and keeps the slots that the field exports from it.
    fn exporting(
        &mut self,
        field: &FieldPlan,
        ty: &'a TypePlan,
        value: &S::Value,
        base: usize,
        depth: usize,
    ) -> Result<(), S::Error> {
        let TypePlan::Scheme(id, arguments) = ty else {
            return self.value(ty, value, base, depth);
        };
        let inner = self.slots.len();
        self.push_arguments(arguments, base)?;
        self.scheme(*id, value, &field.exports, base, depth + 1)?;
        for &(from, to) in &field.exports {
            self.set(base + to, State::Given, self.slots[inner + from]);
        }
        self.remove_slots(inner);
        Ok(())
    }

    fn remove_slots(&mut self, base: usize) {
        self.slots.truncate(base);
        self.states.truncate(base);
    }

    fn active_names(&self, body: &'a [Node], base: usize, names: &mut Vec<&'a str>) {
        for node in body {
            match node {
                Node::Field(field) => names.push(&self.program.names()[field.name]),
                Node::Endian(_) => {}
                Node::Conditional(branches) => {
                    // The conditions were evaluated before, so this does not fail.
                    let body = active(branches, &self.slots[base..]).unwrap_or(&[]);
                    self.active_names(body, base, names);
                }
            }
        }
    }

    fn body(
        &mut self,
        body: &'a [Node],
        value: &S::Value,
        base: usize,
        depth: usize,
        used: &mut usize,
    ) -> Result<(), S::Error> {
        for node in body {
            match node {
                Node::Field(field) => {
                    let given = self.source.field(value, field.name)?;
                    *used += usize::from(given.is_some());
                    match &field.offset {
                        None => self.field(field, given, base, depth),
                        Some(offset) => self.at_offset(field, offset, given, base, depth),
                    }
                    .map_err(|e| in_field(e, &self.program.names()[field.name]))?;
                }
                Node::Endian(endian) => self.endian = Some(*endian),
                Node::Conditional(branches) => {
                    let body = active(branches, &self.slots[base..]).or_else(fail)?;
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
        let value = match (&field.ty, &given) {
            (TypePlan::Integer(_) | TypePlan::Varint(_) | TypePlan::Bit(_), Some(value)) => {
                self.source.integer(value)?
            }
            (TypePlan::Integer(_) | TypePlan::Varint(_) | TypePlan::Bit(_), None) => {
                self.omitted_integer(field, base)?
            }
            (TypePlan::Enum(id, _), Some(value)) => self.source.enumeration(value, *id)?,
            (TypePlan::Enum(..), None) => match field.default_integer {
                Some(value) => value,
                None => return fail("a value is missing"),
            },
            (TypePlan::Sized { inner, size }, Some(value)) => {
                let written = self.regions.iter();
                let mut written = written.map(|(b, name, _)| *b == base && *name == field.name);
                let bytes = match written.position(|found| found) {
                    Some(index) => self.regions.swap_remove(index).2,
                    None => self.write_region(field, inner, value, base, depth)?,
                };
                self.check_size(size, bytes.len(), "bytes", base)?;
                self.output.extend_from_slice(&bytes);
                return Ok(());
            }
            (ty @ TypePlan::Scheme(..), Some(value)) if !field.exports.is_empty() => {
                return self.exporting(field, ty, value, base, depth);
            }
            (ty @ TypePlan::String { .. }, Some(value)) if field.constant => {
                if let Some(Value::String(expected)) = &field.default {
                    if self.source.string(value)? != expected.as_str() {
                        return fail(format!("must be {expected:?}"));
                    }
                }
                return self.value(ty, value, base, depth);
            }
            (ty, Some(value)) => return self.value(ty, value, base, depth),
            (ty, None) => {
                return match (ty, &field.default) {
                    (TypePlan::Float { bits, endian }, Some(Value::Float(value))) => {
                        self.float(*value, *bits, *endian)
                    }
                    (TypePlan::String { encoding, size }, Some(Value::String(text))) => {
                        self.string(text, *encoding, size, base)
                    }
                    _ => fail("a value is missing"),
                };
            }
        };
        if let (true, Some(expected)) = (field.constant, field.default_integer) {
            if value != expected {
                return fail(format!("must be {expected}, not {value}"));
            }
        }
        match &field.ty {
            TypePlan::Bit(bits) => self.bits(value, *bits)?,
            TypePlan::Integer(ty) => self.integer(value, *ty)?,
            TypePlan::Varint(ty) => self.varint(value, *ty)?,
            TypePlan::Enum(_, ty) => self.base(value, *ty)?,
            _ => unreachable!("other types return above"),
        }
        if let Some(slot) = field.slot {
            self.slots[base + slot] = value;
        }
        Ok(())
    }

    fn omitted_integer(&self, field: &FieldPlan, base: usize) -> Result<i128, S::Error> {
        if let Some(slot) = field.slot {
            match self.states[base + slot] {
                State::Given | State::Computed => return Ok(self.slots[base + slot]),
                State::Conflict => {
                    return fail("the fields that use this size have different sizes");
                }
                State::Unknown | State::Missing => {}
            }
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
            TypePlan::Integer(ty) => self.integer(self.source.integer(value)?, *ty),
            TypePlan::Varint(ty) => self.varint(self.source.integer(value)?, *ty),
            TypePlan::Enum(id, ty) => self.base(self.source.enumeration(value, *id)?, *ty),
            TypePlan::Bit(bits) => self.bits(self.source.integer(value)?, *bits),
            TypePlan::Float { bits, endian } => {
                self.float(self.source.float(value)?, *bits, *endian)
            }
            TypePlan::Scheme(id, arguments) => {
                let inner = self.slots.len();
                self.push_arguments(arguments, base)?;
                self.scheme(*id, value, &[], 0, depth + 1)?;
                self.remove_slots(inner);
                Ok(())
            }
            TypePlan::Array { element, size } => {
                if let TypePlan::Integer(IntegerType {
                    bits: 8,
                    signed: false,
                    ..
                }) = **element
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
                    let result = match size {
                        SizePlan::Until(condition, text) => {
                            let last = index + 1 == items.len();
                            self.until(element, item, condition, text, last, base, depth)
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
                }
                Ok(())
            }
            TypePlan::String { encoding, size } => {
                let text = self.source.string(value)?;
                self.string(&text, *encoding, size, base)
            }
            TypePlan::Sized { .. } => unreachable!("only fields are regions"),
        }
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

    /// Writes an element of an array that ends with the first element for which
    /// `condition` is true.
    #[allow(clippy::too_many_arguments)]
    fn until(
        &mut self,
        element: &'a TypePlan,
        value: &S::Value,
        condition: &Expr,
        text: &str,
        last: bool,
        base: usize,
        depth: usize,
    ) -> Result<(), S::Error> {
        let TypePlan::Scheme(id, arguments) = element else {
            unreachable!("the loader checks that the elements are schemes");
        };
        let inner = self.slots.len();
        self.push_arguments(arguments, base)?;
        self.scheme(*id, value, &[], 0, depth + 1)?;
        let ends = self.evaluate(condition, inner)? != 0;
        self.remove_slots(inner);
        match (ends, last) {
            (true, false) => fail(format!("ends the array (`{text}`), but elements follow")),
            (false, true) => fail(format!("is the last element, but not `{text}`")),
            _ => Ok(()),
        }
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

    fn check_size(
        &self,
        size: &SizePlan,
        actual: usize,
        unit: &str,
        base: usize,
    ) -> Result<(), S::Error> {
        let expected = match size.evaluate(&self.slots[base..]) {
            None => return Ok(()),
            Some(Ok(expected)) => expected,
            Some(Err(problem)) => return fail(format!("the size cannot be computed: {problem}")),
        };
        if expected == actual as i128 {
            return Ok(());
        }
        match size {
            SizePlan::Slot(_, text) | SizePlan::Expression(_, text) => {
                fail(format!("has {actual} {unit}, but `{text}` is {expected}"))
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
        if bits == 64 {
            return self.write(value.to_bits(), bits, endian);
        }
        self.write(u64::from(narrow(value)?.to_bits()), bits, endian)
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
        size: &SizePlan,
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

#[inline]
#[cfg_attr(kani, kani::ensures(|result| result.is_ok() == (min <= value && value <= max)))]
fn check_range<E: Failure>(value: i128, min: i128, max: i128) -> Result<(), E> {
    if (min..=max).contains(&value) {
        Ok(())
    } else {
        fail(format!("{value} is out of range ({min} to {max})"))
    }
}

fn contains(body: &[Node], name: &str, names: &[String]) -> bool {
    body.iter().any(|node| match node {
        Node::Field(field) => names[field.name] == name,
        Node::Endian(_) => false,
        Node::Conditional(branches) => branches.iter().any(|b| contains(&b.body, name, names)),
    })
}

#[cfg(kani)]
mod proofs;
