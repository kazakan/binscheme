//! Compiles the schema model into plans that refer to names, schemes and earlier
//! values by number.

use std::collections::HashMap;

use crate::model::{
    Body, Conditional, Encoding, Endian, Expression, FieldReference, IntegerType, Item, Operand,
    Operator, SchemaCollection, Size, Type, Value,
};

/// An index into [`Program::names`].
pub type NameId = usize;
/// The position of an enum in the schema.
pub type EnumId = usize;

/// A schema compiled for reading and writing.
#[derive(Debug)]
pub struct Program {
    pub(super) schemes: Vec<SchemePlan>,
    pub(super) enums: Vec<EnumPlan>,
    names: Vec<String>,
    scheme_ids: HashMap<String, usize>,
}

#[derive(Debug)]
pub(super) struct SchemePlan {
    pub name: String,
    pub body: Vec<Node>,
    /// How many values of this scheme are needed later by sizes and conditions. Each
    /// has a slot while the scheme is read or written.
    pub slots: usize,
    /// The fields with a dynamic size, for computing size fields when writing.
    pub sized: Vec<SizedField>,
    /// A lower bound of the bytes the scheme takes.
    pub min_size: u64,
}

#[derive(Debug)]
pub(super) struct EnumPlan {
    pub name: String,
    pub members: Vec<(String, i128)>,
    /// The first member with each value.
    pub by_value: HashMap<i128, usize>,
}

#[derive(Debug)]
pub(super) enum Node {
    Field(FieldPlan),
    Conditional(Vec<Branch>),
}

#[derive(Debug)]
pub(super) struct Branch {
    pub condition: Option<Condition>,
    pub body: Vec<Node>,
}

#[derive(Debug)]
pub(super) enum Condition {
    Constant(i128),
    Slot(usize),
    Binary(Box<Condition>, Operator, Box<Condition>),
}

impl Condition {
    /// Comparisons and logical operators give 1 or 0, and any other value than 0 is true.
    pub fn evaluate(&self, slots: &[i128]) -> i128 {
        let (left, op, right) = match self {
            Self::Constant(value) => return *value,
            Self::Slot(slot) => return slots[*slot],
            Self::Binary(left, op, right) => (left.evaluate(slots), op, right),
        };
        let right = || right.evaluate(slots);
        i128::from(match op {
            Operator::Or => left != 0 || right() != 0,
            Operator::And => left != 0 && right() != 0,
            Operator::Eq => left == right(),
            Operator::Ne => left != right(),
            Operator::Lt => left < right(),
            Operator::Le => left <= right(),
            Operator::Gt => left > right(),
            Operator::Ge => left >= right(),
        })
    }
}

/// The body of the branch that applies, if any.
pub(super) fn active<'a>(branches: &'a [Branch], slots: &[i128]) -> &'a [Node] {
    let branch = branches.iter().find(|branch| match &branch.condition {
        Some(condition) => condition.evaluate(slots) != 0,
        None => true,
    });
    branch.map_or(&[], |branch| &branch.body)
}

#[derive(Debug)]
pub(super) struct FieldPlan {
    pub name: NameId,
    pub ty: TypePlan,
    pub default: Option<Value>,
    /// The slot for the value of an integer, bit or enum field.
    pub slot: Option<usize>,
    /// For a scheme field: pairs of a slot in that scheme and a slot in this one.
    pub exports: Vec<(usize, usize)>,
}

#[derive(Debug, Clone)]
pub(super) enum TypePlan {
    Integer(IntegerType),
    Float {
        bits: u8,
        endian: Endian,
    },
    Bit(BitPlan),
    Scheme(usize),
    Enum(EnumId, IntegerType),
    Array {
        element: Box<TypePlan>,
        size: SizePlan,
    },
    String {
        encoding: Encoding,
        size: SizePlan,
    },
}

#[derive(Debug, Clone, Copy)]
pub(super) struct BitPlan {
    pub bits: u8,
    /// How far the value is shifted left in its byte.
    pub shift: u8,
    /// Whether the field starts a new byte.
    pub first: bool,
}

#[derive(Debug, Clone)]
pub(super) enum SizePlan {
    Fixed(u64),
    /// The slot and the path of the size field.
    Slot(usize, String),
}

#[derive(Debug)]
pub(super) struct SizedField {
    pub name: NameId,
    pub ty: TypePlan,
    /// The default of a string that is always there.
    pub default: Option<String>,
}

impl Program {
    /// Compiles a schema that [`load`](crate::load) or [`parse_str`](crate::parse_str)
    /// returned. Panics when its parts were replaced so that names no longer resolve.
    pub fn new(schema: &SchemaCollection) -> Self {
        let mut compiler = Compiler::new(schema);
        let bodies = schema.schemes.iter().enumerate();
        let bodies: Vec<_> = bodies
            .map(|(id, scheme)| compiler.scheme_body(id, &scheme.body))
            .collect();
        // Later schemes may ask for values of earlier ones, so the slots are only
        // complete now.
        let mut schemes = Vec::new();
        for (id, mut body) in bodies.into_iter().enumerate() {
            let slots = &compiler.slots[id];
            set_slots(&mut body, slots, &mut 0);
            let mut sized = Vec::new();
            sized_fields(&body, true, &mut sized);
            schemes.push(SchemePlan {
                name: compiler.scheme_names[id].to_string(),
                body,
                slots: slots.len(),
                sized,
                min_size: 0,
            });
        }
        set_min_sizes(&mut schemes);
        let enums = schema.enums.iter().map(|e| {
            let mut by_value = HashMap::new();
            for (i, member) in e.values.iter().enumerate() {
                by_value.entry(member.value).or_insert(i);
            }
            EnumPlan {
                name: e.name.clone(),
                members: e.values.iter().map(|m| (m.name.clone(), m.value)).collect(),
                by_value,
            }
        });
        Self {
            enums: enums.collect(),
            schemes,
            names: compiler.names,
            scheme_ids: schema
                .schemes
                .iter()
                .enumerate()
                .map(|(id, s)| (s.name.clone(), id))
                .collect(),
        }
    }

    pub(super) fn scheme(&self, name: &str) -> Option<usize> {
        self.scheme_ids.get(name).copied()
    }

    /// The members of every enum, as pairs of a path like `PacketType.LOGIN` and a
    /// value. An [`EnumId`] is an index into this list.
    pub fn enum_members(&self) -> impl Iterator<Item = Vec<(String, i128)>> + '_ {
        self.enums.iter().map(|e| {
            let members = e.members.iter();
            members
                .map(|(name, value)| (format!("{}.{name}", e.name), *value))
                .collect()
        })
    }

    /// Every field name in the schema. A [`NameId`] is an index into this list.
    pub fn names(&self) -> &[String] {
        &self.names
    }
}

/// A value that is needed later: a field of the scheme, by its number, and for a
/// scheme field the slot in that scheme.
type Need = (usize, Option<usize>);

struct Compiler<'a> {
    schema: &'a SchemaCollection,
    scheme_ids: HashMap<&'a str, usize>,
    scheme_names: Vec<&'a str>,
    enum_ids: HashMap<&'a str, EnumId>,
    /// For each scheme, its unconditional fields with their numbers and types.
    fields: Vec<HashMap<&'a str, (usize, &'a Type)>>,
    /// For each scheme, the slot of each need.
    slots: Vec<HashMap<Need, usize>>,
    names: Vec<String>,
    name_ids: HashMap<&'a str, NameId>,
}

type Scope<'a> = HashMap<&'a str, (usize, &'a Type)>;

impl<'a> Compiler<'a> {
    fn new(schema: &'a SchemaCollection) -> Self {
        let scheme_names: Vec<_> = schema.schemes.iter().map(|s| s.name.as_str()).collect();
        let fields = schema.schemes.iter().map(|scheme| {
            let mut fields = HashMap::new();
            let mut number = 0;
            for item in &scheme.body.items {
                match item {
                    Item::Field(field) => {
                        fields.insert(field.name.as_str(), (number, &field.ty));
                        number += 1;
                    }
                    Item::Conditional(conditional) => number += count_fields(conditional),
                }
            }
            fields
        });
        let enums = schema.enums.iter().enumerate();
        Self {
            schema,
            scheme_ids: scheme_names
                .iter()
                .enumerate()
                .map(|(i, &n)| (n, i))
                .collect(),
            enum_ids: enums.map(|(i, e)| (e.name.as_str(), i)).collect(),
            fields: fields.collect(),
            slots: vec![HashMap::new(); scheme_names.len()],
            scheme_names,
            names: Vec::new(),
            name_ids: HashMap::new(),
        }
    }

    fn name(&mut self, name: &'a str) -> NameId {
        *self.name_ids.entry(name).or_insert_with(|| {
            self.names.push(name.to_string());
            self.names.len() - 1
        })
    }

    fn scheme_body(&mut self, scheme: usize, body: &'a Body) -> Vec<Node> {
        self.body(scheme, body, &mut Scope::new(), &mut 0)
    }

    fn body(
        &mut self,
        scheme: usize,
        body: &'a Body,
        scope: &mut Scope<'a>,
        number: &mut usize,
    ) -> Vec<Node> {
        let mut nodes = Vec::new();
        let mut added = Vec::new();
        let mut used_bits = 0;
        for item in &body.items {
            match item {
                Item::Field(field) => {
                    let ty = if let Type::Bit { bits } = field.ty {
                        let first = used_bits == 0;
                        let shift = 8 - used_bits - bits;
                        used_bits = (used_bits + bits) % 8;
                        TypePlan::Bit(BitPlan { bits, shift, first })
                    } else {
                        used_bits = 0;
                        self.field_type(scheme, &field.ty, scope)
                    };
                    scope.insert(&field.name, (*number, &field.ty));
                    added.push(field.name.as_str());
                    *number += 1;
                    nodes.push(Node::Field(FieldPlan {
                        name: self.name(&field.name),
                        ty,
                        default: field.default.clone(),
                        slot: None,
                        exports: Vec::new(),
                    }));
                }
                Item::Conditional(conditional) => {
                    used_bits = 0;
                    let mut branches = Vec::new();
                    for block in &conditional.branches {
                        let condition = block.condition.as_ref();
                        let condition = condition.map(|c| self.condition(scheme, c, scope));
                        let body = self.body(scheme, &block.body, scope, number);
                        branches.push(Branch { condition, body });
                    }
                    nodes.push(Node::Conditional(branches));
                }
            }
        }
        for name in added {
            scope.remove(name);
        }
        nodes
    }

    fn field_type(&mut self, scheme: usize, ty: &Type, scope: &Scope<'a>) -> TypePlan {
        match ty {
            Type::Integer(integer) => TypePlan::Integer(*integer),
            &Type::Float { bits, endian } => TypePlan::Float { bits, endian },
            Type::Bit { .. } => unreachable!("arrays of bit types are rejected by the loader"),
            Type::Scheme(name) => TypePlan::Scheme(self.scheme_ids[name.as_str()]),
            Type::Enum(name) => TypePlan::Enum(
                self.enum_ids[name.as_str()],
                self.schema.enums[name].base_type,
            ),
            Type::Array { element, size } => TypePlan::Array {
                element: Box::new(self.field_type(scheme, element, scope)),
                size: self.size(scheme, size, scope),
            },
            Type::String { encoding, size } => TypePlan::String {
                encoding: *encoding,
                size: self.size(scheme, size, scope),
            },
        }
    }

    fn size(&mut self, scheme: usize, size: &Size, scope: &Scope<'a>) -> SizePlan {
        match size {
            Size::Fixed(size) => SizePlan::Fixed(*size),
            Size::Field(field) => SizePlan::Slot(self.slot(scheme, field, scope), field.path()),
        }
    }

    fn condition(&mut self, scheme: usize, e: &Expression, scope: &Scope<'a>) -> Condition {
        let left = self.operand(scheme, &e.left, scope);
        let right = self.operand(scheme, &e.right, scope);
        Condition::Binary(Box::new(left), e.op, Box::new(right))
    }

    fn operand(&mut self, scheme: usize, operand: &Operand, scope: &Scope<'a>) -> Condition {
        match operand {
            Operand::Expression(e) => self.condition(scheme, e, scope),
            Operand::Field(field) => Condition::Slot(self.slot(scheme, field, scope)),
            Operand::EnumMember(m) => {
                Condition::Constant(self.schema.enums[&m.enum_name].values[&m.member].value)
            }
            Operand::Integer(value) => Condition::Constant(*value),
        }
    }

    /// The slot in `scheme` for the field that a path refers to.
    fn slot(&mut self, scheme: usize, field: &FieldReference, scope: &Scope<'a>) -> usize {
        // The scheme and the field number of every step on the path.
        let (number, mut ty) = scope[field.segments[0].as_str()];
        let mut steps = vec![(scheme, number)];
        for segment in &field.segments[1..] {
            let Type::Scheme(name) = ty else {
                unreachable!(
                    "the loader checks that `{name}` is a scheme",
                    name = field.path()
                );
            };
            let id = self.scheme_ids[name.as_str()];
            let (number, next) = self.fields[id][segment.as_str()];
            steps.push((id, number));
            ty = next;
        }
        let mut inner = None;
        for (scheme, number) in steps.into_iter().rev() {
            let slots = &mut self.slots[scheme];
            let next = slots.len();
            inner = Some(*slots.entry((number, inner)).or_insert(next));
        }
        inner.expect("a path has at least one segment")
    }
}

fn count_fields(conditional: &Conditional) -> usize {
    let items = conditional.branches.iter().flat_map(|b| &b.body.items);
    let counts = items.map(|item| match item {
        Item::Field(_) => 1,
        Item::Conditional(inner) => count_fields(inner),
    });
    counts.sum()
}

/// Numbers the fields in the same order as the compiler and gives them their slots.
fn set_slots(body: &mut [Node], slots: &HashMap<Need, usize>, number: &mut usize) {
    let mut by_field: HashMap<usize, Vec<(Option<usize>, usize)>> = HashMap::new();
    for (&(field, inner), &slot) in slots {
        by_field.entry(field).or_default().push((inner, slot));
    }
    fn visit(
        body: &mut [Node],
        by_field: &HashMap<usize, Vec<(Option<usize>, usize)>>,
        number: &mut usize,
    ) {
        for node in body {
            match node {
                Node::Field(field) => {
                    for &(inner, slot) in by_field.get(number).into_iter().flatten() {
                        match inner {
                            Some(inner) => field.exports.push((inner, slot)),
                            None => field.slot = Some(slot),
                        }
                    }
                    *number += 1;
                }
                Node::Conditional(branches) => {
                    for branch in branches {
                        visit(&mut branch.body, by_field, number);
                    }
                }
            }
        }
    }
    visit(body, &by_field, number);
}

fn sized_fields(body: &[Node], always: bool, sized: &mut Vec<SizedField>) {
    for node in body {
        match node {
            Node::Field(field) if has_slot_size(&field.ty) => sized.push(SizedField {
                name: field.name,
                ty: field.ty.clone(),
                default: match &field.default {
                    Some(Value::String(text)) if always => Some(text.clone()),
                    _ => None,
                },
            }),
            Node::Field(_) => {}
            Node::Conditional(branches) => {
                for branch in branches {
                    sized_fields(&branch.body, false, sized);
                }
            }
        }
    }
}

pub(super) fn has_slot_size(ty: &TypePlan) -> bool {
    match ty {
        TypePlan::Array { element, size } => {
            matches!(size, SizePlan::Slot(..)) || has_slot_size(element)
        }
        TypePlan::String { size, .. } => matches!(size, SizePlan::Slot(..)),
        _ => false,
    }
}

/// Computes `min_size` from 0 upwards, so that every intermediate result is a valid
/// lower bound. One pass is exact unless schemes contain each other in a circle; those
/// get more passes, up to a fixed number.
fn set_min_sizes(schemes: &mut [SchemePlan]) {
    const MAX_PASSES: usize = 64;
    let order = inner_first(schemes);
    for _ in 0..MAX_PASSES {
        let mut changed = false;
        for &id in &order {
            let size = body_min_size(&schemes[id].body, schemes);
            changed |= size != schemes[id].min_size;
            schemes[id].min_size = size;
        }
        if !changed {
            break;
        }
    }
}

/// The schemes in an order that puts a scheme after those it contains, where possible.
fn inner_first(schemes: &[SchemePlan]) -> Vec<usize> {
    fn contained(body: &[Node], found: &mut Vec<usize>) {
        for node in body {
            match node {
                Node::Field(field) => {
                    let mut ty = &field.ty;
                    while let TypePlan::Array { element, .. } = ty {
                        ty = element;
                    }
                    if let TypePlan::Scheme(id) = ty {
                        found.push(*id);
                    }
                }
                Node::Conditional(branches) => {
                    for branch in branches {
                        contained(&branch.body, found);
                    }
                }
            }
        }
    }
    let inner = |id: usize| {
        let mut found = Vec::new();
        contained(&schemes[id].body, &mut found);
        found
    };
    let mut seen = vec![false; schemes.len()];
    let mut order = Vec::new();
    for start in 0..schemes.len() {
        if std::mem::replace(&mut seen[start], true) {
            continue;
        }
        let mut stack = vec![(start, inner(start))];
        while let Some((id, rest)) = stack.last_mut() {
            match rest.pop() {
                Some(next) => {
                    if !std::mem::replace(&mut seen[next], true) {
                        stack.push((next, inner(next)));
                    }
                }
                None => {
                    order.push(*id);
                    stack.pop();
                }
            }
        }
    }
    order
}

fn body_min_size(body: &[Node], schemes: &[SchemePlan]) -> u64 {
    let sizes = body.iter().map(|node| match node {
        Node::Field(field) => min_size(&field.ty, schemes),
        // Without an `else`, nothing may apply.
        Node::Conditional(branches) if branches.iter().all(|b| b.condition.is_some()) => 0,
        Node::Conditional(branches) => {
            let sizes = branches.iter().map(|b| body_min_size(&b.body, schemes));
            sizes.min().unwrap_or(0)
        }
    });
    sizes.fold(0, u64::saturating_add)
}

pub(super) fn min_size(ty: &TypePlan, schemes: &[SchemePlan]) -> u64 {
    match ty {
        TypePlan::Integer(integer) | TypePlan::Enum(_, integer) => u64::from(integer.bits / 8),
        TypePlan::Float { bits, .. } => u64::from(bits / 8),
        TypePlan::Bit(bit) => u64::from(bit.first),
        TypePlan::Scheme(id) => schemes[*id].min_size,
        TypePlan::Array { element, size } => match size {
            SizePlan::Fixed(size) => size.saturating_mul(min_size(element, schemes)),
            SizePlan::Slot(..) => 0,
        },
        TypePlan::String { size, .. } => match size {
            SizePlan::Fixed(size) => *size,
            SizePlan::Slot(..) => 0,
        },
    }
}
