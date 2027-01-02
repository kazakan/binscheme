//! Codecs that read into and write from Python objects.

use std::borrow::Cow;
use std::sync::Arc;

use binscheme::codec::{each, Builder, EnumId, Failure, NameId, Source, View};
use binscheme::{Codec, CodecError, Limits, Program, SchemaCollection};
use pyo3::exceptions::{PyBlockingIOError, PyKeyError, PyOSError, PyTypeError, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::pybacked::{PyBackedBytes, PyBackedStr};
use pyo3::sync::PyOnceLock;
use pyo3::types::{
    PyByteArray, PyBytes, PyDict, PyFloat, PyInt, PyIterator, PyList, PyMemoryView, PyString,
    PyTuple,
};

use crate::Object;

/// The Rust side of a `SchemaCollection`.
#[pyclass(frozen, name = "Schema", module = "binscheme_parser._core")]
pub struct PySchema {
    schema: SchemaCollection,
    /// Compiled when the first codec is made.
    compiled: PyOnceLock<Arc<Compiled>>,
}

/// A program and the Python objects that its codecs use again and again.
struct Compiled {
    program: Arc<Program>,
    names: Vec<Py<PyString>>,
    /// For each enum, the path and the `EnumValue` of its members.
    enums: Vec<Vec<(String, i128, Py<PyAny>)>>,
}

impl PySchema {
    pub fn new(schema: SchemaCollection) -> Self {
        Self {
            schema,
            compiled: PyOnceLock::new(),
        }
    }

    fn compile(&self, py: Python<'_>) -> PyResult<Arc<Compiled>> {
        let program = Program::new(&self.schema);
        let class = py
            .import("binscheme_parser.enum_value")?
            .getattr("EnumValue")?;
        let names = program.names().iter();
        let names = names.map(|name| PyString::intern(py, name).unbind());
        let enums = program.enum_members().map(|members| {
            let members = members.into_iter().map(|(path, value)| {
                let object = class.call1((value, &path))?.unbind();
                Ok((path, value, object))
            });
            members.collect::<PyResult<Vec<_>>>()
        });
        Ok(Arc::new(Compiled {
            names: names.collect(),
            enums: enums.collect::<PyResult<_>>()?,
            program: Arc::new(program),
        }))
    }
}

#[pymethods]
impl PySchema {
    #[allow(clippy::too_many_arguments)]
    fn codec(
        &self,
        py: Python<'_>,
        scheme: &str,
        max_depth: usize,
        max_empty_elements: u64,
        max_overlap: u64,
        max_gap_bytes: u64,
        parameters: Vec<(PyBackedStr, i128)>,
    ) -> PyResult<PyCodec> {
        let compiled = self.compiled.get_or_try_init(py, || self.compile(py))?;
        let Some(codec) = Codec::new(compiled.program.clone(), scheme) else {
            return Err(PyKeyError::new_err(scheme.to_string()));
        };
        let codec = codec.with_limits(Limits {
            max_depth,
            max_empty_elements,
            max_overlap,
            max_gap_bytes,
        });
        let codec = codec.with_parameters(&parameters);
        let codec = codec.map_err(|e| PyValueError::new_err(e.to_string()))?;
        let missing = codec.missing_parameters();
        if !missing.is_empty() {
            let message = format!("scheme `{scheme}` needs parameters: {}", missing.join(", "));
            return Err(PyValueError::new_err(message));
        }
        Ok(PyCodec {
            codec,
            compiled: compiled.clone(),
        })
    }
}

/// Reads and writes the binary form of one scheme.
#[pyclass(frozen, name = "Codec", module = "binscheme_parser._core")]
pub struct PyCodec {
    codec: Codec,
    compiled: Arc<Compiled>,
}

#[pymethods]
impl PyCodec {
    /// Reads a value that takes up all of data.
    fn decode<'py>(&self, py: Python<'py>, data: Data) -> PyResult<Object<'py>> {
        let objects = self.objects(py);
        let value = self.codec.decode_with(&data.0, &objects);
        value.map_err(|e| e.into_exception(py))
    }

    /// Reads a value that starts at offset. Returns it and the offset after it.
    #[pyo3(signature = (data, offset = 0))]
    fn decode_prefix<'py>(
        &self,
        py: Python<'py>,
        data: Data,
        offset: usize,
    ) -> PyResult<(Object<'py>, usize)> {
        let Some(rest) = data.0.get(offset..) else {
            let message = format!("offset {offset} is after the end of the data");
            return Err(PyValueError::new_err(message));
        };
        let result = self.codec.decode_prefix_with(rest, &self.objects(py));
        let (value, size) = result.map_err(|e| e.moved(offset).into_exception(py))?;
        Ok((value, offset + size))
    }

    /// Reads values that follow each other until data ends. Returns a list.
    fn decode_many<'py>(&self, py: Python<'py>, data: Data) -> PyResult<Bound<'py, PyList>> {
        let values = self.codec.decode_many_with(&data.0, &self.objects(py));
        PyList::new(py, values.map_err(|e| e.into_exception(py))?)
    }

    /// Reads some fields of values that follow each other until data ends. Returns a dict
    /// with a list for each field, which has None where a value does not have the field.
    fn decode_columns<'py>(
        &self,
        py: Python<'py>,
        data: Data,
        fields: Vec<PyBackedStr>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let columns = self
            .codec
            .decode_columns_with(&data.0, &fields, &self.objects(py))
            .map_err(|e| e.into_exception(py))?;
        let result = PyDict::new(py);
        for (name, column) in fields.iter().zip(columns) {
            result.set_item(name, PyList::new(py, column)?)?;
        }
        Ok(result)
    }

    /// Finds the fields of a value that takes up all of data, and reads each one only
    /// when it is asked for.
    fn view(&self, py: Python<'_>, data: Data) -> PyResult<PyView> {
        let view = self.codec.view(data.0);
        Ok(PyView {
            view: view.map_err(|e| Problem::from(e).into_exception(py))?,
            compiled: self.compiled.clone(),
        })
    }

    /// Writes a dict with the fields of the scheme. Integers that are left out get
    /// their default value, and sizes are computed.
    fn encode<'py>(&self, value: Object<'py>) -> PyResult<Bound<'py, PyBytes>> {
        let py = value.py();
        let bytes = self.codec.encode_with(&value, &self.objects(py));
        let bytes = bytes.map_err(|e| e.into_exception(py))?;
        Ok(PyBytes::new(py, &bytes))
    }

    /// Writes dicts that follow each other into a binary file. Takes them from an iterable
    /// one at a time, and writes each one when it is complete.
    fn encode_to<'py>(&self, file: Object<'py>, values: Object<'py>) -> PyResult<()> {
        let py = file.py();
        let write = file.getattr(intern!(py, "write"))?;
        let values = values.try_iter()?.map(|value| Ok(value?));
        let written = self
            .codec
            .encode_to_with(values, &self.objects(py), |bytes| {
                Ok(write_all(&file, &write, bytes)?)
            });
        written.map_err(|e: Problem| e.into_exception(py))
    }
}

/// Calls the method `write` of a file until all bytes are written. Files without a buffer,
/// such as those of sockets, may take only some of them.
fn write_all<'py>(file: &Object<'py>, write: &Object<'py>, bytes: &[u8]) -> PyResult<()> {
    let py = file.py();
    let mut rest = bytes;
    loop {
        let result = write.call1((PyBytes::new(py, rest),))?;
        if result.is_none() {
            // A raw file that does not block returns this when it cannot take anything.
            // Other objects with a method `write` may not return a number at all.
            let raw = py.import("io")?.getattr("RawIOBase")?;
            if file.is_instance(&raw)? {
                return Err(PyBlockingIOError::new_err(
                    "the file is not ready for writing",
                ));
            }
            return Ok(());
        }
        match result.extract::<usize>() {
            Ok(0) => return Err(PyOSError::new_err("the file takes no more bytes")),
            Ok(size) if size < rest.len() => rest = &rest[size..],
            _ => return Ok(()),
        }
    }
}

impl PyCodec {
    fn objects<'a, 'py>(&'a self, py: Python<'py>) -> Objects<'a, 'py> {
        Objects {
            py,
            compiled: &self.compiled,
        }
    }
}

/// A value whose fields are read when they are asked for. A field of a nested scheme is
/// written like "header.length".
#[pyclass(frozen, name = "View", module = "binscheme_parser._core")]
pub struct PyView {
    view: View<PyBackedBytes>,
    compiled: Arc<Compiled>,
}

#[pymethods]
impl PyView {
    fn __getitem__<'py>(&self, py: Python<'py>, field: &str) -> PyResult<Object<'py>> {
        self.read(py, field)?
            .ok_or_else(|| PyKeyError::new_err(field.to_string()))
    }

    /// The value of a field, or default if the field is not there.
    #[pyo3(signature = (field, default = None))]
    fn get<'py>(
        &self,
        py: Python<'py>,
        field: &str,
        default: Option<Object<'py>>,
    ) -> PyResult<Option<Object<'py>>> {
        Ok(self.read(py, field)?.or(default))
    }

    fn __contains__(&self, field: &str) -> bool {
        self.view.contains(field)
    }

    /// The names of the fields that are there, in declaration order.
    fn keys(&self) -> Vec<&str> {
        self.view.names()
    }

    fn __iter__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyIterator>> {
        PyList::new(py, self.keys())?.try_iter()
    }

    fn __len__(&self) -> usize {
        self.view.names().len()
    }
}

impl PyView {
    fn read<'py>(&self, py: Python<'py>, field: &str) -> PyResult<Option<Object<'py>>> {
        let objects = Objects {
            py,
            compiled: &self.compiled,
        };
        let value = self.view.get_with(field, &objects);
        value.map_err(|e| e.into_exception(py))
    }
}

/// The input of a decoder: bytes, a bytearray or a memoryview.
struct Data(PyBackedBytes);

impl<'a, 'py> FromPyObject<'a, 'py> for Data {
    type Error = PyErr;

    fn extract(object: Borrowed<'a, 'py, PyAny>) -> PyResult<Self> {
        if object.is_instance_of::<PyMemoryView>() {
            let bytes = object.call_method0("tobytes")?;
            return Ok(Self(bytes.extract()?));
        }
        match object.extract::<PyBackedBytes>() {
            Ok(bytes) => Ok(Self(bytes)),
            Err(_) => Err(PyTypeError::new_err(format!(
                "expected bytes, a bytearray or a memoryview, not {}",
                object.get_type().name()?
            ))),
        }
    }
}

/// A problem with the value, or an exception that Python code raised.
enum Problem {
    Codec(CodecError),
    Python(PyErr),
}

impl From<CodecError> for Problem {
    fn from(error: CodecError) -> Self {
        Self::Codec(error)
    }
}

impl From<PyErr> for Problem {
    fn from(error: PyErr) -> Self {
        Self::Python(error)
    }
}

impl Failure for Problem {
    fn codec_error(&mut self) -> Option<&mut CodecError> {
        match self {
            Self::Codec(error) => Some(error),
            Self::Python(_) => None,
        }
    }
}

impl Problem {
    fn moved(self, by: usize) -> Self {
        match self {
            Self::Codec(error) => Self::Codec(error.moved(by)),
            other => other,
        }
    }

    fn into_exception(self, py: Python<'_>) -> PyErr {
        let error = match self {
            Self::Codec(error) => error,
            Self::Python(error) => return error,
        };
        let build = || {
            let class = py
                .import("binscheme_parser.errors")?
                .getattr("CodecError")?;
            class.call1((error.message(), error.path(), error.offset()))
        };
        build().map_or_else(|e| e, PyErr::from_value)
    }
}

struct Objects<'a, 'py> {
    py: Python<'py>,
    compiled: &'a Compiled,
}

impl<'py> Builder for Objects<'_, 'py> {
    type Value = Object<'py>;
    type Fields = Bound<'py, PyDict>;
    type List = Bound<'py, PyList>;
    type Error = Problem;

    fn integer(&self, value: i128) -> Result<Object<'py>, Problem> {
        // Python can take the common sizes much faster than an i128.
        Ok(if let Ok(value) = i64::try_from(value) {
            PyInt::new(self.py, value).into_any()
        } else if let Ok(value) = u64::try_from(value) {
            PyInt::new(self.py, value).into_any()
        } else {
            PyInt::new(self.py, value).into_any()
        })
    }

    fn member(&self, definition: EnumId, member: usize) -> Result<Object<'py>, Problem> {
        let (_, _, object) = &self.compiled.enums[definition][member];
        Ok(object.bind(self.py).clone())
    }

    fn float(&self, value: f64) -> Result<Object<'py>, Problem> {
        Ok(PyFloat::new(self.py, value).into_any())
    }

    fn string(&self, value: &str) -> Result<Object<'py>, Problem> {
        Ok(PyString::new(self.py, value).into_any())
    }

    fn bytes(&self, value: &[u8]) -> Result<Object<'py>, Problem> {
        Ok(PyBytes::new(self.py, value).into_any())
    }

    fn integers(&self, values: impl ExactSizeIterator<Item = i64>) -> Result<Object<'py>, Problem> {
        Ok(PyList::new(self.py, values)?.into_any())
    }

    fn start_fields(&self) -> Bound<'py, PyDict> {
        PyDict::new(self.py)
    }

    fn field(
        &self,
        fields: &mut Bound<'py, PyDict>,
        name: NameId,
        value: Object<'py>,
    ) -> Result<(), Problem> {
        fields.set_item(self.compiled.names[name].bind(self.py), value)?;
        Ok(())
    }

    fn finish_fields(&self, fields: Bound<'py, PyDict>) -> Object<'py> {
        fields.into_any()
    }

    fn start_list(&self) -> Bound<'py, PyList> {
        PyList::empty(self.py)
    }

    fn element(&self, list: &mut Bound<'py, PyList>, value: Object<'py>) -> Result<(), Problem> {
        list.append(value)?;
        Ok(())
    }

    fn finish_list(&self, list: Bound<'py, PyList>) -> Object<'py> {
        list.into_any()
    }
}

fn expected<T>(what: &str, value: &Object<'_>) -> Result<T, Problem> {
    let found = value.get_type().name()?;
    Err(CodecError::new(format!("expected {what}, not {found}")).into())
}

impl<'py> Objects<'_, 'py> {
    /// `None` when the object is not an integer.
    fn as_integer(&self, value: &Object<'py>) -> Option<i128> {
        if let Ok(value) = value.extract::<i64>() {
            return Some(i128::from(value));
        }
        value.extract::<i128>().ok()
    }
}

impl<'py> Source for Objects<'_, 'py> {
    type Value = Object<'py>;
    type Error = Problem;

    fn field_count(&self, value: &Object<'py>) -> Result<usize, Problem> {
        match value.cast::<PyDict>() {
            Ok(fields) => Ok(fields.len()),
            Err(_) => expected("a dict with the fields of a scheme", value),
        }
    }

    fn field(&self, value: &Object<'py>, name: NameId) -> Result<Option<Object<'py>>, Problem> {
        let fields = value.cast::<PyDict>().map_err(PyErr::from)?;
        Ok(fields.get_item(self.compiled.names[name].bind(self.py))?)
    }

    fn unknown_field(
        &self,
        value: &Object<'py>,
        known: &dyn Fn(&str) -> bool,
    ) -> Result<Option<String>, Problem> {
        for key in value.cast::<PyDict>().map_err(PyErr::from)?.keys() {
            match key.cast::<PyString>() {
                Ok(name) if known(name.to_str()?) => {}
                _ => return Ok(Some(key.str()?.to_str()?.to_string())),
            }
        }
        Ok(None)
    }

    fn integer(&self, value: &Object<'py>) -> Result<i128, Problem> {
        match self.as_integer(value) {
            Some(value) => Ok(value),
            // An integer with more than 128 bits is out of range for every field.
            None if value.is_instance_of::<PyInt>() => {
                Err(CodecError::new("the integer is out of range").into())
            }
            None => expected("an integer", value),
        }
    }

    fn enumeration(&self, value: &Object<'py>, definition: EnumId) -> Result<i128, Problem> {
        if let Some(value) = self.as_integer(value) {
            return Ok(value);
        }
        let class = self
            .py
            .import("binscheme_parser.data_structures")?
            .getattr("EnumMemberReference")?;
        if value.is_instance(&class)? {
            let path = value.getattr("path")?;
            let path = path.extract::<Cow<'_, str>>()?;
            let mut members = self.compiled.enums[definition].iter();
            return match members.find(|(p, _, _)| *p == *path) {
                Some((_, value, _)) => Ok(*value),
                None => Err(CodecError::new(format!("`{path}` is not in this enum")).into()),
            };
        }
        expected("an integer or an EnumMemberReference", value)
    }

    fn float(&self, value: &Object<'py>) -> Result<f64, Problem> {
        value.extract().or_else(|_| expected("a number", value))
    }

    fn string<'v>(&self, value: &'v Object<'py>) -> Result<Cow<'v, str>, Problem> {
        match value.cast::<PyString>() {
            Ok(text) => Ok(Cow::Borrowed(text.to_str()?)),
            Err(_) => expected("a str", value),
        }
    }

    fn bytes<'v>(&self, value: &'v Object<'py>) -> Option<Cow<'v, [u8]>> {
        if let Ok(bytes) = value.cast::<PyBytes>() {
            return Some(Cow::Borrowed(bytes.as_bytes()));
        }
        let bytes = value.cast::<PyByteArray>().ok()?;
        Some(Cow::Owned(bytes.to_vec()))
    }

    fn list(&self, value: &Object<'py>) -> Result<Vec<Object<'py>>, Problem> {
        if let Ok(list) = value.cast::<PyList>() {
            return Ok(list.iter().collect());
        }
        match value.cast::<PyTuple>() {
            Ok(tuple) => Ok(tuple.iter().collect()),
            Err(_) => expected("a list", value),
        }
    }

    fn list_len(&self, value: &Object<'py>) -> Result<usize, Problem> {
        if let Ok(list) = value.cast::<PyList>() {
            return Ok(list.len());
        }
        match value.cast::<PyTuple>() {
            Ok(tuple) => Ok(tuple.len()),
            Err(_) => expected("a list", value),
        }
    }

    fn integers(
        &self,
        value: &Object<'py>,
        mut write: impl FnMut(i128) -> Result<(), Problem>,
    ) -> Result<(), Problem> {
        match value.cast::<PyList>() {
            Ok(list) => each(list, |item| write(Source::integer(self, &item)?)),
            Err(_) => each(self.list(value)?, |item| {
                write(Source::integer(self, &item)?)
            }),
        }
    }

    fn floats(
        &self,
        value: &Object<'py>,
        mut write: impl FnMut(f64) -> Result<(), Problem>,
    ) -> Result<(), Problem> {
        match value.cast::<PyList>() {
            Ok(list) => each(list, |item| write(Source::float(self, &item)?)),
            Err(_) => each(self.list(value)?, |item| write(Source::float(self, &item)?)),
        }
    }
}
