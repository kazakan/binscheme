//! Python binding of `binscheme`.
//!
//! The model classes are the dataclasses in `binscheme_parser.data_structures`; this
//! module only builds them from the Rust model. Codecs work on Python objects directly.

mod codec;

use std::path::PathBuf;

use binscheme::model::*;
use binscheme::{Error, ErrorKind, SchemaCollection};
use pyo3::exceptions::PyOSError;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList};

type Object<'py> = Bound<'py, PyAny>;

#[pymodule]
mod _core {
    use super::*;

    #[pymodule_export]
    use super::codec::{PyCodec, PySchema, PyView};

    /// Loads a schema file and everything it imports.
    #[pyfunction]
    fn load(py: Python<'_>, path: PathBuf) -> PyResult<Object<'_>> {
        convert(py, py.detach(|| binscheme::load(path)))
    }

    /// Parses a schema from a string.
    #[pyfunction]
    fn loads<'py>(py: Python<'py>, text: &str) -> PyResult<Object<'py>> {
        convert(py, py.detach(|| binscheme::parse_str(text)))
    }
}

fn convert(py: Python<'_>, result: Result<SchemaCollection, Error>) -> PyResult<Object<'_>> {
    match result {
        Ok(schema) => Builder {
            classes: py.import("binscheme_parser.data_structures")?,
        }
        .schema(schema),
        Err(error) => Err(exception(py, &error)?),
    }
}

fn exception(py: Python<'_>, error: &Error) -> PyResult<PyErr> {
    // Without a position, the file that the caller named could not be read.
    if error.kind() == ErrorKind::Io && error.line().is_none() {
        return Ok(match error.io_kind() {
            Some(kind) => std::io::Error::new(kind, error.message()).into(),
            None => PyOSError::new_err(error.message().to_string()),
        });
    }
    let file = error.file().map(|f| f.display().to_string());
    let arguments = (error.message(), file, error.line(), error.column());
    let class = py
        .import("binscheme_parser.errors")?
        .getattr("SchemaError")?;
    Ok(PyErr::from_value(class.call1(arguments)?))
}

struct Builder<'py> {
    classes: Bound<'py, PyModule>,
}

impl<'py> Builder<'py> {
    fn py(&self) -> Python<'py> {
        self.classes.py()
    }

    fn build(
        &self,
        class: &str,
        arguments: impl pyo3::call::PyCallArgs<'py>,
    ) -> PyResult<Object<'py>> {
        self.classes.getattr(class)?.call1(arguments)
    }

    fn map<T: Named>(
        &self,
        items: &NamedMap<T>,
        convert: impl Fn(&T) -> PyResult<Object<'py>>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let map = PyDict::new(self.py());
        for item in items {
            map.set_item(item.name(), convert(item)?)?;
        }
        Ok(map)
    }

    fn list<T>(
        &self,
        items: &[T],
        convert: impl Fn(&T) -> PyResult<Object<'py>>,
    ) -> PyResult<Bound<'py, PyList>> {
        let items = items.iter().map(convert).collect::<PyResult<Vec<_>>>()?;
        PyList::new(self.py(), items)
    }

    fn schema(&self, schema: SchemaCollection) -> PyResult<Object<'py>> {
        let schemes = self.map(&schema.schemes, |s| {
            self.build(
                "Scheme",
                (&s.name, self.body(&s.body)?, &s.parameters, s.packed),
            )
        })?;
        let enums = self.map(&schema.enums, |e| {
            let values = self.map(&e.values, |m| self.integer(m.value))?;
            self.build("Enum", (&e.name, self.base_type(e.base_type)?, values))
        })?;
        let instances = self.map(&schema.instances, |i| {
            self.build(
                "Instance",
                (&i.name, &i.scheme_name, self.values(&i.values)?),
            )
        })?;
        let core = codec::PySchema::new(schema);
        self.build("SchemaCollection", (schemes, enums, instances, core))
    }

    fn body(&self, body: &Body) -> PyResult<Bound<'py, PyList>> {
        self.list(&body.items, |item| match item {
            Item::Field(field) => {
                let default = field.default.as_ref().map(|v| self.value(v)).transpose()?;
                let offset = field.offset.as_ref().map(|o| self.operand(o)).transpose()?;
                let ty = self.field_type(&field.ty)?;
                self.build("Field", (&field.name, ty, default, field.constant, offset))
            }
            Item::Variable(variable) => {
                let value = self.operand(&variable.value)?;
                self.build("Variable", (&variable.name, value))
            }
            Item::Endian(endian) => self.build("EndianStatement", (endian_name(*endian),)),
            Item::Conditional(conditional) => {
                let branches = self.list(&conditional.branches, |branch| {
                    let condition = branch.condition.as_ref();
                    let condition = condition.map(|c| self.expression(c)).transpose()?;
                    self.build("ConditionalBlock", (condition, self.body(&branch.body)?))
                })?;
                self.build("Conditional", (branches,))
            }
        })
    }

    fn expression(&self, e: &Expression) -> PyResult<Object<'py>> {
        let (left, right) = (self.operand(&e.left)?, self.operand(&e.right)?);
        self.build("Expression", (left, e.op.as_str(), right))
    }

    fn operand(&self, operand: &Operand) -> PyResult<Object<'py>> {
        match operand {
            Operand::Expression(e) => self.expression(e),
            Operand::Field(field) => self.build("FieldReference", (field.path(),)),
            Operand::Element(element) => self.element(element),
            Operand::Function(function) => self.build("FunctionCall", (function.as_str(),)),
            Operand::Count(array) => self.count(array),
            Operand::Previous(previous) => {
                let field = self.build("FieldReference", (previous.field.path(),))?;
                let arguments = PyList::new(self.py(), [field, self.operand(&previous.first)?])?;
                self.build("FunctionCall", ("previous", arguments))
            }
            Operand::Number(number) => {
                let text = self.build("FieldReference", (number.text.path(),))?;
                let arguments = (text, number.base).into_pyobject(self.py())?;
                self.build("FunctionCall", ("number", arguments.to_list()))
            }
            Operand::Choice(choice) => {
                let parts = [&choice.condition, &choice.then, &choice.otherwise];
                let [condition, then, otherwise] = parts.map(|part| self.operand(part));
                self.build("Choice", (condition?, then?, otherwise?))
            }
            Operand::EnumMember(member) => self.build("EnumMemberReference", (member.path(),)),
            Operand::Integer(value) => self.integer(*value),
        }
    }

    fn count(&self, array: &FieldReference) -> PyResult<Object<'py>> {
        let array = self.build("FieldReference", (array.path(),))?;
        self.build("FunctionCall", ("count", PyList::new(self.py(), [array])?))
    }

    fn element(&self, element: &ElementReference) -> PyResult<Object<'py>> {
        let member = element.member.as_ref().map(FieldReference::path);
        let index = self.operand(&element.index)?;
        self.build("ElementReference", (element.array.path(), index, member))
    }

    fn field_type(&self, ty: &Type) -> PyResult<Object<'py>> {
        match ty {
            Type::Integer(ty) => self.base_type(BaseType::Integer(*ty)),
            Type::Varint(ty) => self.base_type(BaseType::Varint(*ty)),
            Type::Float { bits, endian } => self.build("FloatType", (*bits, endian_name(*endian))),
            Type::Bit { bits } => self.build("BitType", (*bits,)),
            Type::SizedBit { signed, size } => {
                self.build("SizedBitType", (*signed, self.size(size)?))
            }
            Type::Unary => self.build("UnaryType", ()),
            Type::Rice { size } => self.build("RiceType", (self.size(size)?,)),
            Type::Scheme { name, arguments } => {
                let arguments = self.list(arguments, |a| self.operand(a))?;
                self.build("SchemeType", (name, arguments))
            }
            Type::Enum(name) => self.build("EnumType", (name,)),
            Type::Array { element, size } => {
                self.build("ArrayType", (self.field_type(element)?, self.size(size)?))
            }
            Type::Sized { inner, size } => {
                self.build("SizedType", (self.field_type(inner)?, self.size(size)?))
            }
            Type::String { encoding, size } => {
                let encoding = match encoding {
                    Encoding::Utf8 => "string_utf8",
                    Encoding::Utf16Le => "string_utf16_le",
                    Encoding::Utf16Be => "string_utf16_be",
                };
                self.build("StringType", (encoding, self.size(size)?))
            }
        }
    }

    fn base_type(&self, ty: BaseType) -> PyResult<Object<'py>> {
        match ty {
            BaseType::Integer(ty) => {
                self.build("IntegerType", (ty.bits, ty.signed, endian_name(ty.endian)))
            }
            BaseType::Varint(ty) => {
                let encoding = match ty.encoding {
                    VarintEncoding::Leb128 => "leb128",
                    VarintEncoding::ZigZag => "zigzag",
                    VarintEncoding::Vlq => "vlq",
                    VarintEncoding::Sqlite => "sqlite",
                };
                self.build("VarintType", (ty.bits, ty.signed, encoding))
            }
        }
    }

    fn size(&self, size: &Size) -> PyResult<Object<'py>> {
        match size {
            Size::Fixed(size) => self.integer(i128::from(*size)),
            Size::Field(field) => self.build("FieldReference", (field.path(),)),
            Size::Element(element) => self.element(element),
            Size::Function(function) => self.build("FunctionCall", (function.as_str(),)),
            Size::Count(array) => self.count(array),
            Size::Expression(e) => self.expression(e),
            Size::Rest => self.build("Rest", ()),
            Size::Until(condition) => self.build("Until", (self.expression(condition)?,)),
            Size::UntilZero => self.build("UntilZero", ()),
        }
    }

    fn values(&self, values: &[(String, Value)]) -> PyResult<Bound<'py, PyDict>> {
        let map = PyDict::new(self.py());
        for (name, value) in values {
            map.set_item(name, self.value(value)?)?;
        }
        Ok(map)
    }

    fn value(&self, value: &Value) -> PyResult<Object<'py>> {
        match value {
            Value::Integer(value) => self.integer(*value),
            Value::Float(value) => Ok(value.into_pyobject(self.py())?.into_any()),
            Value::String(value) => Ok(value.into_pyobject(self.py())?.into_any()),
            Value::EnumMember(member) => self.build("EnumMemberReference", (member.path(),)),
            Value::Bytes(bytes) => Ok(PyBytes::new(self.py(), bytes).into_any()),
            Value::Array(items) => Ok(self.list(items, |item| self.value(item))?.into_any()),
            Value::Scheme(values) => Ok(self.values(values)?.into_any()),
        }
    }

    fn integer(&self, value: i128) -> PyResult<Object<'py>> {
        Ok(value.into_pyobject(self.py())?.into_any())
    }
}

fn endian_name(endian: Endian) -> &'static str {
    match endian {
        Endian::Big => "be",
        Endian::Little => "le",
        Endian::Dynamic => "dyn",
    }
}
