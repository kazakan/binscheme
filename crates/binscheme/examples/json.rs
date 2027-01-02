//! Turns binary data into JSON, without building a `Value` in between.
//!
//! ```bash
//! cargo run -p binscheme --example json
//! ```

use binscheme::codec::{Builder, EnumId, NameId};
use binscheme::{parse_str, Codec, CodecError, Program};

/// Every value is a piece of JSON text.
struct Json<'a> {
    names: &'a [String],
    /// The paths of the members of each enum, such as `Kind.TEXT`.
    members: Vec<Vec<String>>,
}

impl<'a> Json<'a> {
    fn new(program: &'a Program) -> Self {
        let paths = |members: Vec<(String, i128)>| members.into_iter().map(|m| m.0).collect();
        Self {
            names: program.names(),
            members: program.enum_members().map(paths).collect(),
        }
    }
}

fn quote(text: &str) -> String {
    let mut json = String::from('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => json.extend(['\\', c]),
            '\0'..='\x1f' => json.push_str(&format!("\\u{:04x}", u32::from(c))),
            _ => json.push(c),
        }
    }
    json.push('"');
    json
}

fn array<T: ToString>(items: impl Iterator<Item = T>) -> String {
    let items: Vec<_> = items.map(|item| item.to_string()).collect();
    format!("[{}]", items.join(","))
}

impl Builder for Json<'_> {
    type Value = String;
    type Fields = Vec<String>;
    type List = Vec<String>;
    type Error = CodecError;

    fn integer(&self, value: i128) -> Result<String, CodecError> {
        Ok(value.to_string())
    }

    fn member(&self, definition: EnumId, member: usize) -> Result<String, CodecError> {
        Ok(quote(&self.members[definition][member]))
    }

    fn float(&self, value: f64) -> Result<String, CodecError> {
        if value.is_finite() {
            Ok(value.to_string())
        } else {
            Err(CodecError::new("JSON has no infinity and no NaN"))
        }
    }

    fn string(&self, value: &str) -> Result<String, CodecError> {
        Ok(quote(value))
    }

    fn bytes(&self, value: &[u8]) -> Result<String, CodecError> {
        Ok(array(value.iter()))
    }

    fn integers(&self, values: impl ExactSizeIterator<Item = i64>) -> Result<String, CodecError> {
        Ok(array(values))
    }

    fn start_fields(&self) -> Vec<String> {
        Vec::new()
    }

    fn field(
        &self,
        fields: &mut Vec<String>,
        name: NameId,
        value: String,
    ) -> Result<(), CodecError> {
        fields.push(format!("{}:{value}", quote(&self.names[name])));
        Ok(())
    }

    fn finish_fields(&self, fields: Vec<String>) -> String {
        format!("{{{}}}", fields.join(","))
    }

    fn start_list(&self) -> Vec<String> {
        Vec::new()
    }

    fn element(&self, list: &mut Vec<String>, value: String) -> Result<(), CodecError> {
        list.push(value);
        Ok(())
    }

    fn finish_list(&self, list: Vec<String>) -> String {
        array(list.iter())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema = parse_str(
        "enum Kind : uint8_be { TEXT = 1, DATA = 2 }
         scheme Point { float32 x; float32 y; }
         scheme Packet {
             Kind kind;
             uint8_be size;
             string_utf8<$size> name;
             Point position;
             array<uint16_be, 2> ids;
         }",
    )?;
    let codec = Codec::new(Program::new(&schema).into(), "Packet").expect("the scheme exists");
    let data = b"\x01\x02hi\x3f\x80\x00\x00\x3f\x00\x00\x00\x00\x07\x01\x00";

    let json = codec.decode_with(data, &Json::new(codec.program()))?;
    println!("{json}");
    assert_eq!(
        json,
        r#"{"kind":"Kind.TEXT","size":2,"name":"hi","position":{"x":1,"y":0.5},"ids":[7,256]}"#
    );
    Ok(())
}
