use std::borrow::Cow;
use std::ops::{Deref, DerefMut};

use super::bits::{join_rice, zeros};
use super::plan::{
    active, fixed_levels, min_bits, min_size, Arrays, BitNumber, EnumId, Expr, Extent, FieldPlan,
    Kept, List, NameId, Node, Program, Scope, SizePlan, TypePlan,
};
use super::variable::{self, ABSENT};
use super::varint::{self, Problem};
use super::{in_element, in_field, Codec, CodecError, Failure, Limits, StackGuard};
use crate::float16;
use crate::model::{BaseType, Encoding, Endian, IntegerType, Value, VarintType};

/// Builds the values that a codec reads.
pub trait Builder {
    type Value;
    /// The fields of a scheme that is being read.
    type Fields;
    type List;
    type Error: Failure;

    fn integer(&self, value: i128) -> Result<Self::Value, Self::Error>;
    /// The member of an enum, by its position. Values without a member are integers.
    fn member(&self, definition: EnumId, member: usize) -> Result<Self::Value, Self::Error>;
    fn float(&self, value: f64) -> Result<Self::Value, Self::Error>;
    fn string(&self, value: &str) -> Result<Self::Value, Self::Error>;
    /// An array of unsigned 8-bit integers.
    fn bytes(&self, value: &[u8]) -> Result<Self::Value, Self::Error>;
    /// An array of other integers.
    fn integers(
        &self,
        values: impl ExactSizeIterator<Item = i64>,
    ) -> Result<Self::Value, Self::Error>;
    fn start_fields(&self) -> Self::Fields;
    fn field(
        &self,
        fields: &mut Self::Fields,
        name: NameId,
        value: Self::Value,
    ) -> Result<(), Self::Error>;
    fn finish_fields(&self, fields: Self::Fields) -> Self::Value;
    fn start_list(&self) -> Self::List;
    fn element(&self, list: &mut Self::List, value: Self::Value) -> Result<(), Self::Error>;
    fn finish_list(&self, list: Self::List) -> Self::Value;

    /// A stand-in for every value, when the caller only needs to know where values end.
    /// Parts of the data are then passed over, and text is not checked.
    fn skipped(&self) -> Option<Self::Value> {
        None
    }
}

/// Where a field of the outermost scheme starts.
#[derive(Debug, Clone, Copy)]
pub struct Start {
    /// See [`FieldPlan::number`].
    pub field: usize,
    position: usize,
    used_bits: u8,
    endian: Option<Endian>,
}

/// Where a decoder is. A field is read in the same way from the same place.
#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub position: usize,
    /// How many bits of the byte before `position` the current run of bits has used. 0
    /// when the run goes on with a new byte.
    used_bits: u8,
    /// The byte order of the types that leave it open.
    endian: Option<Endian>,
    region: Region,
    /// How many bytes may still be read at offsets.
    overlap: u64,
    /// How many schemes and elements that take no bytes may still be read.
    empty: u64,
}

impl Extent for Place {
    #[cfg_attr(kani, kani::requires(self.region.start <= self.position && self.position <= self.region.end))]
    #[cfg_attr(kani, kani::ensures(|left| *left >= 0 && self.position as i128 + left == self.region.end as i128))]
    fn remaining(&self) -> i128 {
        (self.region.end - self.position) as i128
    }

    #[cfg_attr(kani, kani::requires(self.region.start <= self.position && self.position <= self.region.end))]
    #[cfg_attr(kani, kani::ensures(|end| *end == (self.position - self.region.start) as i128 + self.remaining()))]
    fn end(&self) -> i128 {
        (self.region.end - self.region.start) as i128
    }
}

/// The part of the data that can be read.
#[derive(Debug, Clone, Copy)]
struct Region {
    /// Offsets count from here.
    start: usize,
    end: usize,
    /// The end of the last byte that was read at an offset.
    last: usize,
}

pub(super) struct Decoder<'a, B> {
    program: &'a Program,
    limits: Limits,
    stack: StackGuard,
    /// The whole input.
    data: &'a [u8],
    builder: &'a B,
    place: Place,
    /// The slots of the schemes that are being read, the innermost last.
    pub slots: Vec<i128>,
    pub arrays: Arrays,
}

impl<B> Deref for Decoder<'_, B> {
    type Target = Place;

    fn deref(&self) -> &Place {
        &self.place
    }
}

impl<B> DerefMut for Decoder<'_, B> {
    fn deref_mut(&mut self) -> &mut Place {
        &mut self.place
    }
}

impl<'a, B: Builder> Decoder<'a, B> {
    pub fn new(program: &'a Program, limits: Limits, data: &'a [u8], builder: &'a B) -> Self {
        Self {
            program,
            limits,
            stack: StackGuard::new(),
            data,
            builder,
            place: Place {
                position: 0,
                used_bits: 0,
                endian: None,
                region: Region {
                    start: 0,
                    end: data.len(),
                    last: 0,
                },
                overlap: limits.max_overlap.saturating_mul(data.len() as u64),
                empty: limits.max_empty(data.len()),
            },
            slots: Vec::new(),
            arrays: Arrays::default(),
        }
    }

    pub fn place(&self) -> Place {
        self.place
    }

    pub fn start(&self, field: &FieldPlan) -> Start {
        Start {
            field: field.number,
            position: self.position,
            used_bits: self.used_bits,
            endian: self.place.endian,
        }
    }

    /// Goes to a field of a scheme that takes up all of the data.
    pub fn go_to_start(&mut self, start: Start) {
        self.position = start.position;
        self.used_bits = start.used_bits;
        self.place.endian = start.endian;
    }

    pub fn go_to(&mut self, place: Place) {
        self.place = place;
    }

    /// Reads the outermost scheme at the current position, and moves to its end.
    pub fn outermost<T>(
        &mut self,
        codec: &Codec,
        read: impl FnOnce(&mut Self) -> Result<T, B::Error>,
    ) -> Result<T, B::Error> {
        codec.push_arguments(&mut self.slots)?;
        self.region.start = self.position;
        self.used_bits = 0;
        let result = read(self)?;
        self.position = self.position.max(self.region.last);
        Ok(result)
    }

    /// Like [`field`](Self::field), but builds the value with another builder.
    pub fn field_with<C: Builder>(
        &mut self,
        builder: &C,
        field: &FieldPlan,
        base: usize,
        depth: usize,
    ) -> Result<C::Value, C::Error> {
        let mut decoder = Decoder {
            program: self.program,
            limits: self.limits,
            stack: self.stack,
            data: self.data,
            builder,
            place: self.place,
            slots: std::mem::take(&mut self.slots),
            arrays: std::mem::take(&mut self.arrays),
        };
        let result = decoder.field(field, base, depth);
        self.place = decoder.place;
        self.slots = decoder.slots;
        self.arrays = decoder.arrays;
        result
    }

    /// Reads one value after another until the data ends.
    pub fn repeat(
        &mut self,
        mut read: impl FnMut(&mut Self) -> Result<(), B::Error>,
    ) -> Result<(), B::Error> {
        let mut index = 0;
        while self.position < self.data.len() {
            let start = self.position;
            read(self).map_err(|e| in_element(e, index))?;
            self.slots.clear();
            self.arrays.lists.clear();
            if self.position == start {
                let error = self.fail("takes no bytes, so the values after it cannot be found");
                return error.map_err(|e| in_element(e, index));
            }
            index += 1;
        }
        Ok(())
    }

    fn fail<T>(&self, message: impl Into<String>) -> Result<T, B::Error> {
        Err(CodecError::new(message).at(self.position).into())
    }

    #[cfg_attr(kani, kani::requires(self.is_valid()))]
    #[cfg_attr(kani, kani::modifies(&self.place))]
    #[cfg_attr(kani, kani::ensures(|result| self.is_valid()))]
    #[cfg_attr(kani, kani::ensures(|result| result.is_ok() == (size <= old(self.left()))))]
    #[cfg_attr(kani, kani::ensures(|result| self.position == old(self.position) + result.as_ref().map_or(0, |bytes| bytes.len())))]
    #[cfg_attr(kani, kani::ensures(|result| result.as_ref().map_or(true, |bytes| bytes.len() as u64 == size)))]
    fn take(&mut self, size: u64) -> Result<&'a [u8], B::Error> {
        let left = self.left();
        if size > left {
            return self.fail(format!("needs {size} bytes, but only {left} are left"));
        }
        let start = self.position;
        self.position += size as usize;
        Ok(&self.data[start..self.position])
    }

    /// Counts a scheme or an element that takes no bytes. Arrays of them can contain each
    /// other, so a limit for each array is not enough.
    #[cfg_attr(kani, kani::requires(self.is_valid()))]
    #[cfg_attr(kani, kani::modifies(&self.place))]
    #[cfg_attr(kani, kani::ensures(|result| self.is_valid()))]
    #[cfg_attr(kani, kani::ensures(|result| result.is_ok() == (old(self.place.empty) > 0)))]
    #[cfg_attr(kani, kani::ensures(|result| u64::from(result.is_ok()) == old(self.place.empty) - self.place.empty))]
    #[cold]
    fn count_empty(&mut self) -> Result<(), B::Error> {
        let Some(rest) = self.place.empty.checked_sub(1) else {
            let limit = self.limits.max_empty(self.data.len());
            return self.fail(format!(
                "more than {limit} schemes and elements take no bytes"
            ));
        };
        self.place.empty = rest;
        Ok(())
    }

    /// How many bytes are left in the region.
    #[cfg_attr(kani, kani::requires(self.is_valid()))]
    #[cfg_attr(kani, kani::ensures(|left| self.position as u64 + left == self.region.end as u64))]
    #[inline]
    fn left(&self) -> u64 {
        (self.region.end - self.position) as u64
    }

    /// The bits that are left in the last byte of the current run.
    #[cfg_attr(kani, kani::requires(self.used_bits < 8))]
    #[cfg_attr(kani, kani::ensures(|bits| *bits < 8 && (self.used_bits + bits) % 8 == 0))]
    fn unread_bits(&self) -> u8 {
        (8 - self.used_bits) % 8
    }

    /// Continues the current run of bits. Returns the bytes that hold them and the
    /// position of the first bit.
    #[cfg_attr(kani, kani::requires(self.is_valid() && bits <= 64 * u128::from(u64::MAX)))]
    #[cfg_attr(kani, kani::modifies(&self.place))]
    #[cfg_attr(kani, kani::ensures(|result| self.is_valid()))]
    #[cfg_attr(kani, kani::ensures(|result| result.is_ok() == (bits <= old(self.left_bits()))))]
    #[cfg_attr(kani, kani::ensures(|result| result.is_err() || old(self.left_bits()) - self.left_bits() == bits))]
    #[cfg_attr(kani, kani::ensures(|result| result.as_ref().map_or(true, |(bytes, start)| u128::from(*start) + bits <= bytes.len() as u128 * 8)))]
    fn take_bits(&mut self, bits: u128) -> Result<(&'a [u8], u8), B::Error> {
        let start = self.used_bits;
        let first = self.position - usize::from(start > 0);
        let new = bits.saturating_sub(u128::from(self.unread_bits()));
        // More bytes than 64 bits can count are more than are left.
        self.take(u64::try_from(new.div_ceil(8)).unwrap_or(u64::MAX))?;
        self.used_bits = ((u128::from(start) + bits) % 8) as u8;
        Ok((&self.data[first..self.position], start))
    }

    /// Reads 0 bits up to the next 1, and returns how many there are.
    #[cfg_attr(kani, kani::requires(self.is_valid()))]
    #[cfg_attr(kani, kani::modifies(&self.place))]
    #[cfg_attr(kani, kani::ensures(|result| self.is_valid()))]
    #[cfg_attr(kani, kani::ensures(|result| result.as_ref().map_or(true, |zeros| old(self.left_bits()) - self.left_bits() == u128::from(*zeros) + 1)))]
    fn take_zeros(&mut self) -> Result<u64, B::Error> {
        let start = self.used_bits;
        let first = self.position - usize::from(start > 0);
        match zeros(&self.data[first..self.region.end], start) {
            Some(zeros) => {
                self.take_bits(u128::from(zeros) + 1)?;
                Ok(zeros)
            }
            None => self.fail("the data ends before the number does"),
        }
    }

    /// Reads a bit type whose size or value decides how many bits it has.
    fn bit_number(&mut self, number: &BitNumber, base: usize) -> Result<i128, B::Error> {
        let take = |decoder: &mut Self, size: u8| {
            if size == 0 {
                return Ok::<u64, B::Error>(0);
            }
            let (bytes, start) = decoder.take_bits(u128::from(size))?;
            Ok(bits_at(bytes, u64::from(start), size))
        };
        match number {
            BitNumber::Sized { signed, size } => {
                let size = self.width(size, 64, base)?;
                let raw = take(self, size)?;
                Ok(if *signed && size > 0 {
                    i128::from(sign_extend(raw, size))
                } else {
                    i128::from(raw)
                })
            }
            BitNumber::Unary => self.take_zeros().map(i128::from),
            BitNumber::Rice(size) => {
                let size = self.width(size, 63, base)?;
                let high = self.take_zeros()?;
                let low = take(self, size)?;
                match join_rice(high, low, size) {
                    Some(value) => Ok(i128::from(value)),
                    None => self.fail("the number does not fit 64 bits"),
                }
            }
        }
    }

    /// The size of a bit type.
    #[inline]
    fn width(&self, size: &SizePlan, max: u8, base: usize) -> Result<u8, B::Error> {
        match self.size(size, base)? {
            size if size <= u64::from(max) => Ok(size as u8),
            size => self.fail(format!("a size of {size} bits is more than {max}")),
        }
    }

    /// Reads an array of such numbers.
    #[inline(never)]
    fn bit_numbers(
        &mut self,
        number: &BitNumber,
        count: u64,
        base: usize,
    ) -> Result<B::Value, B::Error> {
        let skipped = self.builder.skipped();
        // Nearly all numbers fit this type. `larger` is for the first one that does not and
        // those after it.
        let mut values = Vec::new();
        let mut larger = Vec::new();
        for index in 0..count as usize {
            self.arrays.index = index;
            let start = (self.position, self.used_bits);
            let value = self
                .bit_number(number, base)
                .and_then(|value| {
                    if (self.position, self.used_bits) == start {
                        self.count_empty()?;
                    }
                    Ok(value)
                })
                .map_err(|e| in_element(e, index))?;
            if skipped.is_some() {
                continue;
            }
            match i64::try_from(value) {
                Ok(value) if larger.is_empty() => values.push(value),
                _ => larger.push(value),
            }
        }
        self.arrays.count = count as usize;
        if let Some(value) = skipped {
            return Ok(value);
        }
        if larger.is_empty() {
            return self.builder.integers(values.into_iter());
        }
        let mut list = self.builder.start_list();
        for value in values.into_iter().map(i128::from).chain(larger) {
            let value = self.builder.integer(value)?;
            self.builder.element(&mut list, value)?;
        }
        Ok(self.builder.finish_list(list))
    }

    /// What expressions at the current position refer to, in the scheme with slots at `base`.
    #[inline]
    fn scope(&self, base: usize) -> Scope<'_> {
        Scope {
            slots: &self.slots[base..],
            arrays: &self.arrays,
            extent: &self.place,
        }
    }

    /// Evaluates something that depends on slots of the current scheme.
    fn evaluate(&self, e: &Expr, base: usize) -> Result<i128, B::Error> {
        match e.evaluate(&self.scope(base)) {
            Ok(value) => Ok(value),
            Err(problem) => self.fail(problem),
        }
    }

    /// Like [`scheme`](Self::scheme), with the arguments that the scheme at `base` gives.
    fn inner_scheme(
        &mut self,
        id: usize,
        arguments: &[Expr],
        base: usize,
        depth: usize,
    ) -> Result<B::Value, B::Error> {
        self.push_arguments(arguments, base)?;
        self.scheme(id, depth + 1)
    }

    fn push_arguments(&mut self, arguments: &[Expr], base: usize) -> Result<(), B::Error> {
        for argument in arguments {
            // The slots of the current scheme stay where they are.
            let value = self.evaluate(argument, base)?;
            self.slots.push(value);
        }
        Ok(())
    }

    /// Goes to the scheme that a field holds: into its region, and puts its parameters
    /// into slots. `None` if the field holds something else.
    pub fn enter(&mut self, ty: &TypePlan, base: usize) -> Result<Option<usize>, B::Error> {
        let TypePlan::Scheme(id, arguments) = ty.unwrap_sized() else {
            return Ok(None);
        };
        if let TypePlan::Sized { size, .. } = ty {
            self.start_region(size, base)?;
        }
        self.push_arguments(arguments, base)?;
        Ok(Some(*id))
    }

    /// Limits reading to the next bytes. Returns the region before this.
    #[cfg_attr(kani, kani::requires(self.is_valid()))]
    #[cfg_attr(kani, kani::modifies(&self.place))]
    #[cfg_attr(kani, kani::ensures(|result| self.is_valid()))]
    #[cfg_attr(kani, kani::ensures(|result| result.as_ref().map_or(true, |outer| self.region.end <= outer.end)))]
    #[cfg_attr(kani, kani::ensures(|result| self.position == old(self.position)))]
    fn start_region(&mut self, size: &SizePlan, base: usize) -> Result<Region, B::Error> {
        let size = self.size(size, base)?;
        let left = self.left();
        if size > left {
            return self.fail(format!("needs {size} bytes, but only {left} are left"));
        }
        self.used_bits = 0;
        let outer = self.region;
        self.region = Region {
            start: self.position,
            end: self.position + size as usize,
            last: self.position,
        };
        Ok(outer)
    }

    /// Leaves the slots of the scheme for the caller, who must remove them. The values of
    /// the parameters must be the last slots.
    pub fn scheme(&mut self, id: usize, depth: usize) -> Result<B::Value, B::Error> {
        let mut fields = self.builder.start_fields();
        self.fields(id, depth, &mut |decoder, field, base| {
            let value = decoder.field(field, base, depth)?;
            decoder.builder.field(&mut fields, field.name, value)
        })?;
        Ok(self.builder.finish_fields(fields))
    }

    /// Calls `visit` at the start of every field of a scheme, with the position of its
    /// slots. It must read the field. Leaves the slots like [`scheme`](Self::scheme).
    pub fn fields(
        &mut self,
        id: usize,
        depth: usize,
        visit: &mut impl FnMut(&mut Self, &'a FieldPlan, usize) -> Result<(), B::Error>,
    ) -> Result<(), B::Error> {
        if depth > self.limits.max_depth {
            let limit = self.limits.max_depth;
            return self.fail(format!("schemes are nested more than {limit} levels deep"));
        }
        self.stack.check().map_err(|e| e.at(self.position))?;
        let plan = &self.program.schemes[id];
        let base = self.slots.len() - plan.parameters;
        self.slots.resize(base + plan.slots, ABSENT);
        self.arrays.start(plan, &mut self.slots[base..]);
        let (start, endian) = ((self.position, self.used_bits), self.endian);
        self.body(&plan.body, base, visit)?;
        self.endian = endian;
        if (self.position, self.used_bits) == start && depth > 1 {
            self.count_empty()?;
        }
        self.arrays.end(plan, &self.slots[base..]);
        Ok(())
    }

    fn body(
        &mut self,
        body: &'a [Node],
        base: usize,
        visit: &mut impl FnMut(&mut Self, &'a FieldPlan, usize) -> Result<(), B::Error>,
    ) -> Result<(), B::Error> {
        for node in body {
            match node {
                Node::Field(field) => {
                    if field.new_run {
                        self.used_bits = 0;
                    }
                    let result = match &field.offset {
                        None => visit(self, field, base),
                        Some(offset) => self.at_offset(field, offset, base, visit),
                    };
                    result.map_err(|e| in_field(e, &self.program.names()[field.name]))?;
                }
                Node::Hidden(field) => {
                    self.variable(field, base)
                        .map_err(|e| in_field(e, &self.program.names()[field.name]))?;
                }
                Node::Endian(endian) => self.endian = Some(*endian),
                Node::Align => self.used_bits = 0,
                Node::Conditional(branches) => {
                    let body = match active(branches, &self.scope(base)) {
                        Ok(body) => body,
                        Err(problem) => return self.fail(problem),
                    };
                    self.body(body, base, visit)?;
                }
            }
        }
        Ok(())
    }

    /// Calls `visit` at an offset in the region, and comes back.
    #[cold]
    #[allow(clippy::type_complexity)]
    fn at_offset(
        &mut self,
        field: &'a FieldPlan,
        offset: &Expr,
        base: usize,
        visit: &mut dyn FnMut(&mut Self, &'a FieldPlan, usize) -> Result<(), B::Error>,
    ) -> Result<(), B::Error> {
        let offset = self.evaluate(offset, base)?;
        let size = self.place.end();
        if !(0..=size).contains(&offset) {
            return self.fail(format!(
                "the offset {offset} is outside of the {size} bytes"
            ));
        }
        let start = self.region.start + offset as usize;
        let back = std::mem::replace(&mut self.position, start);
        visit(self, field, base)?;
        let end = std::mem::replace(&mut self.position, back);
        self.used_bits = 0;
        self.region.last = self.region.last.max(end);
        match self.overlap.checked_sub((end - start).max(1) as u64) {
            Some(rest) => self.overlap = rest,
            None => {
                let limit = self.limits.max_overlap;
                return self.fail(format!(
                    "the fields at offsets take more than {limit} times the size of the input"
                ));
            }
        }
        Ok(())
    }

    /// Passes over `size` bytes of values of a type, if the builder does not need them
    /// and reading them could not fail.
    fn skip(&mut self, ty: &TypePlan, size: u64, depth: usize) -> Option<B::Value> {
        let value = self.builder.skipped()?;
        let levels = fixed_levels(ty, &self.program.schemes)?;
        let left = self.left();
        if depth.saturating_add(levels) > self.limits.max_depth || size > left {
            return None;
        }
        self.position += size as usize;
        Some(value)
    }

    pub fn field(
        &mut self,
        field: &'a FieldPlan,
        base: usize,
        depth: usize,
    ) -> Result<B::Value, B::Error> {
        let start = self.position;
        let value = match &field.ty {
            TypePlan::Integer(ty) | TypePlan::Enum(_, BaseType::Integer(ty)) => {
                self.integer(*ty)?
            }
            TypePlan::Varint(ty) | TypePlan::Enum(_, BaseType::Varint(ty)) => self.varint(*ty)?,
            // Most bit fields lie in one byte.
            TypePlan::Bit(bits) if self.used_bits + bits <= 8 => {
                if self.used_bits == 0 {
                    self.take(1)?;
                }
                let byte = self.data[self.position - 1];
                let end = self.used_bits + bits;
                self.used_bits = end % 8;
                i128::from(byte >> (8 - end) & (u8::MAX >> (8 - bits)))
            }
            TypePlan::Bit(bits) => {
                let (bytes, start) = self.take_bits(u128::from(*bits))?;
                i128::from(bits_at(bytes, u64::from(start), *bits))
            }
            TypePlan::Bits(number) => self.bit_number(number, base)?,
            TypePlan::String { encoding, size } if field.constant => {
                return self.constant_string(field, *encoding, size, base);
            }
            TypePlan::Sized { inner, size } => {
                let outer = self.start_region(size, base)?;
                let value = self.exporting(field, inner, base, depth)?;
                let (end, region_end) = (self.position.max(self.region.last), self.region.end);
                if end < region_end {
                    self.position = end;
                    return self.fail(format!(
                        "{} bytes of the region are left after the value",
                        region_end - end
                    ));
                }
                self.region = outer;
                self.position = region_end;
                return Ok(value);
            }
            TypePlan::Variable(_) => {
                let value = self.variable(field, base)?;
                return self.builder.integer(value);
            }
            ty if field.kept.is_none() => return self.value(ty, base, depth),
            ty => return self.exporting(field, ty, base, depth),
        };
        if let (true, Some(expected)) = (field.constant, field.default_integer) {
            if value != expected {
                self.position = start;
                return self.fail(format!("must be {expected}, but is {value}"));
            }
        }
        if let Some(slot) = field.slot {
            self.slots[base + slot] = value;
        }
        match &field.ty {
            TypePlan::Enum(id, _) => self.enumeration(*id, value),
            _ => self.builder.integer(value),
        }
    }

    /// Calculates a variable.
    #[cold]
    fn variable(&mut self, field: &FieldPlan, base: usize) -> Result<i128, B::Error> {
        let TypePlan::Variable(e) = &field.ty else {
            unreachable!("only variables are calculated");
        };
        let value = match e.evaluate(&self.scope(base)) {
            Ok(value) if variable::fits(value) => value,
            Ok(value) => return self.fail(variable::out_of_range(value)),
            Err(problem) => return self.fail(format!("cannot be calculated: {problem}")),
        };
        if let Some(slot) = field.slot {
            self.slots[base + slot] = value;
        }
        Ok(value)
    }

    /// Reads a value and keeps what expressions need from it: the slots that the field
    /// exports, lists of the values in an array, or the number in a text.
    fn exporting(
        &mut self,
        field: &'a FieldPlan,
        ty: &'a TypePlan,
        base: usize,
        depth: usize,
    ) -> Result<B::Value, B::Error> {
        let Some(kept) = &field.kept else {
            return self.value(ty, base, depth);
        };
        let (id, arguments) = match ty {
            TypePlan::Scheme(id, arguments) => (id, arguments),
            TypePlan::Array { element, size } => {
                let value = if kept.collects.is_empty() {
                    self.value(ty, base, depth)?
                } else {
                    self.collecting(kept, element, size, base, depth)?
                };
                for slot in &kept.counts {
                    self.slots[base + slot] = self.arrays.count as i128;
                }
                return Ok(value);
            }
            TypePlan::String { encoding, size } => {
                let start = self.position;
                let bytes = self.string_bytes(*encoding, size, base)?;
                let text = text(bytes, *encoding);
                for &(number, slot) in &kept.numbers {
                    self.slots[base + slot] = match &text {
                        Ok(text) => variable::text_slot(text, number),
                        Err(_) => variable::invalid_text_slot(),
                    };
                }
                return self.text(text, start);
            }
            _ => unreachable!("only schemes, arrays and strings have parts"),
        };
        let inner = self.slots.len();
        let value = self.inner_scheme(*id, arguments, base, depth)?;
        for &(from, to) in &kept.exports {
            self.slots[base + to] = self.slots[inner + from];
        }
        self.slots.truncate(inner);
        Ok(value)
    }

    /// Reads an array and keeps lists of its values.
    #[inline(never)]
    fn collecting(
        &mut self,
        kept: &Kept,
        element: &'a TypePlan,
        size: &'a SizePlan,
        base: usize,
        depth: usize,
    ) -> Result<B::Value, B::Error> {
        let collects = kept.collects.iter();
        let mut lists: Vec<_> = collects.map(|c| (c.0.unwrap_or(0), Vec::new())).collect();
        let value = if let TypePlan::Scheme(id, arguments) = element {
            match size {
                SizePlan::Rest => self.rest(element, base, depth, &mut lists)?,
                SizePlan::Until(condition, ..) => {
                    self.until(element, condition, base, depth, &mut lists)?
                }
                _ => {
                    let count = self.size(size, base)?;
                    self.check_count(element, count, base)?;
                    let mut list = self.builder.start_list();
                    let (inner, kept) = (self.slots.len(), self.arrays.lists.len());
                    for index in 0..count as usize {
                        self.arrays.index = index;
                        self.arrays.follows = index > 0;
                        let value = self
                            .inner_scheme(*id, arguments, base, depth)
                            .map_err(|e| in_element(e, index))?;
                        self.collect(&mut lists, inner);
                        self.slots.truncate(inner);
                        self.arrays.lists.truncate(kept);
                        self.builder.element(&mut list, value)?;
                    }
                    self.arrays.count = count as usize;
                    self.builder.finish_list(list)
                }
            }
        } else {
            // Reads the numbers a second time. They contain nothing that could be read
            // again and again.
            let (start, index) = (self.place, self.arrays.index);
            let value = match size {
                SizePlan::Rest => self.rest(element, base, depth, &mut [])?,
                _ => {
                    let count = self.size(size, base)?;
                    self.array(element, count, base, depth)?
                }
            };
            let end = std::mem::replace(&mut self.place, start);
            self.arrays.index = index;
            let mut list = Vec::new();
            match element {
                TypePlan::Bit(bits) => {
                    for _ in 0..self.size(size, base)? {
                        let (bytes, first) = self.take_bits(u128::from(*bits))?;
                        list.push(i128::from(bits_at(bytes, u64::from(first), *bits)));
                    }
                }
                TypePlan::Bits(number) => {
                    for index in 0..self.size(size, base)? {
                        self.arrays.index = index as usize;
                        list.push(self.bit_number(number, base)?);
                    }
                    self.arrays.index = index;
                }
                TypePlan::Integer(ty) | TypePlan::Enum(_, BaseType::Integer(ty)) => {
                    while self.position < end.position {
                        list.push(self.integer(*ty)?);
                    }
                }
                TypePlan::Varint(ty) | TypePlan::Enum(_, BaseType::Varint(ty)) => {
                    while self.position < end.position {
                        list.push(self.varint(*ty)?);
                    }
                }
                _ => unreachable!("the loader checks that the elements are integers"),
            }
            self.place = end;
            lists = vec![(0, list)];
            value
        };
        for ((_, slot), (_, list)) in kept.collects.iter().zip(lists) {
            self.arrays.lists.push(List::new(list));
            self.slots[base + slot] = self.arrays.lists.len() as i128;
        }
        Ok(value)
    }

    /// Adds the values that an element, whose slots are at `inner`, has for lists. Each
    /// list is there with its slot in the element.
    #[inline]
    fn collect(&self, lists: &mut [(usize, Vec<i128>)], inner: usize) {
        for (slot, list) in lists {
            list.push(self.slots[inner + *slot]);
        }
    }

    fn constant_string(
        &mut self,
        field: &FieldPlan,
        encoding: Encoding,
        size: &SizePlan,
        base: usize,
    ) -> Result<B::Value, B::Error> {
        let Some(Value::String(expected)) = &field.default else {
            unreachable!("the loader checks the values of constants");
        };
        let start = self.position;
        let bytes = self.string_bytes(encoding, size, base)?;
        if text(bytes, encoding).ok().as_deref() != Some(expected.as_str()) {
            self.position = start;
            return self.fail(format!("must be {expected:?}"));
        }
        for &(number, slot) in field.kept.iter().flat_map(|kept| &kept.numbers) {
            self.slots[base + slot] = variable::text_slot(expected, number);
        }
        self.builder.string(expected)
    }

    fn value(&mut self, ty: &'a TypePlan, base: usize, depth: usize) -> Result<B::Value, B::Error> {
        match ty {
            TypePlan::Integer(ty) => {
                let value = self.integer(*ty)?;
                self.builder.integer(value)
            }
            TypePlan::Varint(ty) => {
                let value = self.varint(*ty)?;
                self.builder.integer(value)
            }
            TypePlan::Enum(id, ty) => {
                let value = match ty {
                    BaseType::Integer(ty) => self.integer(*ty)?,
                    BaseType::Varint(ty) => self.varint(*ty)?,
                };
                self.enumeration(*id, value)
            }
            TypePlan::Bit(_) | TypePlan::Bits(_) => {
                unreachable!("arrays read their bits themselves")
            }
            TypePlan::Float { bits, endian } => {
                let endian = self.endian(*endian)?;
                let bytes = self.take(u64::from(bits / 8))?;
                let raw = unsigned(bytes, endian);
                self.builder.float(match bits {
                    16 => float16::to_f64(raw as u16),
                    32 => f64::from(f32::from_bits(raw as u32)),
                    _ => f64::from_bits(raw),
                })
            }
            TypePlan::Scheme(id, arguments) => {
                let size = self.program.schemes[*id].min_size;
                if let Some(value) = self.skip(ty, size, depth) {
                    return Ok(value);
                }
                let (inner, kept) = (self.slots.len(), self.arrays.lists.len());
                let value = self.inner_scheme(*id, arguments, base, depth)?;
                self.slots.truncate(inner);
                self.arrays.lists.truncate(kept);
                Ok(value)
            }
            TypePlan::Array { element, size } => match size {
                SizePlan::Rest => self.rest(element, base, depth, &mut []),
                SizePlan::Until(condition, ..) => {
                    self.until(element, condition, base, depth, &mut [])
                }
                _ => {
                    let count = self.size(size, base)?;
                    self.array(element, count, base, depth)
                }
            },
            TypePlan::String { encoding, size } => self.string(*encoding, size, base),
            TypePlan::Sized { .. } | TypePlan::Variable(_) => {
                unreachable!("only fields are regions or variables")
            }
        }
    }

    /// The byte order to use for a type.
    fn endian(&self, endian: Endian) -> Result<Endian, B::Error> {
        match (endian, self.place.endian) {
            (Endian::Dynamic, Some(endian)) => Ok(endian),
            (Endian::Dynamic, None) => self.fail("no `endian` statement has set the byte order"),
            _ => Ok(endian),
        }
    }

    fn integer(&mut self, ty: IntegerType) -> Result<i128, B::Error> {
        let endian = self.endian(ty.endian)?;
        let bytes = self.take(u64::from(ty.bits / 8))?;
        let raw = unsigned(bytes, endian);
        Ok(if ty.signed {
            i128::from(sign_extend(raw, ty.bits))
        } else {
            i128::from(raw)
        })
    }

    #[cfg_attr(kani, kani::requires(self.is_valid() && ty.is_valid()))]
    #[cfg_attr(kani, kani::modifies(&self.place))]
    #[cfg_attr(kani, kani::ensures(|result| self.is_valid()))]
    #[cfg_attr(kani, kani::ensures(|result| result.is_ok() == (self.position > old(self.position))))]
    #[inline(never)] // Keeps the code for the other types small.
    fn varint(&mut self, ty: VarintType) -> Result<i128, B::Error> {
        let bytes = &self.data[self.position..self.region.end];
        match varint::read(bytes, ty) {
            Ok((value, size)) => {
                self.position += size;
                Ok(value)
            }
            Err(Problem::Unfinished) => self.fail("the data ends before the number does"),
            Err(Problem::TooLong) => self.fail(format!("takes more than {} bytes", ty.max_bytes())),
            Err(Problem::OutOfRange(value)) => self.fail(format!(
                "{value} is out of range ({} to {})",
                ty.min(),
                ty.max()
            )),
        }
    }

    fn enumeration(&self, id: EnumId, value: i128) -> Result<B::Value, B::Error> {
        match self.program.enums[id].member(value) {
            Some(member) => self.builder.member(id, member),
            None => self.builder.integer(value),
        }
    }

    #[inline]
    fn size(&self, size: &SizePlan, base: usize) -> Result<u64, B::Error> {
        if let SizePlan::Fixed(size) = size {
            return Ok(*size);
        }
        if let SizePlan::Slot(slot, _) = size {
            if let Ok(size) = u64::try_from(self.slots[base + slot]) {
                return Ok(size);
            }
        }
        self.other_size(size, base)
    }

    /// The sizes that are calculated or not valid.
    #[inline(never)]
    fn other_size(&self, size: &SizePlan, base: usize) -> Result<u64, B::Error> {
        let (value, text) = match size {
            SizePlan::Fixed(size) => return Ok(*size),
            SizePlan::Slot(slot, path) => (self.slots[base + slot], path),
            SizePlan::Expression(e, text) | SizePlan::Measured(e, text) => {
                match e.evaluate(&self.scope(base)) {
                    Ok(value) => (value, text),
                    Err(problem) => return self.fail(format!("the size `{text}`: {problem}")),
                }
            }
            SizePlan::Rest => return Ok(self.left()),
            SizePlan::Until(..) | SizePlan::UntilZero => {
                unreachable!("the end is found while reading")
            }
        };
        match u64::try_from(value) {
            Ok(size) => Ok(size),
            Err(_) if value < 0 => self.fail(format!("the size `{text}` is negative ({value})")),
            Err(_) => self.fail(format!("the size `{text}` is too large ({value})")),
        }
    }

    /// Reads elements up to the end of the region.
    fn rest(
        &mut self,
        element: &'a TypePlan,
        base: usize,
        depth: usize,
        lists: &mut [(usize, Vec<i128>)],
    ) -> Result<B::Value, B::Error> {
        if let TypePlan::Integer(ty) = element {
            let (left, size) = (self.left(), u64::from(ty.bits / 8));
            if left % size == 0 {
                return self.array(element, left / size, base, depth);
            }
        }
        self.elements(element, base, depth, lists, |decoder, _| {
            Ok(decoder.left() == 0)
        })
    }

    /// Reads elements up to the first one for which a condition is true.
    fn until(
        &mut self,
        element: &'a TypePlan,
        condition: &Expr,
        base: usize,
        depth: usize,
        lists: &mut [(usize, Vec<i128>)],
    ) -> Result<B::Value, B::Error> {
        let mut first = true;
        self.elements(element, base, depth, lists, |decoder, inner| {
            Ok(!std::mem::take(&mut first) && decoder.evaluate(condition, inner)? != 0)
        })
    }

    /// Reads elements until `done` returns true. It is called before every element, with
    /// the position of the slots that the element before it has left, if it is a scheme.
    /// See [`collect`](Self::collect) for `lists`.
    fn elements(
        &mut self,
        element: &'a TypePlan,
        base: usize,
        depth: usize,
        lists: &mut [(usize, Vec<i128>)],
        mut done: impl FnMut(&Self, usize) -> Result<bool, B::Error>,
    ) -> Result<B::Value, B::Error> {
        let mut list = self.builder.start_list();
        let (inner, kept) = (self.slots.len(), self.arrays.lists.len());
        let mut index = 0;
        let mut before = None;
        while !done(self, inner).map_err(|e| in_element(e, index))? {
            self.slots.truncate(inner);
            self.arrays.lists.truncate(kept);
            let place = Some((self.position, self.used_bits));
            if before == place {
                let error = self.fail("takes no bytes, so the array would never end");
                return error.map_err(|e| in_element(e, index - 1));
            }
            before = place;
            self.arrays.index = index;
            self.arrays.follows = index > 0;
            let value = match element {
                TypePlan::Scheme(id, arguments) => self.inner_scheme(*id, arguments, base, depth),
                _ => self.value(element, base, depth),
            };
            let value = value.map_err(|e| in_element(e, index))?;
            self.collect(lists, inner);
            self.builder.element(&mut list, value)?;
            index += 1;
        }
        self.slots.truncate(inner);
        self.arrays.lists.truncate(kept);
        (self.arrays.follows, self.arrays.count) = (false, index);
        Ok(self.builder.finish_list(list))
    }

    fn array(
        &mut self,
        element: &'a TypePlan,
        count: u64,
        base: usize,
        depth: usize,
    ) -> Result<B::Value, B::Error> {
        // The arrays in the elements also set this, so it is set again after them.
        self.arrays.count = count as usize;
        if let TypePlan::Bit(bits) = element {
            let (bytes, start) = self.take_bits(u128::from(count) * u128::from(*bits))?;
            let values = (0..count as usize).map(|index| {
                let position = u64::from(start) + index as u64 * u64::from(*bits);
                bits_at(bytes, position, *bits)
            });
            // Unsigned 64-bit integers do not fit the iterator's type.
            if *bits < 64 {
                return self.builder.integers(values.map(|v| v as i64));
            }
            let mut list = self.builder.start_list();
            for value in values {
                let value = self.builder.integer(i128::from(value))?;
                self.builder.element(&mut list, value)?;
            }
            return Ok(self.builder.finish_list(list));
        }
        let needed = self.check_count(element, count, base)?;
        if let TypePlan::Bits(number) = element {
            return self.bit_numbers(number, count, base);
        }
        if let Some(needed) = needed {
            if let Some(value) = self.skip(element, needed, depth) {
                return Ok(value);
            }
        }
        if let TypePlan::Integer(ty) = element {
            let element_size = u64::from(ty.bits / 8);
            let endian = self.endian(ty.endian)?;
            let bytes = self.take(count * element_size)?;
            if ty.bits == 8 && !ty.signed {
                return self.builder.bytes(bytes);
            }
            // Unsigned 64-bit integers do not fit the iterator's type.
            if ty.bits < 64 || ty.signed {
                let values = bytes.chunks_exact(element_size as usize).map(|bytes| {
                    let raw = unsigned(bytes, endian);
                    if ty.signed {
                        sign_extend(raw, ty.bits)
                    } else {
                        raw as i64
                    }
                });
                return self.builder.integers(values);
            }
            self.position -= bytes.len();
        }
        // Schemes count themselves.
        let can_be_empty = needed.is_none()
            && min_bits(element, &self.program.schemes).is_none_or(|bits| bits == 0)
            && !matches!(element, TypePlan::Scheme(..));
        let mut list = self.builder.start_list();
        for index in 0..count as usize {
            self.arrays.index = index;
            self.arrays.follows = index > 0;
            let start = (self.position, self.used_bits);
            let value = self
                .value(element, base, depth)
                .map_err(|e| in_element(e, index))?;
            if can_be_empty && (self.position, self.used_bits) == start {
                self.count_empty().map_err(|e| in_element(e, index))?;
            }
            self.builder.element(&mut list, value)?;
        }
        (self.arrays.follows, self.arrays.count) = (false, count as usize);
        Ok(self.builder.finish_list(list))
    }

    /// A lower bound of the bits that each element of such an array takes here.
    fn min_bits_now(&self, number: &BitNumber, base: usize) -> Result<u64, B::Error> {
        let size = match number.size() {
            Some(SizePlan::Expression(e, _)) if e.uses_index() => 0,
            Some(size) => self.size(size, base)?,
            None => 0,
        };
        Ok(number.min_bits(size))
    }

    /// Checks that there can be this many elements. Returns the least bytes that they need,
    /// unless they can be empty or are counted in bits.
    fn check_count(
        &self,
        element: &TypePlan,
        count: u64,
        base: usize,
    ) -> Result<Option<u64>, B::Error> {
        let left = self.left();
        let element_bits = match element {
            // Without elements, nothing needs their size.
            TypePlan::Bits(number) if count > 0 => Some(self.min_bits_now(number, base)?),
            _ => min_bits(element, &self.program.schemes),
        };
        let element_size = match element_bits {
            Some(bits) => bits,
            None => min_size(element, &self.program.schemes),
        };
        let needed = count.saturating_mul(element_size);
        if element_size == 0 {
            let limit = self.limits.max_empty_elements;
            if count > limit {
                return self.fail(format!(
                    "{count} elements are more than the limit of {limit} for elements that can \
                     be empty"
                ));
            }
        } else if element_bits.is_some() {
            let left = left.saturating_mul(8) + u64::from(self.unread_bits());
            if needed > left {
                return self.fail(format!(
                    "{count} elements need at least {needed} bits, but only {left} are left"
                ));
            }
        } else if needed > left {
            return self.fail(format!(
                "{count} elements need at least {needed} bytes, but only {left} are left"
            ));
        }
        let in_bytes = element_size > 0 && element_bits.is_none();
        Ok(in_bytes.then_some(needed))
    }

    fn string(
        &mut self,
        encoding: Encoding,
        size: &SizePlan,
        base: usize,
    ) -> Result<B::Value, B::Error> {
        let start = self.position;
        if let (Some(value), Encoding::Utf8, SizePlan::Fixed(_) | SizePlan::Slot(..)) =
            (self.builder.skipped(), encoding, size)
        {
            let size = self.size(size, base)?;
            self.take(size)?;
            return Ok(value);
        }
        let bytes = self.string_bytes(encoding, size, base)?;
        if let Some(value) = self.builder.skipped() {
            return Ok(value);
        }
        self.text(text(bytes, encoding), start)
    }

    /// Builds the value for text that starts at `start`.
    fn text(&self, text: Text<'_>, start: usize) -> Result<B::Value, B::Error> {
        if let Some(value) = self.builder.skipped() {
            return Ok(value);
        }
        match text {
            Ok(text) => self.builder.string(&text),
            Err((position, what)) => {
                let error = CodecError::new(format!("the text is not valid {what}"));
                Err(error.at(start + position).into())
            }
        }
    }

    /// Passes over a string and returns its bytes, without zeros that are not part of it.
    fn string_bytes(
        &mut self,
        encoding: Encoding,
        size: &SizePlan,
        base: usize,
    ) -> Result<&'a [u8], B::Error> {
        let start = self.position;
        if let SizePlan::UntilZero = size {
            let rest = &self.data[start..self.region.end];
            let (units, unit_size) = if encoding == Encoding::Utf8 {
                (rest.iter().position(|&byte| byte == 0), 1)
            } else {
                let units = rest.as_chunks::<2>().0;
                (units.iter().position(|unit| *unit == [0, 0]), 2)
            };
            let Some(units) = units else {
                return self.fail("the zero at the end of the text is missing");
            };
            let size = units * unit_size;
            self.position += size + unit_size;
            return Ok(&rest[..size]);
        }
        let fixed = matches!(size, SizePlan::Fixed(_));
        let size = self.size(size, base)?;
        let mut bytes = self.take(size)?;
        if encoding != Encoding::Utf8 && bytes.len() % 2 != 0 {
            let message = format!("a UTF-16 string cannot take {size} bytes");
            return Err(CodecError::new(message).at(start).into());
        }
        if fixed && encoding == Encoding::Utf8 {
            while let [rest @ .., 0] = bytes {
                bytes = rest;
            }
        } else if fixed {
            while let [rest @ .., 0, 0] = bytes {
                bytes = rest;
            }
        }
        Ok(bytes)
    }
}

#[cfg_attr(kani, kani::requires(bytes.len() <= 8 && endian != Endian::Dynamic))]
#[cfg_attr(kani, kani::ensures(|value| bytes.len() == 8 || value >> (bytes.len() * 8) == 0))]
#[cfg_attr(kani, kani::ensures(|value| proofs::every(bytes.len(), |i| {
    let place = if endian == Endian::Big { bytes.len() - 1 - i } else { i };
    (value >> (place * 8)) as u8 == bytes[i]
})))]
pub(super) fn unsigned(bytes: &[u8], endian: Endian) -> u64 {
    let add = |value: u64, &byte: &u8| value << 8 | u64::from(byte);
    match endian {
        Endian::Dynamic => unreachable!("the caller looks up the byte order"),
        Endian::Big => bytes.iter().fold(0, add),
        Endian::Little => bytes.iter().rev().fold(0, add),
    }
}

/// Up to 64 bits from a bit position. They can be spread over nine bytes.
#[cfg_attr(kani, kani::requires(1 <= bits && bits <= 64))]
#[cfg_attr(kani, kani::requires(bytes.len() as u64 * 8 >= u64::from(bits) && position <= bytes.len() as u64 * 8 - u64::from(bits)))]
#[cfg_attr(kani, kani::ensures(|value| bits == 64 || value >> bits == 0))]
#[cfg_attr(kani, kani::ensures(|value| proofs::every(usize::from(bits), |i| {
    (value >> (usize::from(bits) - 1 - i)) & 1 == proofs::bit(bytes, position as usize + i)
})))]
pub(super) fn bits_at(bytes: &[u8], position: u64, bits: u8) -> u64 {
    let end = position + u64::from(bits);
    let bytes = &bytes[(position / 8) as usize..end.div_ceil(8) as usize];
    let after = (8 - end % 8) % 8;
    let mask = u64::MAX >> (64 - bits);
    if bytes.len() <= 8 {
        return unsigned(bytes, Endian::Big) >> after & mask;
    }
    let add = |value: u128, &byte: &u8| value << 8 | u128::from(byte);
    (bytes.iter().fold(0, add) >> after) as u64 & mask
}

/// Text, or the position of a problem and the name of the encoding.
type Text<'a> = Result<Cow<'a, str>, (usize, &'static str)>;

fn text(bytes: &[u8], encoding: Encoding) -> Text<'_> {
    if encoding == Encoding::Utf8 {
        return match std::str::from_utf8(bytes) {
            Ok(text) => Ok(Cow::Borrowed(text)),
            Err(e) => Err((e.valid_up_to(), "UTF-8")),
        };
    }
    let (units, _) = bytes.as_chunks();
    let units = units.iter().map(|&unit| match encoding {
        Encoding::Utf16Le => u16::from_le_bytes(unit),
        _ => u16::from_be_bytes(unit),
    });
    let text = char::decode_utf16(units).collect::<Result<String, _>>();
    text.map(Cow::Owned).map_err(|_| (0, "UTF-16"))
}

#[cfg_attr(kani, kani::requires(1 <= bits && bits <= 64 && (bits == 64 || raw >> bits == 0)))]
#[cfg_attr(kani, kani::ensures(|value| bits == 0 || bits > 64 || (*value as u64) << (64 - bits) == raw << (64 - bits)))]
#[cfg_attr(kani, kani::ensures(|value| bits == 0 || bits > 64 || *value >> (bits - 1) == if *value < 0 { -1 } else { 0 }))]
pub(super) fn sign_extend(raw: u64, bits: u8) -> i64 {
    let unused = 64 - u32::from(bits);
    (raw << unused) as i64 >> unused
}

#[cfg(kani)]
pub(super) mod proofs;
