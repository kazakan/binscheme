//! Reading into and writing from the values of the model.

use std::borrow::Cow;

use super::{Builder, CodecError, EnumId, NameId, Program, Source};
use crate::model::{EnumMemberReference, Value};

pub struct Values<'a>(pub &'a Program);

pub fn fields(value: Value) -> Vec<(String, Value)> {
    match value {
        Value::Scheme(fields) => fields,
        _ => unreachable!("a codec reads a scheme"),
    }
}

impl Builder for Values<'_> {
    type Value = Value;
    type Fields = Vec<(String, Value)>;
    type List = Vec<Value>;
    type Error = CodecError;

    fn integer(&self, value: i128) -> Result<Value, CodecError> {
        Ok(Value::Integer(value))
    }

    fn member(&self, definition: EnumId, member: usize) -> Result<Value, CodecError> {
        let definition = &self.0.enums[definition];
        Ok(Value::EnumMember(EnumMemberReference {
            enum_name: definition.name.clone(),
            member: definition.members[member].0.clone(),
        }))
    }

    fn float(&self, value: f64) -> Result<Value, CodecError> {
        Ok(Value::Float(value))
    }

    fn string(&self, value: &str) -> Result<Value, CodecError> {
        Ok(Value::String(value.to_string()))
    }

    fn bytes(&self, value: &[u8]) -> Result<Value, CodecError> {
        Ok(Value::Bytes(value.to_vec()))
    }

    fn integers(&self, values: impl ExactSizeIterator<Item = i64>) -> Result<Value, CodecError> {
        let values = values.map(|v| Value::Integer(i128::from(v)));
        Ok(Value::Array(values.collect()))
    }

    fn start_fields(&self) -> Self::Fields {
        Vec::new()
    }

    fn field(
        &self,
        fields: &mut Self::Fields,
        name: NameId,
        value: Value,
    ) -> Result<(), CodecError> {
        fields.push((self.0.names()[name].clone(), value));
        Ok(())
    }

    fn finish_fields(&self, fields: Self::Fields) -> Value {
        Value::Scheme(fields)
    }

    fn start_list(&self) -> Vec<Value> {
        Vec::new()
    }

    fn element(&self, list: &mut Vec<Value>, value: Value) -> Result<(), CodecError> {
        list.push(value);
        Ok(())
    }

    fn finish_list(&self, list: Vec<Value>) -> Value {
        Value::Array(list)
    }
}

/// A value to write: the fields of the outermost scheme, or any value inside it.
#[derive(Clone, Copy)]
pub enum Given<'a> {
    Fields(&'a [(String, Value)]),
    Value(&'a Value),
}

fn expected<T>(what: &str) -> Result<T, CodecError> {
    Err(CodecError::new(format!("expected {what}")))
}

impl<'a> Given<'a> {
    fn fields(self) -> Result<&'a [(String, Value)], CodecError> {
        match self {
            Given::Fields(fields) => Ok(fields),
            Given::Value(Value::Scheme(fields)) => Ok(fields),
            Given::Value(_) => expected("the fields of a scheme"),
        }
    }
}

/// The source of `Given` borrows from the values, so it has its own lifetime.
impl<'a> Source for Values<'a> {
    type Value = Given<'a>;
    type Error = CodecError;

    fn field_count(&self, value: &Given<'a>) -> Result<usize, CodecError> {
        value.fields().map(<[_]>::len)
    }

    fn field(&self, value: &Given<'a>, name: NameId) -> Result<Option<Given<'a>>, CodecError> {
        let name = &self.0.names()[name];
        let mut fields = value.fields()?.iter();
        Ok(fields
            .find(|(n, _)| n == name)
            .map(|(_, v)| Given::Value(v)))
    }

    fn unknown_field(
        &self,
        value: &Given<'a>,
        known: &dyn Fn(&str) -> bool,
    ) -> Result<Option<String>, CodecError> {
        let mut fields = value.fields()?.iter();
        Ok(fields.find(|(n, _)| !known(n)).map(|(n, _)| n.clone()))
    }

    fn integer(&self, value: &Given<'a>) -> Result<i128, CodecError> {
        match value {
            Given::Value(Value::Integer(value)) => Ok(*value),
            _ => expected("an integer"),
        }
    }

    fn enumeration(&self, value: &Given<'a>, definition: EnumId) -> Result<i128, CodecError> {
        let definition = &self.0.enums[definition];
        match value {
            Given::Value(Value::Integer(value)) => return Ok(*value),
            Given::Value(Value::EnumMember(member)) if member.enum_name == definition.name => {
                let mut members = definition.members.iter();
                if let Some((_, value)) = members.find(|(name, _)| *name == member.member) {
                    return Ok(*value);
                }
            }
            _ => {}
        }
        expected(&format!(
            "an integer or a member of enum `{}`",
            definition.name
        ))
    }

    fn float(&self, value: &Given<'a>) -> Result<f64, CodecError> {
        match value {
            Given::Value(Value::Float(value)) => Ok(*value),
            Given::Value(Value::Integer(value)) => Ok(*value as f64),
            _ => expected("a number"),
        }
    }

    fn string<'v>(&self, value: &'v Given<'a>) -> Result<Cow<'v, str>, CodecError> {
        match value {
            Given::Value(Value::String(text)) => Ok(Cow::Borrowed(text)),
            _ => expected("a string"),
        }
    }

    fn bytes<'v>(&self, value: &'v Given<'a>) -> Option<Cow<'v, [u8]>> {
        match value {
            Given::Value(Value::Bytes(bytes)) => Some(Cow::Borrowed(bytes)),
            _ => None,
        }
    }

    fn list(&self, value: &Given<'a>) -> Result<Vec<Given<'a>>, CodecError> {
        match value {
            Given::Value(Value::Array(items)) => Ok(items.iter().map(Given::Value).collect()),
            _ => expected("a list"),
        }
    }

    fn list_len(&self, value: &Given<'a>) -> Result<usize, CodecError> {
        match value {
            Given::Value(Value::Array(items)) => Ok(items.len()),
            _ => expected("a list"),
        }
    }
}
