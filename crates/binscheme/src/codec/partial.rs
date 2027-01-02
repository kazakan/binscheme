//! Reading some of the fields, without building the values of the others.

use std::marker::PhantomData;

use super::decode::{Decoder, Start};
use super::plan::{FieldPlan, List, NameId, Node, Program, TypePlan};
use super::value::Values;
use super::{check_end, in_field, Builder, Codec, CodecError, EnumId, Failure};
use crate::model::Value;

/// A list for each field that was asked for, with an entry for each value.
pub type Columns<T> = Vec<Vec<Option<T>>>;

/// Passes over the data.
struct Skip<E>(PhantomData<E>);

impl<E: Failure> Builder for Skip<E> {
    type Value = ();
    type Fields = ();
    type List = ();
    type Error = E;

    fn integer(&self, _: i128) -> Result<(), E> {
        Ok(())
    }
    fn member(&self, _: EnumId, _: usize) -> Result<(), E> {
        Ok(())
    }
    fn float(&self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn string(&self, _: &str) -> Result<(), E> {
        Ok(())
    }
    fn bytes(&self, _: &[u8]) -> Result<(), E> {
        Ok(())
    }
    fn integers(&self, _: impl ExactSizeIterator<Item = i64>) -> Result<(), E> {
        Ok(())
    }
    fn start_fields(&self) {}
    fn field(&self, _: &mut (), _: NameId, _: ()) -> Result<(), E> {
        Ok(())
    }
    fn finish_fields(&self, _: ()) {}
    fn start_list(&self) {}
    fn element(&self, _: &mut (), _: ()) -> Result<(), E> {
        Ok(())
    }
    fn finish_list(&self, _: ()) {}

    fn skipped(&self) -> Option<()> {
        Some(())
    }
}

/// The fields to read from a scheme, sorted by name.
#[derive(Default)]
struct Selection(Vec<Selected>);

struct Selected {
    name: NameId,
    /// The columns that get the whole field.
    columns: Vec<usize>,
    /// What to read inside the field.
    inner: Selection,
}

impl Selection {
    fn add(&mut self, path: &[NameId], column: usize) {
        let [name, rest @ ..] = path else {
            return;
        };
        let index = match self.0.binary_search_by_key(name, |s| s.name) {
            Ok(index) => index,
            Err(index) => {
                let selected = Selected {
                    name: *name,
                    columns: Vec::new(),
                    inner: Selection::default(),
                };
                self.0.insert(index, selected);
                index
            }
        };
        if rest.is_empty() {
            self.0[index].columns.push(column);
        } else {
            self.0[index].inner.add(rest, column);
        }
    }

    fn get(&self, name: NameId) -> Option<&Selected> {
        let index = self.0.binary_search_by_key(&name, |s| s.name).ok()?;
        Some(&self.0[index])
    }
}

/// The names on a path such as `header.length`. `None` if the schema lacks one.
fn resolve(program: &Program, path: &str) -> Option<Vec<NameId>> {
    path.split('.').map(|name| program.name_id(name)).collect()
}

/// Whether some branches of a scheme lead to a field with this path.
fn has_path(program: &Program, scheme: usize, path: &[NameId]) -> bool {
    fn in_body(program: &Program, body: &[Node], path: &[NameId]) -> bool {
        body.iter().any(|node| match node {
            Node::Field(field) if field.name == path[0] => match field.ty.unwrap_sized() {
                _ if path.len() == 1 => true,
                TypePlan::Scheme(id, _) => has_path(program, *id, &path[1..]),
                _ => false,
            },
            Node::Field(_) | Node::Hidden(_) | Node::Endian(_) | Node::Align => false,
            Node::Conditional(branches) => branches.iter().any(|b| in_body(program, &b.body, path)),
        })
    }
    in_body(program, &program.schemes[scheme].body, path)
}

/// Passes over a scheme and hands the values of the selected fields to `found`, with
/// their columns. The slots are like those of [`Decoder::fields`].
fn select<B: Builder>(
    decoder: &mut Decoder<'_, Skip<B::Error>>,
    scheme: usize,
    depth: usize,
    selection: &Selection,
    builder: &B,
    found: &mut dyn FnMut(usize, B::Value),
) -> Result<(), B::Error> {
    decoder.fields(scheme, depth, &mut |decoder, field, base| {
        if let Some(selected) = selection.get(field.name) {
            // Each column reads the field from its start.
            let start = decoder.place();
            for (index, &column) in selected.columns.iter().enumerate() {
                if index > 0 {
                    decoder.go_to(start);
                }
                found(column, decoder.field_with(builder, field, base, depth)?);
            }
            if selected.inner.0.is_empty() {
                return Ok(());
            }
            decoder.go_to(start);
            let slots = decoder.slots.len();
            if let Some(id) = decoder.enter(&field.ty, base)? {
                select(decoder, id, depth + 1, &selected.inner, builder, found)?;
            }
            decoder.slots.truncate(slots);
            decoder.go_to(start);
        }
        decoder.field(field, base, depth)
    })
}

impl Codec {
    /// Reads some fields of values that follow each other until `data` ends. Returns a
    /// column for each field, with `None` where a value does not have the field.
    ///
    /// A field of a nested scheme is written like `header.length`. Text in the other
    /// fields is not checked.
    ///
    /// ```
    /// use binscheme::{model::Value, parse_str, Codec, Program};
    ///
    /// let schema = parse_str("scheme P { uint8_be id; uint8_be n; string_utf8<$n> text; }")?;
    /// let codec = Codec::new(Program::new(&schema).into(), "P").unwrap();
    /// let columns = codec.decode_columns(b"\x01\x02hi\x02\x00", &["id"])?;
    /// assert_eq!(columns, [[Some(Value::Integer(1)), Some(Value::Integer(2))]]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn decode_columns(
        &self,
        data: &[u8],
        fields: &[impl AsRef<str>],
    ) -> Result<Columns<Value>, CodecError> {
        self.decode_columns_with(data, fields, &Values(&self.program))
    }

    /// Like [`decode_columns`](Self::decode_columns), for the values of a [`Builder`].
    pub fn decode_columns_with<B: Builder>(
        &self,
        data: &[u8],
        fields: &[impl AsRef<str>],
        builder: &B,
    ) -> Result<Columns<B::Value>, B::Error> {
        let mut selection = Selection::default();
        for (column, path) in fields.iter().enumerate() {
            let path = path.as_ref();
            match resolve(&self.program, path) {
                Some(names) if has_path(&self.program, self.root, &names) => {
                    selection.add(&names, column);
                }
                _ => {
                    let scheme = &self.program.schemes[self.root].name;
                    let error = CodecError::new(format!("scheme `{scheme}` has no such field"));
                    return Err(in_field(error, path).into());
                }
            }
        }
        let mut columns: Columns<_> = fields.iter().map(|_| Vec::new()).collect();
        let mut count = 0;
        let skip = Skip(PhantomData);
        let mut decoder = Decoder::new(&self.program, self.limits, data, &skip);
        decoder.repeat(|decoder| {
            let mut found = |i: usize, v| columns[i].push(Some(v));
            decoder.outermost(self, |decoder| {
                select(decoder, self.root, 1, &selection, builder, &mut found)
            })?;
            count += 1;
            for column in &mut columns {
                if column.len() < count {
                    column.push(None);
                }
            }
            Ok(())
        })?;
        Ok(columns)
    }

    /// Finds the fields of a value that takes up all of `data`, and reads each one only
    /// when it is asked for.
    ///
    /// ```
    /// use binscheme::{model::Value, parse_str, Codec, Program};
    ///
    /// let schema = parse_str("scheme P { uint8_be id; uint8_be n; string_utf8<$n> text; }")?;
    /// let codec = Codec::new(Program::new(&schema).into(), "P").unwrap();
    /// let view = codec.view(b"\x01\x02hi")?;
    /// assert_eq!(view.get("text")?, Some(Value::String("hi".to_string())));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn view<D: AsRef<[u8]>>(&self, data: D) -> Result<View<D>, CodecError> {
        let bytes = data.as_ref();
        let skip = Skip(PhantomData);
        let mut decoder = Decoder::new(&self.program, self.limits, bytes, &skip);
        let mut starts = Vec::with_capacity(self.program.schemes[self.root].body.len());
        decoder.outermost(self, |decoder| {
            decoder.fields(self.root, 1, &mut |decoder, field, base| {
                starts.push(decoder.start(field));
                decoder.field(field, base, 1)
            })
        })?;
        let (end, slots, lists) = (decoder.position, decoder.slots, decoder.arrays.lists);
        check_end(bytes, end)?;
        Ok(View {
            codec: self.clone(),
            data,
            starts,
            slots,
            lists,
        })
    }
}

/// A value whose fields are read when they are asked for. See [`Codec::view`].
///
/// The sizes in the data are already checked, but text is only checked when it is read.
#[derive(Debug, Clone)]
pub struct View<D> {
    codec: Codec,
    data: D,
    /// Where each field that is there starts, in declaration order.
    starts: Vec<Start>,
    slots: Vec<i128>,
    lists: Vec<List>,
}

impl<D: AsRef<[u8]>> View<D> {
    /// Reads a field. A field of a nested scheme is written like `header.length`.
    /// `None` if the value does not have the field.
    pub fn get(&self, path: &str) -> Result<Option<Value>, CodecError> {
        self.get_with(path, &Values(&self.codec.program))
    }

    /// Like [`get`](Self::get), for the values of a [`Builder`].
    pub fn get_with<B: Builder>(
        &self,
        path: &str,
        builder: &B,
    ) -> Result<Option<B::Value>, B::Error> {
        let program = &*self.codec.program;
        let (first, rest) = match path.split_once('.') {
            Some((first, rest)) => (first, Some(rest)),
            None => (path, None),
        };
        let found = self.visit(&mut |field| program.names()[field.name] == first);
        let Some((field, start)) = found else {
            return Ok(None);
        };
        let skip = Skip::<B::Error>(PhantomData);
        let mut decoder = Decoder::new(program, self.codec.limits, self.data.as_ref(), &skip);
        decoder.go_to_start(start);
        decoder.slots.clone_from(&self.slots);
        decoder.arrays.lists.clone_from(&self.lists);
        let mut read = || -> Result<Option<B::Value>, B::Error> {
            let Some(rest) = rest else {
                return decoder.field_with(builder, field, 0, 1).map(Some);
            };
            let (Some(rest), Some(id)) = (resolve(program, rest), decoder.enter(&field.ty, 0)?)
            else {
                return Ok(None);
            };
            let mut selection = Selection::default();
            selection.add(&rest, 0);
            let mut value = None;
            let mut found = |_, v| value = Some(v);
            select(&mut decoder, id, 2, &selection, builder, &mut found)?;
            Ok(value)
        };
        read().map_err(|e| in_field(e, &program.names()[field.name]))
    }

    /// Whether the value has a field, without reading it.
    pub fn contains(&self, path: &str) -> bool {
        let skip = Skip::<CodecError>(PhantomData);
        matches!(self.get_with(path, &skip), Ok(Some(())))
    }

    /// The names of the fields that the value has, in declaration order. Those of nested
    /// schemes are not included.
    pub fn names(&self) -> Vec<&str> {
        let mut names = Vec::with_capacity(self.starts.len());
        self.visit(&mut |field| {
            names.push(self.codec.program.names()[field.name].as_str());
            false
        });
        names
    }

    /// Calls `stop` with the fields that are there, in the order of `starts`, until it
    /// returns true. Returns the field where it did, and its start.
    fn visit<'a>(
        &'a self,
        stop: &mut impl FnMut(&'a FieldPlan) -> bool,
    ) -> Option<(&'a FieldPlan, Start)> {
        fn visit<'a>(
            body: &'a [Node],
            starts: &mut &[Start],
            stop: &mut impl FnMut(&'a FieldPlan) -> bool,
        ) -> Option<(&'a FieldPlan, Start)> {
            body.iter().find_map(|node| match node {
                Node::Field(field) => {
                    let (start, rest) = starts.split_first()?;
                    if start.field != field.number {
                        return None;
                    }
                    *starts = rest;
                    stop(field).then_some((field, *start))
                }
                Node::Hidden(_) | Node::Endian(_) | Node::Align => None,
                Node::Conditional(branches) => {
                    let mut bodies = branches.iter().map(|branch| &branch.body);
                    bodies.find_map(|body| visit(body, starts, stop))
                }
            })
        }
        let root = &self.codec.program.schemes[self.codec.root];
        visit(&root.body, &mut &self.starts[..], stop)
    }
}
