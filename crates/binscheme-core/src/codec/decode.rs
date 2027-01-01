use super::plan::{active, min_size, EnumId, FieldPlan, NameId, Node, Program, SizePlan, TypePlan};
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
    /// An array of wider or signed integers.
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
}

pub fn run<B: Builder>(
    program: &Program,
    root: usize,
    limits: Limits,
    data: &[u8],
    builder: &B,
) -> Result<(B::Value, usize), B::Error> {
    let mut decoder = Decoder {
        program,
        limits,
        stack: StackGuard::new(),
        data,
        builder,
        position: 0,
        bits: 0,
        slots: Vec::new(),
    };
    let value = decoder.scheme(root, 1)?;
    Ok((value, decoder.position))
}

struct Decoder<'a, B> {
    program: &'a Program,
    limits: Limits,
    stack: StackGuard,
    data: &'a [u8],
    builder: &'a B,
    position: usize,
    /// The byte that the current run of bit fields is in.
    bits: u8,
    /// The slots of the schemes that are being read, the innermost last.
    slots: Vec<i128>,
}

impl<'a, B: Builder> Decoder<'a, B> {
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

    /// Leaves the slots of the scheme for the caller, who must remove them.
    fn scheme(&mut self, id: usize, depth: usize) -> Result<B::Value, B::Error> {
        if depth > self.limits.max_depth {
            let limit = self.limits.max_depth;
            return self.fail(format!("schemes are nested more than {limit} levels deep"));
        }
        self.stack.check().map_err(|e| e.at(self.position))?;
        let plan = &self.program.schemes[id];
        let base = self.slots.len();
        self.slots.resize(base + plan.slots, 0);
        let mut fields = self.builder.start_fields();
        self.body(&plan.body, base, depth, &mut fields)?;
        Ok(self.builder.finish_fields(fields))
    }

    fn body(
        &mut self,
        body: &'a [Node],
        base: usize,
        depth: usize,
        fields: &mut B::Fields,
    ) -> Result<(), B::Error> {
        for node in body {
            match node {
                Node::Field(field) => {
                    let value = self
                        .field(field, base, depth)
                        .map_err(|e| in_field(e, &self.program.names()[field.name]))?;
                    self.builder.field(fields, field.name, value)?;
                }
                Node::Conditional(branches) => {
                    let body = active(branches, &self.slots[base..]);
                    self.body(body, base, depth, fields)?;
                }
            }
        }
        Ok(())
    }

    fn field(
        &mut self,
        field: &'a FieldPlan,
        base: usize,
        depth: usize,
    ) -> Result<B::Value, B::Error> {
        let value = match &field.ty {
            TypePlan::Integer(ty) | TypePlan::Enum(_, ty) => self.integer(*ty)?,
            TypePlan::Bit(bit) => {
                if bit.first {
                    self.bits = self.take(1)?[0];
                }
                i128::from(self.bits >> bit.shift & ((1 << bit.bits) - 1))
            }
            TypePlan::Scheme(id) => {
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
            TypePlan::Bit(_) => unreachable!("bit fields are only read as fields"),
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
        let left = (self.data.len() - self.position) as u64;
        let element_size = min_size(element, &self.program.schemes);
        if element_size == 0 {
            let limit = self.limits.max_empty_elements;
            if count > limit {
                return self.fail(format!(
                    "{count} elements are more than the limit of {limit} for elements that can \
                     be empty"
                ));
            }
        } else if count.saturating_mul(element_size) > left {
            return self.fail(format!(
                "{count} elements need at least {} bytes, but only {left} are left",
                count.saturating_mul(element_size)
            ));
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
        if encoding == Encoding::Utf8 {
            while let (true, [rest @ .., 0]) = (fixed, bytes) {
                bytes = rest;
            }
            return match std::str::from_utf8(bytes) {
                Ok(text) => self.builder.string(text),
                Err(e) => Err(invalid("UTF-8").at(start + e.valid_up_to()).into()),
            };
        }
        if bytes.len() % 2 != 0 {
            let message = format!("a UTF-16 string cannot take {size} bytes");
            return Err(CodecError::new(message).at(start).into());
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

fn sign_extend(raw: u64, bits: u8) -> i64 {
    let unused = 64 - u32::from(bits);
    (raw << unused) as i64 >> unused
}
