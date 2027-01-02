//! Turns the syntax tree into the model and checks the rules of the specification.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::ast::{self, Definition, TypeKind, ValueKind};
use crate::error::{Error, Pos, Result};
use crate::float16;
use crate::model::*;

pub struct Source {
    pub path: Option<PathBuf>,
    pub definitions: Vec<Definition>,
}

pub fn resolve(sources: &[Source]) -> Result<SchemaCollection> {
    let mut symbols = Symbols::collect(sources)?;
    symbols.find_open_schemes();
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

/// What an expression can refer to.
#[derive(Default)]
struct Scope<'a> {
    /// The fields that are always serialized before the current position, the calculated
    /// variables and the parameters.
    always: HashMap<&'a str, &'a ast::Type>,
    /// The fields and variables of the conditional blocks before the current position. Only
    /// variables can refer to them. Several branches can have the same name.
    sometimes: HashMap<&'a str, Vec<&'a ast::Type>>,
    /// The scheme with the expression.
    scheme: &'a str,
}

/// What parameters and variables look like to the expressions that use them.
static NUMBER: ast::Type = ast::Type {
    kind: TypeKind::Integer(IntegerType {
        bits: 64,
        signed: true,
        endian: Endian::Big,
    }),
    pos: Pos { line: 1, column: 1 },
};

/// Where an expression stands. This decides what it can refer to.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Condition,
    /// The calculation of a variable.
    Variable,
    /// Whether it belongs to the type of an array element.
    Size(Element),
    /// The size of a bit type.
    Width(Element),
    Argument(Element),
}

/// Whether something belongs to the type of an array element, which has an index.
type Element = bool;

struct Symbols<'a> {
    schemes: HashMap<&'a str, SchemeSymbol<'a>>,
    enums: HashMap<&'a str, &'a ast::Enum>,
    /// The schemes that can reach to the end of the data, so nothing can follow them.
    open: HashSet<&'a str>,
}

struct SchemeSymbol<'a> {
    definition: &'a ast::Scheme,
    /// The fields and variables outside of any conditional.
    fields: Scope<'a>,
}

impl<'a> Symbols<'a> {
    fn collect(sources: &'a [Source]) -> Result<Self> {
        let mut symbols = Self {
            schemes: HashMap::new(),
            enums: HashMap::new(),
            open: HashSet::new(),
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
                            ast::Item::Variable(v) => Some((v.name.text.as_str(), &NUMBER)),
                            ast::Item::Conditional(_) | ast::Item::Endian(_) => None,
                        });
                        let symbol = SchemeSymbol {
                            definition: scheme,
                            fields: Scope {
                                always: fields.collect(),
                                sometimes: HashMap::new(),
                                scheme: &scheme.name.text,
                            },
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

    fn find_open_schemes(&mut self) {
        // The schemes that are open if a scheme is, because it is in their fields.
        let mut outer: HashMap<&str, Vec<&'a str>> = HashMap::new();
        let mut found = Vec::new();
        for (name, symbol) in &self.schemes {
            let mut bodies = vec![&symbol.definition.body];
            while let Some(body) = bodies.pop() {
                for item in body {
                    match item {
                        ast::Item::Field(field) if field.offset.is_none() => {
                            if let TypeKind::Named(inner, _) = &field.ty.kind {
                                outer.entry(inner).or_default().push(name);
                            } else if self.is_open(&field.ty) {
                                found.push(*name);
                            }
                        }
                        ast::Item::Field(_) | ast::Item::Variable(_) | ast::Item::Endian(_) => {}
                        ast::Item::Conditional(branches) => {
                            bodies.extend(branches.iter().map(|b| &b.body));
                        }
                    }
                }
            }
        }
        while let Some(name) = found.pop() {
            if self.open.insert(name) {
                found.extend(outer.get(name).into_iter().flatten());
            }
        }
    }

    /// Whether this is a bit type, a packed scheme or an array of them, which has no end that
    /// data could show.
    fn is_bits(&self, ty: &ast::Type) -> bool {
        match &ty.kind {
            TypeKind::Bit { .. }
            | TypeKind::SizedBit { .. }
            | TypeKind::Unary
            | TypeKind::Rice { .. } => true,
            TypeKind::Array { element, .. } => self.is_bits(element),
            TypeKind::Named(name, _) => {
                let scheme = self.schemes.get(name.as_str());
                scheme.is_some_and(|scheme| scheme.definition.packed)
            }
            _ => false,
        }
    }

    /// Whether a value of this type reaches to the end of the data.
    fn is_open(&self, ty: &ast::Type) -> bool {
        match &ty.kind {
            TypeKind::Array { size, .. } | TypeKind::String { size, .. } => {
                matches!(size, ast::Size::Rest)
            }
            TypeKind::Named(name, _) => self.open.contains(name.as_str()),
            _ => false,
        }
    }

    fn definition(&self, definition: &'a Definition, schema: &mut SchemaCollection) -> Result<()> {
        match definition {
            Definition::Scheme(scheme) => {
                let mut used = HashSet::new();
                let mut scope = Scope {
                    scheme: &scheme.name.text,
                    ..Scope::default()
                };
                for parameter in &scheme.parameters {
                    if !used.insert(parameter.text.as_str()) {
                        let message = format!("parameter `{}` is already defined", parameter.text);
                        return Err(Error::schema(parameter.pos, message));
                    }
                    scope.always.insert(&parameter.text, &NUMBER);
                }
                check_field_names(&scheme.body, &mut used, &mut Vec::new())?;
                let parameters = scheme.parameters.iter().map(|p| p.text.clone());
                schema.schemes.push(Scheme {
                    name: scheme.name.text.clone(),
                    parameters: parameters.collect(),
                    packed: scheme.packed,
                    body: self.body(&scheme.body, &mut scope, &mut false, &mut Vec::new())?,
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

    /// `at_end` tells whether something before this point reaches to the end of the data.
    /// Adds the names of all fields and variables to `declared`.
    fn body(
        &self,
        items: &'a [ast::Item],
        scope: &mut Scope<'a>,
        at_end: &mut bool,
        declared: &mut Vec<(&'a str, &'a ast::Type)>,
    ) -> Result<Body> {
        let mut body = Body::default();
        let mut added = Vec::new();
        let mut in_branches = Vec::new();
        for item in items {
            match item {
                ast::Item::Variable(variable) => {
                    let name = &variable.name.text;
                    body.items.push(Item::Variable(Variable {
                        name: name.clone(),
                        value: self.operand(&variable.value, scope, Place::Variable)?,
                    }));
                    scope.always.insert(name, &NUMBER);
                    added.push((name.as_str(), &NUMBER));
                }
                ast::Item::Field(field) => {
                    let name = &field.name.text;
                    let offset = match &field.offset {
                        Some(e) => Some(self.operand(e, scope, Place::Size(false))?),
                        None if *at_end => {
                            let message = format!(
                                "`{name}` can never be read, because something before it reaches \
                                 to the end of the data"
                            );
                            return Err(Error::schema(field.name.pos, message));
                        }
                        None => {
                            *at_end = self.is_open(&field.ty);
                            None
                        }
                    };
                    let ty = self.field_type(&field.ty, scope, false)?;
                    if field.constant && matches!(ty, Type::Float { .. }) {
                        let message = "a float cannot be a constant";
                        return Err(Error::schema(field.ty.pos, message));
                    }
                    if field.default.is_some()
                        && matches!(ty, Type::SizedBit { .. } | Type::Unary | Type::Rice { .. })
                    {
                        let message = "this type cannot be a constant or have a default value";
                        return Err(Error::schema(field.ty.pos, message));
                    }
                    let default = match &field.default {
                        Some(value) => Some(self.default(&ty, value)?),
                        None => None,
                    };
                    scope.always.insert(name, &field.ty);
                    added.push((name.as_str(), &field.ty));
                    let name = name.clone();
                    body.items.push(Item::Field(Field {
                        name,
                        ty,
                        default,
                        constant: field.constant,
                        offset,
                    }));
                }
                ast::Item::Endian(endian) => body.items.push(Item::Endian(*endian)),
                ast::Item::Conditional(branches) => {
                    let before = *at_end;
                    let mut in_chain = Vec::new();
                    let mut conditional = Conditional {
                        branches: Vec::new(),
                    };
                    for branch in branches {
                        let condition = match &branch.condition {
                            Some(condition) => Some(self.condition(condition, scope)?),
                            None => None,
                        };
                        let mut branch_at_end = before;
                        let body =
                            self.body(&branch.body, scope, &mut branch_at_end, &mut in_chain)?;
                        *at_end |= branch_at_end;
                        conditional
                            .branches
                            .push(ConditionalBlock { condition, body });
                    }
                    // What one branch declares cannot be there in another one, so this is only
                    // added now.
                    for &(name, ty) in &in_chain {
                        scope.sometimes.entry(name).or_default().push(ty);
                    }
                    in_branches.extend(in_chain);
                    body.items.push(Item::Conditional(conditional));
                }
            }
        }
        // What a branch declares may be absent, so only variables can use it after the branch.
        for (name, _) in &added {
            scope.always.remove(name);
        }
        for (name, _) in &in_branches {
            scope.sometimes.remove(name);
        }
        declared.extend(added);
        declared.extend(in_branches);
        Ok(body)
    }

    fn field_type(&self, ty: &ast::Type, scope: &Scope<'a>, in_array: Element) -> Result<Type> {
        Ok(match &ty.kind {
            TypeKind::Integer(integer) => Type::Integer(*integer),
            TypeKind::Varint(varint) => Type::Varint(*varint),
            &TypeKind::Float { bits, endian } => Type::Float { bits, endian },
            &TypeKind::Bit { bits } => Type::Bit { bits },
            TypeKind::SizedBit { signed, size } => {
                let size = self.size(size, scope, Place::Width(in_array))?;
                match size {
                    Size::Fixed(bits @ 1..=64) if !signed => Type::Bit { bits: bits as u8 },
                    Size::Fixed(0 | 65..) => {
                        let message = "the size of a bit type must be 1 to 64";
                        return Err(Error::schema(ty.pos, message));
                    }
                    size => Type::SizedBit {
                        signed: *signed,
                        size,
                    },
                }
            }
            TypeKind::Unary => Type::Unary,
            TypeKind::Rice { size } => {
                let size = self.size(size, scope, Place::Width(in_array))?;
                if matches!(size, Size::Fixed(64..)) {
                    let message = "the size of a Rice code must be 0 to 63";
                    return Err(Error::schema(ty.pos, message));
                }
                Type::Rice { size }
            }
            TypeKind::Named(name, arguments) => {
                let scheme = self.schemes.get(name.as_str());
                let parameters = scheme.map_or(0, |s| s.definition.parameters.len());
                if (scheme.is_some() || self.enums.contains_key(name.as_str()))
                    && arguments.len() != parameters
                {
                    let message = format!(
                        "`{name}` has {parameters} parameters, but {} are given",
                        arguments.len()
                    );
                    return Err(Error::schema(ty.pos, message));
                }
                if scheme.is_some() {
                    let arguments = arguments.iter();
                    let arguments =
                        arguments.map(|e| self.operand(e, scope, Place::Argument(in_array)));
                    Type::Scheme {
                        name: name.clone(),
                        arguments: arguments.collect::<Result<_>>()?,
                    }
                } else if self.enums.contains_key(name.as_str()) {
                    Type::Enum(name.clone())
                } else {
                    return Err(Error::schema(ty.pos, format!("unknown type `{name}`")));
                }
            }
            TypeKind::Array { element, size } => {
                let fail = |message: &str| Err(Error::schema(element.pos, message));
                if matches!(element.kind, TypeKind::Sized { .. }) {
                    return fail("`sized` cannot be the element of an array; put it in a scheme");
                }
                if self.is_open(element) {
                    return fail("the elements of an array cannot reach to the end of the data");
                }
                if matches!(size, ast::Size::Rest) && self.is_bits(element) {
                    return fail("an array of a bit type needs a size");
                }
                let size = match size {
                    ast::Size::Until(condition) => {
                        let TypeKind::Named(name, _) = &element.kind else {
                            return fail("the elements of an array with `until` must be schemes");
                        };
                        // Unknown types are reported below.
                        let fields = self.schemes.get(name.as_str()).map(|s| &s.fields);
                        let Some(fields) = fields else {
                            self.field_type(element, scope, true)?;
                            return fail("the elements of an array with `until` must be schemes");
                        };
                        Size::Until(Box::new(self.condition(condition, fields)?))
                    }
                    size => self.size(size, scope, Place::Size(in_array))?,
                };
                Type::Array {
                    element: Box::new(self.field_type(element, scope, true)?),
                    size,
                }
            }
            TypeKind::String { encoding, size } => {
                let fixed = self.size(size, scope, Place::Size(in_array))?;
                if let (Size::Fixed(bytes), ast::Size::Expression(_, pos)) = (&fixed, size) {
                    if *encoding != Encoding::Utf8 && bytes % 2 != 0 {
                        return Err(Error::schema(
                            *pos,
                            "the size of a UTF-16 string must be even",
                        ));
                    }
                }
                Type::String {
                    encoding: *encoding,
                    size: fixed,
                }
            }
            TypeKind::Sized { inner, size } => {
                if matches!(inner.kind, TypeKind::Sized { .. }) {
                    let message = "`sized` cannot stand inside another `sized`";
                    return Err(Error::schema(inner.pos, message));
                }
                Type::Sized {
                    inner: Box::new(self.field_type(inner, scope, in_array)?),
                    size: self.size(size, scope, Place::Size(in_array))?,
                }
            }
        })
    }

    fn size(&self, size: &ast::Size, scope: &Scope<'a>, place: Place) -> Result<Size> {
        if let Some(size) = fixed_size(size)? {
            return Ok(Size::Fixed(size));
        }
        let e = match size {
            ast::Size::Expression(e, _) => e,
            ast::Size::Rest => return Ok(Size::Rest),
            ast::Size::UntilZero => return Ok(Size::UntilZero),
            ast::Size::Until(_) => unreachable!("only arrays have `until (condition)`"),
        };
        Ok(match self.operand(e, scope, place)? {
            Operand::Field(field) => Size::Field(field),
            Operand::Element(element) => Size::Element(element),
            Operand::Function(function) => Size::Function(function),
            Operand::Count(array) => Size::Count(array),
            Operand::Expression(e) => Size::Expression(e),
            Operand::Integer(_)
            | Operand::EnumMember(_)
            | Operand::Number(_)
            | Operand::Previous(_)
            | Operand::Choice(_) => {
                unreachable!("sizes without references are fixed, and have no choices")
            }
        })
    }

    fn condition(&self, condition: &ast::Expr, scope: &Scope<'a>) -> Result<Expression> {
        match self.operand(condition, scope, Place::Condition)? {
            Operand::Expression(e) => Ok(*e),
            _ => unreachable!("the parser only makes binary conditions"),
        }
    }

    /// Follows a path from the scope. Returns the types that the field can have, which are
    /// several if branches have the same name. There are none when the first name is not
    /// there.
    fn lookup(
        &self,
        path: &ast::Path,
        scope: &Scope<'a>,
        place: Place,
    ) -> Result<Vec<&'a ast::Type>> {
        let name = path.segments[0].as_str();
        let first = match (scope.always.get(name), scope.sometimes.get(name)) {
            (Some(ty), _) => std::slice::from_ref(ty),
            (None, Some(types)) if place == Place::Variable => types,
            _ => &[],
        };
        let types = first.iter().map(|ty| self.follow(path, ty));
        types.collect()
    }

    /// Follows a path after its first name, whose type is `ty`.
    fn follow(&self, path: &ast::Path, mut ty: &'a ast::Type) -> Result<&'a ast::Type> {
        for (i, segment) in path.segments.iter().enumerate().skip(1) {
            let scheme = match &unwrap_sized(ty).kind {
                TypeKind::Named(name, _) => self.schemes.get(name.as_str()),
                _ => None,
            };
            let parent = path.segments[..i].join(".");
            let Some(scheme) = scheme else {
                let message = format!("`{parent}` is not a scheme, so it has no `{segment}`");
                return Err(Error::schema(path.pos, message));
            };
            let Some(field) = scheme.fields.always.get(segment.as_str()) else {
                let message = format!("`{parent}` has no unconditional field `{segment}`");
                return Err(Error::schema(path.pos, message));
            };
            ty = field;
        }
        Ok(ty)
    }

    fn operand(&self, e: &ast::Expr, scope: &Scope<'a>, place: Place) -> Result<Operand> {
        // Every operator can be a level of the recursion, so the other cases, which need more
        // of the stack, are not in this function.
        let mut first = e;
        let mut chain = Vec::new();
        while let ast::Expr::Binary(left, op, right) = first {
            chain.push((*op, &**right));
            first = left;
        }
        let mut result = self.single_operand(first, scope, place);
        while let (Ok(left), Some((op, right))) = (&mut result, chain.pop()) {
            let left = std::mem::replace(left, Operand::Integer(0));
            result = self.binary(left, op, right, scope, place);
        }
        result
    }

    #[inline(never)]
    fn binary(
        &self,
        left: Operand,
        op: Operator,
        right: &ast::Expr,
        scope: &Scope<'a>,
        place: Place,
    ) -> Result<Operand> {
        let right = self.operand(right, scope, place)?;
        Ok(Operand::Expression(Box::new(Expression {
            left,
            op,
            right,
        })))
    }

    /// Like [`operand`](Self::operand), for everything but an operator with two sides.
    #[inline(never)]
    fn single_operand(&self, e: &ast::Expr, scope: &Scope<'a>, place: Place) -> Result<Operand> {
        let path = match e {
            ast::Expr::Binary(..) => return self.operand(e, scope, place),
            ast::Expr::Integer(value) => return Ok(Operand::Integer(*value)),
            ast::Expr::Function(function, pos) => {
                let fail = |message: &str| Err(Error::schema(*pos, message));
                return match (function, place) {
                    (Function::Remaining | Function::End, Place::Variable) => {
                        fail("`remaining()` and `end()` cannot be in the calculation of a variable")
                    }
                    (
                        Function::Index,
                        Place::Size(true) | Place::Width(true) | Place::Argument(true),
                    ) => Ok(Operand::Function(*function)),
                    (Function::Index, _) => {
                        fail("`index()` needs to be in the type of the elements of an array")
                    }
                    // When writing, the end is not known before everything is written.
                    (_, Place::Argument(_)) => {
                        fail("`remaining()` and `end()` cannot be in an argument")
                    }
                    (_, Place::Width(_)) => {
                        fail("`remaining()` and `end()` cannot be in the size of a bit type")
                    }
                    _ => Ok(Operand::Function(*function)),
                };
            }
            ast::Expr::Count(array) => return self.count(array, scope, place),
            ast::Expr::Previous(parts, pos) => {
                if place != Place::Variable {
                    let message =
                        "`previous()` can only be in the calculation of a variable (`let`)";
                    return Err(Error::schema(*pos, message));
                }
                return self.previous(&parts.0, &parts.1, scope);
            }
            ast::Expr::Number(text, base, pos) => {
                if place != Place::Variable {
                    let message = "`number()` can only be in the calculation of a variable (`let`)";
                    return Err(Error::schema(*pos, message));
                }
                let types = self.lookup(text, scope, place)?;
                if types.is_empty() {
                    return Err(unknown_field(text, place));
                }
                let is_text =
                    |ty: &&ast::Type| matches!(unwrap_sized(ty).kind, TypeKind::String { .. });
                if !types.iter().all(is_text) {
                    let message = format!("`{}` is not a string", text.segments.join("."));
                    return Err(Error::schema(text.pos, message));
                }
                return Ok(Operand::Number(TextNumber {
                    text: FieldReference {
                        segments: text.segments.clone(),
                    },
                    base: *base,
                }));
            }
            ast::Expr::Choice(parts) => {
                let [condition, then, otherwise] = &**parts;
                return Ok(Operand::Choice(Box::new(Choice {
                    condition: self.operand(condition, scope, place)?,
                    then: self.operand(then, scope, place)?,
                    otherwise: self.operand(otherwise, scope, place)?,
                })));
            }
            ast::Expr::Element(element) => {
                return self
                    .element(element, scope, place)
                    .map(|e| Operand::Element(Box::new(e)));
            }
            ast::Expr::Path(path) => path,
        };
        let types = self.lookup(path, scope, place)?;
        if !types.is_empty() {
            for ty in types {
                self.check_usable(ty, path, &path.segments.join("."), place)?;
            }
            return Ok(Operand::Field(FieldReference {
                segments: path.segments.clone(),
            }));
        }
        if !matches!(place, Place::Condition | Place::Variable)
            || !self.enums.contains_key(path.segments[0].as_str())
        {
            return Err(unknown_field(path, place));
        }
        self.enum_member(path).map(Operand::EnumMember)
    }

    fn count(&self, array: &ast::Path, scope: &Scope<'a>, place: Place) -> Result<Operand> {
        let types = self.lookup(array, scope, place)?;
        if types.is_empty() {
            return Err(unknown_field(array, place));
        }
        let is_array = |ty: &&ast::Type| matches!(unwrap_sized(ty).kind, TypeKind::Array { .. });
        if !types.iter().all(is_array) {
            let message = format!("`{}` is not an array", array.segments.join("."));
            return Err(Error::schema(array.pos, message));
        }
        Ok(Operand::Count(FieldReference {
            segments: array.segments.clone(),
        }))
    }

    fn previous(&self, field: &ast::Path, first: &ast::Expr, scope: &Scope<'a>) -> Result<Operand> {
        let own = &self.schemes[scope.scheme].fields;
        let Some(ty) = self.lookup(field, own, Place::Variable)?.pop() else {
            let message = format!(
                "scheme `{}` has no unconditional field or variable `{}`",
                scope.scheme, field.segments[0]
            );
            return Err(Error::schema(field.pos, message));
        };
        self.check_usable(ty, field, &field.segments.join("."), Place::Variable)?;
        Ok(Operand::Previous(Box::new(Previous {
            field: FieldReference {
                segments: field.segments.clone(),
            },
            first: self.operand(first, scope, Place::Variable)?,
        })))
    }

    fn element(
        &self,
        e: &ast::Element,
        scope: &Scope<'a>,
        place: Place,
    ) -> Result<ElementReference> {
        let types = self.lookup(&e.array, scope, place)?;
        if types.is_empty() {
            return Err(unknown_field(&e.array, place));
        }
        for ty in types {
            self.check_element(e, ty, place)?;
        }
        if let Some(pos) = measured(&e.index) {
            let message = "`remaining()` and `end()` cannot be in the index of an element";
            return Err(Error::schema(pos, message));
        }
        let reference = |path: &ast::Path| FieldReference {
            segments: path.segments.clone(),
        };
        Ok(ElementReference {
            array: reference(&e.array),
            index: self.operand(&e.index, scope, place)?,
            member: e.member.as_ref().map(reference),
        })
    }

    /// Checks that `ty` is an array with elements that `e` can refer to.
    fn check_element(&self, e: &ast::Element, ty: &'a ast::Type, place: Place) -> Result<()> {
        let fail = |message: String| Err(Error::schema(e.array.pos, message));
        let name = e.array.segments.join(".");
        let TypeKind::Array { element, .. } = &unwrap_sized(ty).kind else {
            return fail(format!("`{name}` is not an array"));
        };
        let mut ty = &**element;
        let mut text = format!("{name}[...]");
        if let Some(member) = &e.member {
            let scheme = match &ty.kind {
                TypeKind::Named(name, _) => self.schemes.get(name.as_str()),
                _ => None,
            };
            let Some(scheme) = scheme else {
                return fail(format!("the elements of `{name}` are not schemes"));
            };
            let Some(field) = self.lookup(member, &scheme.fields, place)?.pop() else {
                let member = &member.segments[0];
                return fail(format!(
                    "the elements of `{name}` have no unconditional field `{member}`"
                ));
            };
            ty = field;
            text = format!("{text}.{}", member.segments.join("."));
        }
        self.check_usable(ty, &e.array, &text, place)
    }

    /// Checks that an expression can calculate with a field. `name` is how messages call it.
    fn check_usable(
        &self,
        ty: &ast::Type,
        path: &ast::Path,
        name: &str,
        place: Place,
    ) -> Result<()> {
        let usable = match &ty.kind {
            TypeKind::Integer(_)
            | TypeKind::Varint(_)
            | TypeKind::Bit { .. }
            | TypeKind::SizedBit { .. }
            | TypeKind::Unary
            | TypeKind::Rice { .. } => true,
            TypeKind::Named(name, _) => {
                !matches!(place, Place::Size(_) | Place::Width(_))
                    && self.enums.contains_key(name.as_str())
            }
            _ => false,
        };
        if usable {
            return Ok(());
        }
        let message = match place {
            Place::Condition => {
                format!("`{name}` is not an integer or an enum, so a condition cannot use it")
            }
            Place::Size(_) | Place::Width(_) => format!("`{name}` is not an integer field"),
            Place::Variable | Place::Argument(_) => {
                format!("`{name}` is not an integer or an enum")
            }
        };
        Err(Error::schema(path.pos, message))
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
        if matches!(
            ty,
            Type::Scheme { .. } | Type::Array { .. } | Type::Sized { .. }
        ) {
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
            (Type::Varint(t), ValueKind::Integer(v)) => integer(*v, t.min(), t.max()),
            (Type::Bit { bits }, ValueKind::Integer(v)) => integer(*v, 0, (1 << bits) - 1),
            (Type::SizedBit { signed, size }, ValueKind::Integer(v)) => match (signed, size) {
                (true, Size::Fixed(bits)) => integer(*v, -(1 << (bits - 1)), (1 << (bits - 1)) - 1),
                (true, _) => integer(*v, i64::MIN.into(), i64::MAX.into()),
                (false, _) => integer(*v, 0, u64::MAX.into()),
            },
            (Type::Unary, ValueKind::Integer(v)) => integer(*v, 0, u64::MAX.into()),
            (Type::Rice { .. }, ValueKind::Integer(v)) => {
                integer(*v, i64::MIN.into(), i64::MAX.into())
            }
            (Type::Bit { bits: 1 }, ValueKind::Bool(v)) => Ok(Value::Integer(i128::from(*v))),
            (Type::Float { bits, .. }, ValueKind::Integer(_) | ValueKind::Float(_)) => {
                let v = match value.kind {
                    ValueKind::Integer(v) => v as f64,
                    ValueKind::Float(v) => v,
                    _ => unreachable!("only numbers reach this arm"),
                };
                let fits = match bits {
                    16 => float16::from_f64(v).is_some(),
                    32 => (v as f32).is_finite(),
                    _ => true,
                };
                if !fits {
                    return fail(format!("{v} is out of range for a {bits}-bit float"));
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
                if has_variable(&self.schemes[scheme].definition.body, &name.text) {
                    let message = format!("`{}` is calculated, so it cannot be set", name.text);
                    return Err(Error::schema(name.pos, message));
                }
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
                if let Some(size) = fixed_size(size)? {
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
            (TypeKind::Sized { inner, .. }, _) => self.value(inner, value),
            (TypeKind::Named(name, _), ValueKind::Map(values))
                if self.schemes.contains_key(name.as_str()) =>
            {
                Ok(Value::Scheme(self.scheme_values(name, values)?))
            }
            _ => self.scalar(&self.value_type(ty), value),
        }
    }

    /// The model type of a field that was already checked, as far as `scalar` needs it.
    fn value_type(&self, ty: &ast::Type) -> Type {
        // Only a fixed size matters to `scalar`.
        let size = |size: &ast::Size| match fixed_size(size) {
            Ok(Some(size)) => Size::Fixed(size),
            _ => Size::Rest,
        };
        match &ty.kind {
            TypeKind::Integer(integer) => Type::Integer(*integer),
            TypeKind::Varint(varint) => Type::Varint(*varint),
            &TypeKind::Float { bits, endian } => Type::Float { bits, endian },
            &TypeKind::Bit { bits } => Type::Bit { bits },
            TypeKind::SizedBit { signed, size: s } => match (signed, size(s)) {
                // A size that is not valid is reported for the scheme.
                (false, Size::Fixed(bits)) => Type::Bit {
                    bits: bits.clamp(1, 64) as u8,
                },
                (true, Size::Fixed(bits)) => Type::SizedBit {
                    signed: true,
                    size: Size::Fixed(bits.clamp(1, 64)),
                },
                (_, size) => Type::SizedBit {
                    signed: *signed,
                    size,
                },
            },
            TypeKind::Unary => Type::Unary,
            TypeKind::Rice { size: s } => Type::Rice { size: size(s) },
            TypeKind::Named(name, _) if self.enums.contains_key(name.as_str()) => {
                Type::Enum(name.clone())
            }
            TypeKind::Named(name, _) => Type::Scheme {
                name: name.clone(),
                arguments: Vec::new(),
            },
            TypeKind::Sized { inner, size: s } => Type::Sized {
                inner: Box::new(self.value_type(inner)),
                size: size(s),
            },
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
                    let TypeKind::Named(name, _) = &ty.kind else {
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
        ast::Item::Field(field) => Some(unwrap_sized(&field.ty)),
        ast::Item::Variable(_) | ast::Item::Conditional(_) | ast::Item::Endian(_) => None,
    });
    let unwrapped = fields.filter_map(|mut ty| {
        while let TypeKind::Array { element, size } = &ty.kind {
            // An array with `until` has at least one element.
            if !matches!(size, ast::Size::Until(_)) && !matches!(fixed_size(size), Ok(Some(_))) {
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
            ast::Item::Variable(_) | ast::Item::Endian(_) => {}
            ast::Item::Conditional(branches) => {
                for branch in branches {
                    all_fields(&branch.body, fields);
                }
            }
        }
    }
}

/// Whether a calculated variable has this name, also in conditional blocks.
fn has_variable(items: &[ast::Item], name: &str) -> bool {
    items.iter().any(|item| match item {
        ast::Item::Variable(variable) => variable.name.text == name,
        ast::Item::Field(_) | ast::Item::Endian(_) => false,
        ast::Item::Conditional(branches) => branches.iter().any(|b| has_variable(&b.body, name)),
    })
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
            ast::Item::Field(ast::Field { name, .. })
            | ast::Item::Variable(ast::Variable { name, .. }) => {
                if !used.insert(&name.text) {
                    let message = format!("field `{}` is already defined", name.text);
                    return Err(Error::schema(name.pos, message));
                }
                added.push(&name.text);
            }
            ast::Item::Endian(_) => {}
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

/// Where an expression uses the end of the data.
fn measured(e: &ast::Expr) -> Option<Pos> {
    match e {
        ast::Expr::Function(Function::Remaining | Function::End, pos) => Some(*pos),
        ast::Expr::Binary(left, _, right) => measured(left).or_else(|| measured(right)),
        ast::Expr::Element(element) => measured(&element.index),
        ast::Expr::Choice(parts) => parts.iter().find_map(measured),
        _ => None,
    }
}

/// The result of an expression without references.
fn constant(e: &ast::Expr) -> Option<std::result::Result<i128, &'static str>> {
    match e {
        ast::Expr::Integer(value) => Some(Ok(*value)),
        ast::Expr::Path(_)
        | ast::Expr::Element(_)
        | ast::Expr::Function(..)
        | ast::Expr::Number(..)
        | ast::Expr::Count(_)
        | ast::Expr::Previous(..)
        // Only conditions and variables have choices, and those are not calculated here.
        | ast::Expr::Choice(_) => None,
        ast::Expr::Binary(left, op, right) => {
            let (left, right) = (constant(left)?, constant(right)?);
            Some(left.and_then(|left| right.and_then(|right| op.apply(left, right))))
        }
    }
}

/// The value of a size that does not depend on the data.
fn fixed_size(size: &ast::Size) -> Result<Option<u64>> {
    let ast::Size::Expression(e, pos) = size else {
        return Ok(None);
    };
    let message = match constant(e) {
        None => return Ok(None),
        Some(Err(problem)) => problem,
        Some(Ok(value)) if value < 0 => "the size is negative",
        Some(Ok(value)) => match u64::try_from(value) {
            Ok(value) => return Ok(Some(value)),
            Err(_) => "the size is too large",
        },
    };
    Err(Error::schema(*pos, message))
}

/// The inner type of a region, or the type itself.
fn unwrap_sized(ty: &ast::Type) -> &ast::Type {
    match &ty.kind {
        TypeKind::Sized { inner, .. } => inner,
        _ => ty,
    }
}

fn unknown_field(path: &ast::Path, place: Place) -> Error {
    let name = &path.segments[0];
    let message = match place {
        Place::Variable => format!("there is no field `{name}` before this point"),
        _ => format!("no field `{name}` is always serialized before this point"),
    };
    Error::schema(path.pos, message)
}

fn describe(ty: &Type) -> String {
    match ty {
        Type::Integer(_)
        | Type::Varint(_)
        | Type::Bit { .. }
        | Type::SizedBit { .. }
        | Type::Unary
        | Type::Rice { .. } => "an integer".to_string(),
        Type::Float { .. } => "a number".to_string(),
        Type::Enum(name) => format!("a member of enum `{name}` or an integer"),
        Type::String { .. } => "a string".to_string(),
        Type::Array { .. } => "a list in `[ ]`".to_string(),
        Type::Scheme { name, .. } => format!("the fields of `{name}` in `{{ }}`"),
        Type::Sized { inner, .. } => describe(inner),
    }
}
