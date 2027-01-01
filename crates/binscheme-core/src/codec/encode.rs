use std::borrow::Cow;

use super::plan::{
    active, has_slot_size, EnumId, FieldPlan, NameId, Node, Program, SizePlan, TypePlan,
};
use super::{in_element, in_field, CodecError, Failure, Limits, StackGuard};
use crate::model::{Encoding, Endian, IntegerType, Value};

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
}

pub fn run<S: Source>(
    program: &Program,
    root: usize,
    limits: Limits,
    value: &S::Value,
    source: &S,
) -> Result<Vec<u8>, S::Error> {
    let mut encoder = Encoder {
        program,
        limits,
        stack: StackGuard::new(),
        source,
        output: Vec::new(),
        used_bits: 0,
        slots: Vec::new(),
        sizes: Vec::new(),
    };
    encoder.scheme(root, value, &[], 1)?;
    Ok(encoder.output)
}

/// The size of the data that refers to a slot.
#[derive(Clone, Copy, PartialEq)]
enum DataSize {
    /// Nothing given refers to the slot.
    Unknown,
    Known(u64),
    /// Several fields refer to the slot, with different sizes.
    Conflict,
}

struct Encoder<'a, S> {
    program: &'a Program,
    limits: Limits,
    stack: StackGuard,
    source: &'a S,
    output: Vec<u8>,
    /// How many bits of the last byte the current run of bits has used. 0 when the run
    /// goes on with a new byte.
    used_bits: u8,
    /// The slots of the schemes that are being written, the innermost last.
    slots: Vec<i128>,
    /// For each slot, what it should be if it is a size field that is not given.
    sizes: Vec<DataSize>,
}

fn fail<T, E: Failure>(message: impl Into<String>) -> Result<T, E> {
    Err(CodecError::new(message).into())
}

impl<'a, S: Source> Encoder<'a, S> {
    /// `sizes` holds what the outer scheme knows about slots of this one. Leaves the
    /// slots of the scheme for the caller, who must remove them.
    fn scheme(
        &mut self,
        id: usize,
        value: &S::Value,
        sizes: &[(usize, DataSize)],
        depth: usize,
    ) -> Result<(), S::Error> {
        if depth > self.limits.max_depth {
            let limit = self.limits.max_depth;
            return fail(format!("schemes are nested more than {limit} levels deep"));
        }
        self.stack.check()?;
        let plan = &self.program.schemes[id];
        let given = self.source.field_count(value)?;
        let base = self.slots.len();
        self.slots.resize(base + plan.slots, 0);
        self.sizes.resize(base + plan.slots, DataSize::Unknown);
        for &(slot, size) in sizes {
            self.sizes[base + slot] = size;
        }
        for field in &plan.sized {
            let name = &self.program.names()[field.name];
            match (self.source.field(value, field.name)?, &field.default) {
                (Some(value), _) => self
                    .measure(&field.ty, &value, base)
                    .map_err(|e| in_field(e, name))?,
                (None, Some(text)) => {
                    if let TypePlan::String { encoding, size } = &field.ty {
                        self.add_size(size, encoding.encoded_len(text), base);
                    }
                }
                (None, None) => {}
            }
        }
        let mut used = 0;
        self.body(&plan.body, value, base, depth, &mut used)?;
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

    fn remove_slots(&mut self, base: usize) {
        self.slots.truncate(base);
        self.sizes.truncate(base);
    }

    fn active_names(&self, body: &'a [Node], base: usize, names: &mut Vec<&'a str>) {
        for node in body {
            match node {
                Node::Field(field) => names.push(&self.program.names()[field.name]),
                Node::Conditional(branches) => {
                    self.active_names(active(branches, &self.slots[base..]), base, names);
                }
            }
        }
    }

    /// Collects the sizes of a field with a dynamic size. Values of a wrong type are
    /// skipped here: another branch may use the name with another type, and writing
    /// the field reports the problem otherwise.
    fn measure(&mut self, ty: &TypePlan, value: &S::Value, base: usize) -> Result<(), S::Error> {
        match ty {
            TypePlan::Array { element, size } => {
                if let Some(bytes) = self.source.bytes(value) {
                    self.add_size(size, bytes.len(), base);
                } else if let Ok(items) = self.source.list(value) {
                    self.add_size(size, items.len(), base);
                    if has_slot_size(element) {
                        for item in &items {
                            self.measure(element, item, base)?;
                        }
                    }
                }
            }
            TypePlan::String { encoding, size } => {
                if let Ok(text) = self.source.string(value) {
                    self.add_size(size, encoding.encoded_len(&text), base);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn add_size(&mut self, size: &SizePlan, actual: usize, base: usize) {
        if let SizePlan::Slot(slot, _) = size {
            let known = &mut self.sizes[base + slot];
            let actual = DataSize::Known(actual as u64);
            *known = match *known {
                DataSize::Unknown => actual,
                old if old == actual => actual,
                _ => DataSize::Conflict,
            };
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
                    self.field(field, given, base, depth)
                        .map_err(|e| in_field(e, &self.program.names()[field.name]))?;
                }
                Node::Conditional(branches) => {
                    let body = active(branches, &self.slots[base..]);
                    self.body(body, value, base, depth, used)?;
                }
            }
        }
        Ok(())
    }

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
            (TypePlan::Integer(_) | TypePlan::Bit(_), Some(value)) => self.source.integer(value)?,
            (TypePlan::Integer(_) | TypePlan::Bit(_), None) => self.omitted_integer(field, base)?,
            (TypePlan::Enum(id, _), Some(value)) => self.source.enumeration(value, *id)?,
            (TypePlan::Enum(id, _), None) => match &field.default {
                Some(Value::Integer(value)) => *value,
                Some(Value::EnumMember(member)) => {
                    let members = &self.program.enums[*id].members;
                    let member = members.iter().find(|(name, _)| *name == member.member);
                    member.expect("the loader checks defaults").1
                }
                _ => return fail("a value is missing"),
            },
            (TypePlan::Scheme(id), Some(value)) => {
                let inner = self.slots.len();
                let known = field.exports.iter();
                let known: Vec<_> = known.map(|&(i, o)| (i, self.sizes[base + o])).collect();
                self.scheme(*id, value, &known, depth + 1)?;
                for &(from, to) in &field.exports {
                    self.slots[base + to] = self.slots[inner + from];
                }
                self.remove_slots(inner);
                return Ok(());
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
        match &field.ty {
            TypePlan::Bit(bits) => self.bits(value, *bits)?,
            TypePlan::Integer(ty) | TypePlan::Enum(_, ty) => self.integer(value, *ty)?,
            _ => unreachable!("other types return above"),
        }
        if let Some(slot) = field.slot {
            self.slots[base + slot] = value;
        }
        Ok(())
    }

    fn omitted_integer(&self, field: &FieldPlan, base: usize) -> Result<i128, S::Error> {
        match field.slot.map(|slot| self.sizes[base + slot]) {
            Some(DataSize::Known(size)) => Ok(i128::from(size)),
            Some(DataSize::Conflict) => fail("the fields that use this size have different sizes"),
            Some(DataSize::Unknown) | None => Ok(match field.default {
                Some(Value::Integer(value)) => value,
                _ => 0,
            }),
        }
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
            TypePlan::Enum(id, ty) => self.integer(self.source.enumeration(value, *id)?, *ty),
            TypePlan::Bit(bits) => self.bits(self.source.integer(value)?, *bits),
            TypePlan::Float { bits, endian } => {
                self.float(self.source.float(value)?, *bits, *endian)
            }
            TypePlan::Scheme(id) => {
                let inner = self.slots.len();
                self.scheme(*id, value, &[], depth + 1)?;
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
                let items = self.source.list(value)?;
                self.check_size(size, items.len(), "elements", base)?;
                for (index, item) in items.iter().enumerate() {
                    self.value(element, item, base, depth)
                        .map_err(|e| in_element(e, index))?;
                }
                Ok(())
            }
            TypePlan::String { encoding, size } => {
                let text = self.source.string(value)?;
                self.string(&text, *encoding, size, base)
            }
        }
    }

    /// Continues the current run of bits, from the highest bit of each byte down.
    fn bits(&mut self, value: i128, bits: u8) -> Result<(), S::Error> {
        check_range(value, 0, (1 << bits) - 1)?;
        if self.used_bits == 0 {
            self.output.push(0);
        }
        // The bits in two bytes, of which the second may not be needed.
        let end = self.used_bits + bits;
        let [first, second] = ((value as u16) << (16 - end)).to_be_bytes();
        *self.output.last_mut().expect("a byte was added above") |= first;
        if end > 8 {
            self.output.push(second);
        }
        self.used_bits = end % 8;
        Ok(())
    }

    fn check_size(
        &self,
        size: &SizePlan,
        actual: usize,
        unit: &str,
        base: usize,
    ) -> Result<(), S::Error> {
        match size {
            SizePlan::Fixed(size) if *size != actual as u64 => {
                fail(format!("has {actual} {unit}, but needs {size}"))
            }
            SizePlan::Slot(slot, path) if self.slots[base + slot] != actual as i128 => {
                let size = self.slots[base + slot];
                fail(format!("has {actual} {unit}, but `{path}` is {size}"))
            }
            _ => Ok(()),
        }
    }

    fn integer(&mut self, value: i128, ty: IntegerType) -> Result<(), S::Error> {
        check_range(value, ty.min(), ty.max())?;
        self.write(value as u64, ty.bits, ty.endian);
        Ok(())
    }

    fn float(&mut self, value: f64, bits: u8, endian: Endian) -> Result<(), S::Error> {
        if bits == 64 {
            self.write(value.to_bits(), bits, endian);
            return Ok(());
        }
        let narrow = value as f32;
        if value.is_finite() && !narrow.is_finite() {
            return fail(format!("{value} is out of range for a 32-bit float"));
        }
        self.write(u64::from(narrow.to_bits()), bits, endian);
        Ok(())
    }

    /// Writes the lowest bits of a value.
    fn write(&mut self, value: u64, bits: u8, endian: Endian) {
        let size = usize::from(bits / 8);
        match endian {
            Endian::Big => self.output.extend(&value.to_be_bytes()[8 - size..]),
            Endian::Little => self.output.extend(&value.to_le_bytes()[..size]),
        }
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
            SizePlan::Slot(..) => self.check_size(size, actual, "bytes", base)?,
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
        let padding = usize::try_from(padding).ok();
        match padding.filter(|&n| self.output.try_reserve(n).is_ok()) {
            Some(padding) => self.output.resize(self.output.len() + padding, 0),
            None => return fail("the field is too large for the memory"),
        }
        Ok(())
    }
}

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
        Node::Conditional(branches) => branches.iter().any(|b| contains(&b.body, name, names)),
    })
}
