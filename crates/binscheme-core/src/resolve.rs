//! Turns the syntax tree into the model and checks the rules of the specification.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::ast::{self, Definition, TypeKind, ValueKind};
use crate::error::{Error, Result};
use crate::model::*;

pub struct Source {
    pub path: Option<PathBuf>,
    pub definitions: Vec<Definition>,
}

pub fn resolve(sources: &[Source]) -> Result<SchemaCollection> {
    let symbols = Symbols::collect(sources)?;
    let mut schema = SchemaCollection::default();
    for source in sources {
        for definition in &source.definitions {
            symbols
                .definition(definition, &mut schema)
                .map_err(|e| e.in_file(source.path.as_deref()))?;
        }
    }
    symbols.check_recursion(sources)?;
    Ok(schema)
}

/// The fields that are always serialized before the current position.
type Scope<'a> = HashMap<&'a str, &'a ast::Type>;

struct Symbols<'a> {
    schemes: HashMap<&'a str, SchemeSymbol<'a>>,
    enums: HashMap<&'a str, &'a ast::Enum>,
}

struct SchemeSymbol<'a> {
    definition: &'a ast::Scheme,
    /// The fields outside of any conditional.
    fields: HashMap<&'a str, &'a ast::Type>,
}

impl<'a> Symbols<'a> {
    fn collect(sources: &'a [Source]) -> Result<Self> {
        let mut symbols = Self {
            schemes: HashMap::new(),
            enums: HashMap::new(),
        };
        let mut defined: HashMap<&str, String> = HashMap::new();
        for source in sources {
            for definition in &source.definitions {
                let name = definition.name();
                let mut place = format!("line {}", name.pos.line);
                if let Some(path) = &source.path {
                    place = format!("{}:{}", path.display(), name.pos.line);
                }
                if let Some(first) = defined.insert(&name.text, place) {
                    let message = format!("`{}` is already defined at {first}", name.text);
                    return Err(Error::schema(name.pos, message).in_file(source.path.as_deref()));
                }
                match definition {
                    Definition::Scheme(scheme) => {
                        let fields = scheme.body.iter().filter_map(|item| match item {
                            ast::Item::Field(f) => Some((f.name.text.as_str(), &f.ty)),
                            ast::Item::Conditional(_) => None,
                        });
                        let symbol = SchemeSymbol {
                            definition: scheme,
                            fields: fields.collect(),
                        };
                        symbols.schemes.insert(&name.text, symbol);
                    }
                    Definition::Enum(e) => {
                        symbols.enums.insert(&name.text, e);
                    }
                    Definition::Instance(_) => {}
                }
            }
        }
        Ok(symbols)
    }

    fn definition(&self, definition: &'a Definition, schema: &mut SchemaCollection) -> Result<()> {
        match definition {
            Definition::Scheme(scheme) => {
                check_field_names(&scheme.body, &mut HashSet::new(), &mut Vec::new())?;
                schema.schemes.push(Scheme {
                    name: scheme.name.text.clone(),
                    body: self.body(&scheme.body, &mut Scope::new())?,
                });
            }
            Definition::Enum(definition) => schema.enums.push(enumeration(definition)?),
            Definition::Instance(instance) => {
                let instance = self.instance(instance, schema)?;
                schema.instances.push(instance);
            }
        }
        Ok(())
    }

    fn body(&self, items: &'a [ast::Item], scope: &mut Scope<'a>) -> Result<Body> {
        let mut body = Body::default();
        let mut added = Vec::new();
        // How many bits of the current byte a run of bits may have used so far. There is
        // more than one possibility after a dynamic-size array.
        let mut offsets = vec![0];
        for item in items {
            match item {
                ast::Item::Field(field) => {
                    let name = &field.name.text;
                    offsets = match bit_layout(&field.ty) {
                        Some(layout) => layout.after(&offsets, field)?,
                        None => vec![0],
                    };
                    let ty = self.field_type(&field.ty, scope)?;
                    let default = match &field.default {
                        Some(value) => Some(self.default(&ty, value)?),
                        None => None,
                    };
                    scope.insert(name, &field.ty);
                    added.push(name.as_str());
                    let name = name.clone();
                    body.items.push(Item::Field(Field { name, ty, default }));
                }
                ast::Item::Conditional(branches) => {
                    offsets = vec![0];
                    let mut conditional = Conditional {
                        branches: Vec::new(),
                    };
                    for branch in branches {
                        let condition = match &branch.condition {
                            Some(ast::Expr::Binary(left, op, right)) => {
                                Some(self.expression(left, *op, right, scope)?)
                            }
                            Some(_) => unreachable!("the parser only makes binary conditions"),
                            None => None,
                        };
                        let body = self.body(&branch.body, scope)?;
                        conditional
                            .branches
                            .push(ConditionalBlock { condition, body });
                    }
                    body.items.push(Item::Conditional(conditional));
                }
            }
        }
        // What a branch declares may be absent, so it is not visible after the branch.
        for name in added {
            scope.remove(name);
        }
        Ok(body)
    }

    fn field_type(&self, ty: &ast::Type, scope: &Scope<'a>) -> Result<Type> {
        Ok(match &ty.kind {
            TypeKind::Integer(integer) => Type::Integer(*integer),
            &TypeKind::Float { bits, endian } => Type::Float { bits, endian },
            &TypeKind::Bit { bits } => Type::Bit { bits },
            TypeKind::Named(name) => {
                if self.schemes.contains_key(name.as_str()) {
                    Type::Scheme(name.clone())
                } else if self.enums.contains_key(name.as_str()) {
                    Type::Enum(name.clone())
                } else {
                    return Err(Error::schema(ty.pos, format!("unknown type `{name}`")));
                }
            }
            TypeKind::Array { element, size } => Type::Array {
                element: Box::new(self.field_type(element, scope)?),
                size: self.size(size, scope)?,
            },
            TypeKind::String { encoding, size } => {
                if let ast::Size::Fixed(bytes, pos) = *size {
                    if *encoding != Encoding::Utf8 && bytes % 2 != 0 {
                        return Err(Error::schema(
                            pos,
                            "the size of a UTF-16 string must be even",
                        ));
                    }
                }
                Type::String {
                    encoding: *encoding,
                    size: self.size(size, scope)?,
                }
            }
        })
    }

    fn size(&self, size: &ast::Size, scope: &Scope<'a>) -> Result<Size> {
        let path = match size {
            ast::Size::Fixed(size, _) => return Ok(Size::Fixed(*size)),
            ast::Size::Field(path) => path,
        };
        let Some(ty) = self.lookup(path, scope)? else {
            return Err(unknown_field(path));
        };
        if !matches!(ty.kind, TypeKind::Integer(_) | TypeKind::Bit { .. }) {
            let message = format!("`{}` is not an integer field", path.segments.join("."));
            return Err(Error::schema(path.pos, message));
        }
        Ok(Size::Field(FieldReference {
            segments: path.segments.clone(),
        }))
    }

    /// Follows a path from the scope. `None` when its first name is not a field there.
    fn lookup(&self, path: &ast::Path, scope: &Scope<'a>) -> Result<Option<&'a ast::Type>> {
        let Some(mut ty) = scope.get(path.segments[0].as_str()).copied() else {
            return Ok(None);
        };
        for (i, segment) in path.segments.iter().enumerate().skip(1) {
            let scheme = match &ty.kind {
                TypeKind::Named(name) => self.schemes.get(name.as_str()),
                _ => None,
            };
            let parent = path.segments[..i].join(".");
            let Some(scheme) = scheme else {
                let message = format!("`{parent}` is not a scheme, so it has no `{segment}`");
                return Err(Error::schema(path.pos, message));
            };
            let Some(field) = scheme.fields.get(segment.as_str()) else {
                let message = format!("`{parent}` has no unconditional field `{segment}`");
                return Err(Error::schema(path.pos, message));
            };
            ty = field;
        }
        Ok(Some(ty))
    }

    fn expression(
        &self,
        left: &ast::Expr,
        op: Operator,
        right: &ast::Expr,
        scope: &Scope<'a>,
    ) -> Result<Expression> {
        Ok(Expression {
            left: self.operand(left, scope)?,
            op,
            right: self.operand(right, scope)?,
        })
    }

    fn operand(&self, operand: &ast::Expr, scope: &Scope<'a>) -> Result<Operand> {
        let path = match operand {
            ast::Expr::Binary(left, op, right) => {
                let inner = self.expression(left, *op, right, scope)?;
                return Ok(Operand::Expression(Box::new(inner)));
            }
            ast::Expr::Integer(value) => return Ok(Operand::Integer(*value)),
            ast::Expr::Path(path) => path,
        };
        if let Some(ty) = self.lookup(path, scope)? {
            let comparable = match &ty.kind {
                TypeKind::Integer(_) | TypeKind::Bit { .. } => true,
                TypeKind::Named(name) => self.enums.contains_key(name.as_str()),
                _ => false,
            };
            if !comparable {
                let message = format!(
                    "`{}` is not an integer or an enum, so a condition cannot use it",
                    path.segments.join(".")
                );
                return Err(Error::schema(path.pos, message));
            }
            return Ok(Operand::Field(FieldReference {
                segments: path.segments.clone(),
            }));
        }
        if !self.enums.contains_key(path.segments[0].as_str()) {
            return Err(unknown_field(path));
        }
        self.enum_member(path).map(Operand::EnumMember)
    }

    fn enum_member(&self, path: &ast::Path) -> Result<EnumMemberReference> {
        let [enum_name, member] = path.segments.as_slice() else {
            let message = format!("`{}` is not an enum member", path.segments.join("."));
            return Err(Error::schema(path.pos, message));
        };
        let Some(definition) = self.enums.get(enum_name.as_str()) else {
            return Err(Error::schema(
                path.pos,
                format!("unknown enum `{enum_name}`"),
            ));
        };
        if !definition.members.iter().any(|(n, _)| n.text == *member) {
            let message = format!("enum `{enum_name}` has no member `{member}`");
            return Err(Error::schema(path.pos, message));
        }
        Ok(EnumMemberReference {
            enum_name: enum_name.clone(),
            member: member.clone(),
        })
    }

    fn default(&self, ty: &Type, value: &ast::Value) -> Result<Value> {
        if matches!(ty, Type::Scheme(_) | Type::Array { .. }) {
            return Err(Error::schema(
                value.pos,
                "only numbers, enums and strings can have a default value",
            ));
        }
        self.scalar(ty, value)
    }

    fn scalar(&self, ty: &Type, value: &ast::Value) -> Result<Value> {
        let fail = |message: String| Err(Error::schema(value.pos, message));
        let integer = |v: i128, min: i128, max: i128| {
            if (min..=max).contains(&v) {
                Ok(Value::Integer(v))
            } else {
                fail(format!("{v} is out of range ({min} to {max})"))
            }
        };
        match (ty, &value.kind) {
            (Type::Integer(t), ValueKind::Integer(v)) => integer(*v, t.min(), t.max()),
            (Type::Bit { bits }, ValueKind::Integer(v)) => integer(*v, 0, (1 << bits) - 1),
            (Type::Bit { bits: 1 }, ValueKind::Bool(v)) => Ok(Value::Integer(i128::from(*v))),
            (Type::Float { bits, .. }, ValueKind::Integer(_) | ValueKind::Float(_)) => {
                let v = match value.kind {
                    ValueKind::Integer(v) => v as f64,
                    ValueKind::Float(v) => v,
                    _ => unreachable!("only numbers reach this arm"),
                };
                if *bits == 32 && !(v as f32).is_finite() {
                    return fail(format!("{v} is out of range for a 32-bit float"));
                }
                Ok(Value::Float(v))
            }
            (Type::Enum(name), ValueKind::Integer(v)) => {
                let base = self.enums[name.as_str()].base_type;
                integer(*v, base.min(), base.max())
            }
            (Type::Enum(name), ValueKind::Path(path)) => {
                let member = self.enum_member(path)?;
                if member.enum_name != *name {
                    return fail(format!("expected a member of enum `{name}`"));
                }
                Ok(Value::EnumMember(member))
            }
            (Type::String { encoding, size }, ValueKind::String(text)) => {
                let len = encoding.encoded_len(text) as u64;
                match size {
                    Size::Fixed(size) if len > *size => fail(format!(
                        "the text takes {len} bytes, but the field has {size}"
                    )),
                    _ => Ok(Value::String(text.clone())),
                }
            }
            _ => fail(format!("expected {}", describe(ty))),
        }
    }

    fn instance(&self, instance: &ast::Instance, schema: &SchemaCollection) -> Result<Instance> {
        let scheme = &instance.scheme;
        if !self.schemes.contains_key(scheme.text.as_str()) {
            let message = format!("unknown scheme `{}`", scheme.text);
            return Err(Error::schema(scheme.pos, message));
        }
        let mut values = Vec::new();
        if let Some(name) = &instance.base {
            let Some(base) = schema.instances.get(&name.text) else {
                let message = format!("no instance `{}` is defined before this one", name.text);
                return Err(Error::schema(name.pos, message));
            };
            if base.scheme_name != scheme.text {
                let message = format!(
                    "`{}` is a `{}`, not a `{}`",
                    name.text, base.scheme_name, scheme.text
                );
                return Err(Error::schema(name.pos, message));
            }
            values.clone_from(&base.values);
        }
        for (name, value) in self.scheme_values(&scheme.text, &instance.values)? {
            match values.iter_mut().find(|(n, _)| *n == name) {
                Some((_, old)) => *old = value,
                None => values.push((name, value)),
            }
        }
        Ok(Instance {
            name: instance.name.text.clone(),
            scheme_name: scheme.text.clone(),
            values,
        })
    }

    fn scheme_values(
        &self,
        scheme: &str,
        values: &[(ast::Name, ast::Value)],
    ) -> Result<Vec<(String, Value)>> {
        let mut fields: HashMap<&str, Vec<&ast::Type>> = HashMap::new();
        all_fields(&self.schemes[scheme].definition.body, &mut fields);
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for (name, value) in values {
            if !seen.insert(&name.text) {
                let message = format!("`{}` is set more than once", name.text);
                return Err(Error::schema(name.pos, message));
            }
            let Some(candidates) = fields.get(name.text.as_str()) else {
                let message = format!("scheme `{scheme}` has no field `{}`", name.text);
                return Err(Error::schema(name.pos, message));
            };
            // Branches may reuse a name with another type; which branch applies is
            // only known when the instance is written.
            let mut outcome = self.value(candidates[0], value);
            let mut tried = vec![self.value_type(candidates[0])];
            for ty in &candidates[1..] {
                if outcome.is_ok() {
                    break;
                }
                let model = self.value_type(ty);
                if !tried.contains(&model) {
                    outcome = self.value(ty, value);
                    tried.push(model);
                }
            }
            result.push((name.text.clone(), outcome?));
        }
        Ok(result)
    }

    fn value(&self, ty: &ast::Type, value: &ast::Value) -> Result<Value> {
        match (&ty.kind, &value.kind) {
            (TypeKind::Array { element, size }, ValueKind::List(items)) => {
                if let ast::Size::Fixed(size, _) = *size {
                    if items.len() as u64 != size {
                        let message = format!(
                            "the array has {size} elements, but {} are given",
                            items.len()
                        );
                        return Err(Error::schema(value.pos, message));
                    }
                }
                let items = items.iter().map(|item| self.value(element, item));
                Ok(Value::Array(items.collect::<Result<_>>()?))
            }
            (TypeKind::Named(name), ValueKind::Map(values))
                if self.schemes.contains_key(name.as_str()) =>
            {
                Ok(Value::Scheme(self.scheme_values(name, values)?))
            }
            _ => self.scalar(&self.value_type(ty), value),
        }
    }

    /// The model type of a field that was already checked, as far as `scalar` needs it.
    fn value_type(&self, ty: &ast::Type) -> Type {
        let size = |size: &ast::Size| match size {
            ast::Size::Fixed(size, _) => Size::Fixed(*size),
            ast::Size::Field(path) => Size::Field(FieldReference {
                segments: path.segments.clone(),
            }),
        };
        match &ty.kind {
            TypeKind::Integer(integer) => Type::Integer(*integer),
            &TypeKind::Float { bits, endian } => Type::Float { bits, endian },
            &TypeKind::Bit { bits } => Type::Bit { bits },
            TypeKind::Named(name) if self.enums.contains_key(name.as_str()) => {
                Type::Enum(name.clone())
            }
            TypeKind::Named(name) => Type::Scheme(name.clone()),
            TypeKind::Array { element, size: s } => Type::Array {
                element: Box::new(self.value_type(element)),
                size: size(s),
            },
            TypeKind::String { encoding, size: s } => Type::String {
                encoding: *encoding,
                size: size(s),
            },
        }
    }

    /// Rejects schemes that always contain themselves.
    fn check_recursion(&self, sources: &[Source]) -> Result<()> {
        #[derive(PartialEq)]
        enum Mark {
            Active,
            Done,
        }
        let mut marks: HashMap<&str, Mark> = HashMap::new();
        for source in sources {
            for definition in &source.definitions {
                let Definition::Scheme(scheme) = definition else {
                    continue;
                };
                if marks.contains_key(scheme.name.text.as_str()) {
                    continue;
                }
                // Depth first with an explicit stack, because the chain of schemes can be long.
                let mut stack = vec![(scheme, always_contained(scheme))];
                marks.insert(&scheme.name.text, Mark::Active);
                while let Some((current, contained)) = stack.last_mut() {
                    let Some(ty) = contained.pop() else {
                        marks.insert(&current.name.text, Mark::Done);
                        stack.pop();
                        continue;
                    };
                    let TypeKind::Named(name) = &ty.kind else {
                        continue;
                    };
                    let Some(next) = self.schemes.get(name.as_str()) else {
                        continue;
                    };
                    let next = next.definition;
                    match marks.get(name.as_str()) {
                        Some(Mark::Done) => {}
                        Some(Mark::Active) => {
                            let message = format!(
                                "scheme `{name}` always contains itself; use a dynamic-size \
                                 array or a conditional"
                            );
                            let file = sources.iter().find(|s| {
                                s.definitions.iter().any(
                                    |d| matches!(d, Definition::Scheme(s) if std::ptr::eq(s, next)),
                                )
                            });
                            return Err(Error::schema(next.name.pos, message)
                                .in_file(file.and_then(|s| s.path.as_deref())));
                        }
                        None => {
                            marks.insert(&next.name.text, Mark::Active);
                            stack.push((next, always_contained(next)));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// The types in a scheme that are there whatever the data is, without the array
/// around them.
fn always_contained(scheme: &ast::Scheme) -> Vec<&ast::Type> {
    let fields = scheme.body.iter().filter_map(|item| match item {
        ast::Item::Field(field) => Some(&field.ty),
        ast::Item::Conditional(_) => None,
    });
    let unwrapped = fields.filter_map(|mut ty| {
        while let TypeKind::Array { element, size } = &ty.kind {
            if matches!(size, ast::Size::Field(_)) {
                return None;
            }
            ty = element;
        }
        Some(ty)
    });
    unwrapped.collect()
}

fn all_fields<'a>(items: &'a [ast::Item], fields: &mut HashMap<&'a str, Vec<&'a ast::Type>>) {
    for item in items {
        match item {
            ast::Item::Field(field) => {
                fields.entry(&field.name.text).or_default().push(&field.ty);
            }
            ast::Item::Conditional(branches) => {
                for branch in branches {
                    all_fields(&branch.body, fields);
                }
            }
        }
    }
}

/// Checks that names are unique, except between branches of one chain. Adds the
/// names in `items` to `used` and to `added`.
fn check_field_names<'a>(
    items: &'a [ast::Item],
    used: &mut HashSet<&'a str>,
    added: &mut Vec<&'a str>,
) -> Result<()> {
    for item in items {
        match item {
            ast::Item::Field(field) => {
                let name = &field.name;
                if !used.insert(&name.text) {
                    let message = format!("field `{}` is already defined", name.text);
                    return Err(Error::schema(name.pos, message));
                }
                added.push(&name.text);
            }
            ast::Item::Conditional(branches) => {
                let mut in_chain = Vec::new();
                for branch in branches {
                    let first = in_chain.len();
                    check_field_names(&branch.body, used, &mut in_chain)?;
                    // The next branch may use these names again.
                    for name in &in_chain[first..] {
                        used.remove(name);
                    }
                }
                used.extend(&in_chain);
                added.extend(in_chain);
            }
        }
    }
    Ok(())
}

fn enumeration(definition: &ast::Enum) -> Result<Enum> {
    let base_type = definition.base_type;
    let (min, max) = (base_type.min(), base_type.max());
    let mut values = NamedMap::default();
    for (name, value) in &definition.members {
        if values.get(&name.text).is_some() {
            let message = format!("member `{}` is already defined", name.text);
            return Err(Error::schema(name.pos, message));
        }
        if !(min..=max).contains(value) {
            let message = format!("`{}` = {value} is out of range ({min} to {max})", name.text);
            return Err(Error::schema(name.pos, message));
        }
        values.push(EnumMember {
            name: name.text.clone(),
            value: *value,
        });
    }
    Ok(Enum {
        name: definition.name.text.clone(),
        base_type,
        values,
    })
}

/// How a bit field or an array of a bit type moves the position in the current byte.
struct BitLayout {
    /// The bits it takes, or takes a multiple of if it has a dynamic size. For an array,
    /// only the remainder by 8 is right.
    bits: u64,
    dynamic: bool,
    array: bool,
}

fn bit_layout(ty: &ast::Type) -> Option<BitLayout> {
    match &ty.kind {
        TypeKind::Bit { bits } => Some(BitLayout {
            bits: u64::from(*bits),
            dynamic: false,
            array: false,
        }),
        TypeKind::Array { element, size } => {
            let element = bit_layout(element)?;
            let (count, dynamic) = match size {
                ast::Size::Fixed(count, _) => (count % 8, element.dynamic),
                ast::Size::Field(_) => (1, true),
            };
            Some(BitLayout {
                bits: element.bits * count % 8,
                dynamic,
                array: true,
            })
        }
        _ => None,
    }
}

impl BitLayout {
    /// The possible positions after the field, given those before it.
    fn after(&self, before: &[u64], field: &ast::Field) -> Result<Vec<u64>> {
        let name = &field.name.text;
        // Elements of an array may cross a byte boundary, but a bit field may not.
        let crosses = |used: &&u64| !self.array && **used + self.bits > 8;
        if let Some(used) = before.iter().find(crosses) {
            let message = if let [_] = before {
                format!(
                    "`{name}` crosses a byte boundary: only {} bits are left",
                    8 - used
                )
            } else {
                format!(
                    "`{name}` can cross a byte boundary, depending on the size of the array \
                     before it"
                )
            };
            return Err(Error::schema(field.ty.pos, message));
        }
        let times = if self.dynamic { 0..8 } else { 1..2 };
        let after = times.flat_map(|n| before.iter().map(move |used| (used + n * self.bits) % 8));
        let mut after: Vec<_> = after.collect();
        after.sort_unstable();
        after.dedup();
        Ok(after)
    }
}

fn unknown_field(path: &ast::Path) -> Error {
    let message = format!(
        "no field `{}` is always serialized before this point",
        path.segments[0]
    );
    Error::schema(path.pos, message)
}

fn describe(ty: &Type) -> String {
    match ty {
        Type::Integer(_) | Type::Bit { .. } => "an integer".to_string(),
        Type::Float { .. } => "a number".to_string(),
        Type::Enum(name) => format!("a member of enum `{name}` or an integer"),
        Type::String { .. } => "a string".to_string(),
        Type::Array { .. } => "a list in `[ ]`".to_string(),
        Type::Scheme(name) => format!("the fields of `{name}` in `{{ }}`"),
    }
}
