use super::plan::{
    active, fixed_levels, min_bits, min_size, EnumId, FieldPlan, NameId, Node, Program, SizePlan,
    TypePlan,
};
use super::{in_element, in_field, CodecError, Failure, Limits, StackGuard};
use crate::model::{Encoding, Endian, IntegerType};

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

pub(super) struct Decoder<'a, B> {
    program: &'a Program,
    limits: Limits,
    stack: StackGuard,
    data: &'a [u8],
    builder: &'a B,
    pub position: usize,
    /// How many bits of the byte before `position` the current run of bits has used. 0
    /// when the run goes on with a new byte.
    pub used_bits: u8,
    /// The slots of the schemes that are being read, the innermost last.
    pub slots: Vec<i128>,
}

impl<'a, B: Builder> Decoder<'a, B> {
    pub fn new(program: &'a Program, limits: Limits, data: &'a [u8], builder: &'a B) -> Self {
        Self {
            program,
            limits,
            stack: StackGuard::new(),
            data,
            builder,
            position: 0,
            used_bits: 0,
            slots: Vec::new(),
        }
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
            position: self.position,
            used_bits: self.used_bits,
            slots: std::mem::take(&mut self.slots),
        };
        let result = decoder.field(field, base, depth);
        self.position = decoder.position;
        self.used_bits = decoder.used_bits;
        self.slots = decoder.slots;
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

    fn take(&mut self, size: u64) -> Result<&'a [u8], B::Error> {
        let rest = &self.data[self.position..];
        if size > rest.len() as u64 {
            let message = format!("needs {size} bytes, but only {} are left", rest.len());
            return self.fail(message);
        }
        let size = size as usize;
        self.position += size;
        Ok(&rest[..size])
    }

    /// The bits that are left in the last byte of the current run.
    fn unread_bits(&self) -> u8 {
        (8 - self.used_bits) % 8
    }

    /// Continues the current run of bits. Returns the bytes that hold them and the
    /// position of the first bit.
    fn take_bits(&mut self, bits: u128) -> Result<(&'a [u8], u8), B::Error> {
        let start = self.used_bits;
        let first = self.position - usize::from(start > 0);
        let new = bits.saturating_sub(u128::from(self.unread_bits()));
        // At most 7/8 of a 64-bit count, rounded up.
        self.take(new.div_ceil(8) as u64)?;
        self.used_bits = ((u128::from(start) + bits) % 8) as u8;
        Ok((&self.data[first..self.position], start))
    }

    /// Leaves the slots of the scheme for the caller, who must remove them.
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
        let base = self.slots.len();
        self.slots.resize(base + plan.slots, 0);
        self.body(&plan.body, base, visit)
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
                    visit(self, field, base)
                        .map_err(|e| in_field(e, &self.program.names()[field.name]))?;
                }
                Node::Conditional(branches) => {
                    let body = active(branches, &self.slots[base..]);
                    self.body(body, base, visit)?;
                }
            }
        }
        Ok(())
    }

    /// Passes over `size` bytes of values of a type, if the builder does not need them
    /// and reading them could not fail.
    fn skip(&mut self, ty: &TypePlan, size: u64, depth: usize) -> Option<B::Value> {
        let value = self.builder.skipped()?;
        let levels = fixed_levels(ty, &self.program.schemes)?;
        let left = (self.data.len() - self.position) as u64;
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
        let value = match &field.ty {
            TypePlan::Integer(ty) | TypePlan::Enum(_, ty) => self.integer(*ty)?,
            TypePlan::Bit(bits) => {
                let (bytes, start) = self.take_bits(u128::from(*bits))?;
                i128::from(bits_at(bytes, u64::from(start), *bits))
            }
            TypePlan::Scheme(id) if !field.exports.is_empty() => {
                let inner = self.slots.len();
                let value = self.scheme(*id, depth + 1)?;
                for &(from, to) in &field.exports {
                    self.slots[base + to] = self.slots[inner + from];
                }
                self.slots.truncate(inner);
                return Ok(value);
            }
            ty => return self.value(ty, base, depth),
        };
        if let Some(slot) = field.slot {
            self.slots[base + slot] = value;
        }
        match &field.ty {
            TypePlan::Enum(id, _) => self.enumeration(*id, value),
            _ => self.builder.integer(value),
        }
    }

    fn value(&mut self, ty: &'a TypePlan, base: usize, depth: usize) -> Result<B::Value, B::Error> {
        match ty {
            TypePlan::Integer(ty) => {
                let value = self.integer(*ty)?;
                self.builder.integer(value)
            }
            TypePlan::Enum(id, ty) => {
                let value = self.integer(*ty)?;
                self.enumeration(*id, value)
            }
            TypePlan::Bit(_) => unreachable!("arrays read their bits themselves"),
            TypePlan::Float { bits, endian } => {
                let bytes = self.take(u64::from(bits / 8))?;
                let raw = unsigned(bytes, *endian);
                self.builder.float(if *bits == 32 {
                    f64::from(f32::from_bits(raw as u32))
                } else {
                    f64::from_bits(raw)
                })
            }
            TypePlan::Scheme(id) => {
                let size = self.program.schemes[*id].min_size;
                if let Some(value) = self.skip(ty, size, depth) {
                    return Ok(value);
                }
                let inner = self.slots.len();
                let value = self.scheme(*id, depth + 1)?;
                self.slots.truncate(inner);
                Ok(value)
            }
            TypePlan::Array { element, size } => {
                let count = self.size(size, base)?;
                self.array(element, count, base, depth)
            }
            TypePlan::String { encoding, size } => {
                let fixed = matches!(size, SizePlan::Fixed(_));
                let size = self.size(size, base)?;
                self.string(*encoding, size, fixed)
            }
        }
    }

    fn integer(&mut self, ty: IntegerType) -> Result<i128, B::Error> {
        let bytes = self.take(u64::from(ty.bits / 8))?;
        let raw = unsigned(bytes, ty.endian);
        Ok(if ty.signed {
            i128::from(sign_extend(raw, ty.bits))
        } else {
            i128::from(raw)
        })
    }

    fn enumeration(&self, id: EnumId, value: i128) -> Result<B::Value, B::Error> {
        match self.program.enums[id].by_value.get(&value) {
            Some(&member) => self.builder.member(id, member),
            None => self.builder.integer(value),
        }
    }

    fn size(&self, size: &SizePlan, base: usize) -> Result<u64, B::Error> {
        match size {
            SizePlan::Fixed(size) => Ok(*size),
            SizePlan::Slot(slot, path) => {
                let size = self.slots[base + slot];
                match u64::try_from(size) {
                    Ok(size) => Ok(size),
                    Err(_) => self.fail(format!("the size `{path}` is negative ({size})")),
                }
            }
        }
    }

    fn array(
        &mut self,
        element: &'a TypePlan,
        count: u64,
        base: usize,
        depth: usize,
    ) -> Result<B::Value, B::Error> {
        if let TypePlan::Bit(bits) = element {
            let (bytes, start) = self.take_bits(u128::from(count) * u128::from(*bits))?;
            let values = (0..count as usize).map(|index| {
                let position = u64::from(start) + index as u64 * u64::from(*bits);
                i64::from(bits_at(bytes, position, *bits))
            });
            return self.builder.integers(values);
        }
        let left = (self.data.len() - self.position) as u64;
        let element_bits = min_bits(element);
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
        if element_size > 0 && element_bits.is_none() {
            if let Some(value) = self.skip(element, needed, depth) {
                return Ok(value);
            }
        }
        if let TypePlan::Integer(ty) = element {
            let bytes = self.take(count * element_size)?;
            if ty.bits == 8 && !ty.signed {
                return self.builder.bytes(bytes);
            }
            // Unsigned 64-bit integers do not fit the iterator's type.
            if ty.bits < 64 || ty.signed {
                let values = bytes.chunks_exact(element_size as usize).map(|bytes| {
                    let raw = unsigned(bytes, ty.endian);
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
        let mut list = self.builder.start_list();
        for index in 0..count as usize {
            let value = self
                .value(element, base, depth)
                .map_err(|e| in_element(e, index))?;
            self.builder.element(&mut list, value)?;
        }
        Ok(self.builder.finish_list(list))
    }

    fn string(&mut self, encoding: Encoding, size: u64, fixed: bool) -> Result<B::Value, B::Error> {
        let start = self.position;
        let invalid = |what: &str| CodecError::new(format!("the text is not valid {what}"));
        let mut bytes = self.take(size)?;
        if encoding != Encoding::Utf8 && bytes.len() % 2 != 0 {
            let message = format!("a UTF-16 string cannot take {size} bytes");
            return Err(CodecError::new(message).at(start).into());
        }
        if let Some(value) = self.builder.skipped() {
            return Ok(value);
        }
        if encoding == Encoding::Utf8 {
            while let (true, [rest @ .., 0]) = (fixed, bytes) {
                bytes = rest;
            }
            return match std::str::from_utf8(bytes) {
                Ok(text) => self.builder.string(text),
                Err(e) => Err(invalid("UTF-8").at(start + e.valid_up_to()).into()),
            };
        }
        while let (true, [rest @ .., 0, 0]) = (fixed, bytes) {
            bytes = rest;
        }
        let (units, _) = bytes.as_chunks();
        let units = units.iter().map(|&unit| match encoding {
            Encoding::Utf16Le => u16::from_le_bytes(unit),
            _ => u16::from_be_bytes(unit),
        });
        match char::decode_utf16(units).collect::<Result<String, _>>() {
            Ok(text) => self.builder.string(&text),
            Err(_) => Err(invalid("UTF-16").at(start).into()),
        }
    }
}

fn unsigned(bytes: &[u8], endian: Endian) -> u64 {
    let add = |value: u64, &byte: &u8| value << 8 | u64::from(byte);
    match endian {
        Endian::Big => bytes.iter().fold(0, add),
        Endian::Little => bytes.iter().rev().fold(0, add),
    }
}

/// Up to 7 bits from a bit position. They can be spread over two bytes.
fn bits_at(bytes: &[u8], position: u64, bits: u8) -> u8 {
    let byte = (position / 8) as usize;
    let next = bytes.get(byte + 1).copied().unwrap_or(0);
    let pair = u16::from_be_bytes([bytes[byte], next]);
    let after = 16 - (position % 8) as u8 - bits;
    (pair >> after) as u8 & ((1 << bits) - 1)
}

fn sign_extend(raw: u64, bits: u8) -> i64 {
    let unused = 64 - u32::from(bits);
    (raw << unused) as i64 >> unused
}
