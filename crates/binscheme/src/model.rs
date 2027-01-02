//! The schema model of chapter 6 of the specification.

use std::collections::HashMap;
use std::fmt;
use std::ops::Index;

/// An item that is looked up by its name in a [`NamedMap`].
pub trait Named {
    fn name(&self) -> &str;
}

/// A map from name to item that iterates in declaration order.
#[derive(Debug, Clone)]
pub struct NamedMap<T> {
    items: Vec<T>,
    index: HashMap<String, usize>,
}

impl<T> Default for NamedMap<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            index: HashMap::new(),
        }
    }
}

impl<T: PartialEq> PartialEq for NamedMap<T> {
    fn eq(&self, other: &Self) -> bool {
        self.items == other.items
    }
}

impl<T: Named> NamedMap<T> {
    /// Adds an item. The name must not be in the map yet.
    pub(crate) fn push(&mut self, item: T) {
        let previous = self.index.insert(item.name().to_string(), self.items.len());
        debug_assert!(previous.is_none(), "duplicate name in NamedMap");
        self.items.push(item);
    }

    pub fn get(&self, name: &str) -> Option<&T> {
        self.index.get(name).map(|&i| &self.items[i])
    }

    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.items.iter()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Panics when the name is not in the map. Use [`NamedMap::get`] to check first.
impl<T: Named> Index<&str> for NamedMap<T> {
    type Output = T;

    fn index(&self, name: &str) -> &T {
        self.get(name)
            .unwrap_or_else(|| panic!("no item named `{name}`"))
    }
}

impl<'a, T> IntoIterator for &'a NamedMap<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

/// The root of a loaded schema.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SchemaCollection {
    pub schemes: NamedMap<Scheme>,
    pub enums: NamedMap<Enum>,
    pub instances: NamedMap<Instance>,
}

/// A `scheme`: the layout of a piece of data.
#[derive(Debug, Clone, PartialEq)]
pub struct Scheme {
    pub name: String,
    /// Integers that come from outside of the scheme.
    pub parameters: Vec<String>,
    /// Whether its bit fields go on across its borders and those of its conditionals.
    pub packed: bool,
    pub body: Body,
}

impl Scheme {
    /// Looks up a field that is outside of any conditional.
    pub fn field(&self, name: &str) -> Option<&Field> {
        self.body.field(name)
    }
}

/// Fields, `if` chains and byte orders in declaration order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Body {
    pub items: Vec<Item>,
}

impl Body {
    /// The fields directly in this body, without those inside conditionals.
    pub fn fields(&self) -> impl Iterator<Item = &Field> {
        self.items.iter().filter_map(|item| match item {
            Item::Field(field) => Some(field),
            Item::Variable(_) | Item::Conditional(_) | Item::Endian(_) => None,
        })
    }

    /// The calculated variables directly in this body.
    pub fn variables(&self) -> impl Iterator<Item = &Variable> {
        self.items.iter().filter_map(|item| match item {
            Item::Variable(variable) => Some(variable),
            Item::Field(_) | Item::Conditional(_) | Item::Endian(_) => None,
        })
    }

    /// Looks up a field directly in this body.
    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields().find(|field| field.name == name)
    }
}

/// A part of a [`Body`].
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Field(Field),
    Variable(Variable),
    Conditional(Conditional),
    /// Sets the byte order of the types with [`Endian::Dynamic`] after it.
    Endian(Endian),
}

/// A field of a scheme.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub ty: Type,
    /// The default value, or the value of a constant.
    pub default: Option<Value>,
    /// Whether the field always has the value in `default`.
    pub constant: bool,
    /// Where the field is, if it does not follow the field before it.
    pub offset: Option<Operand>,
}

/// A name for the result of a calculation. It is not in the data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: Operand,
}

impl Variable {
    /// The values that a variable can have: those of all integer fields.
    pub const MIN: i128 = i64::MIN as i128;
    pub const MAX: i128 = u64::MAX as i128;

    /// Whether the name says that this is only a step in a calculation, which is not part
    /// of the value of the scheme.
    pub fn is_hidden(&self) -> bool {
        self.name.starts_with('_')
    }
}

/// A whole `if` / `else if` / `else` chain.
#[derive(Debug, Clone, PartialEq)]
pub struct Conditional {
    pub branches: Vec<ConditionalBlock>,
}

/// One branch of a [`Conditional`].
#[derive(Debug, Clone, PartialEq)]
pub struct ConditionalBlock {
    /// `None` for an `else` block.
    pub condition: Option<Expression>,
    pub body: Body,
}

/// A binary operation in a condition, a variable, a size, an offset or an argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expression {
    pub left: Operand,
    pub op: Operator,
    pub right: Operand,
}

/// A value in an [`Expression`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operand {
    Expression(Box<Expression>),
    Field(FieldReference),
    Element(Box<ElementReference>),
    Function(Function),
    /// How many elements an array has.
    Count(FieldReference),
    Number(TextNumber),
    Previous(Box<Previous>),
    Choice(Box<Choice>),
    EnumMember(EnumMemberReference),
    Integer(i128),
}

/// `condition ? then : otherwise`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub condition: Operand,
    pub then: Operand,
    pub otherwise: Operand,
}

/// `number(text, base)`: the number that the text of a string field stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextNumber {
    pub text: FieldReference,
    /// 2 to 36.
    pub base: u32,
}

/// `previous(field, first)`: the value of a field or a variable of the same scheme in the
/// array element before, or `first` if there is none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Previous {
    pub field: FieldReference,
    pub first: Operand,
}

/// A value that depends on the place in the data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Function {
    /// How many bytes are left in the region.
    Remaining,
    /// The offset of the end of the region.
    End,
    /// The position of the current element in its array.
    Index,
}

impl Function {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Remaining => "remaining",
            Self::End => "end",
            Self::Index => "index",
        }
    }
}

/// The operator of an [`Expression`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Operator {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    BitOr,
    BitXor,
    BitAnd,
    Shl,
    Shr,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

const TOO_LARGE: &str = "the result is too large";
const NEGATIVE_SHIFT: &str = "shift by a negative number";

impl Operator {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Or => "||",
            Self::And => "&&",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::BitOr => "|",
            Self::BitXor => "^",
            Self::BitAnd => "&",
            Self::Shl => "<<",
            Self::Shr => ">>",
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Rem => "%",
        }
    }

    /// Whether the result is 1 or 0.
    pub(crate) fn is_condition(self) -> bool {
        matches!(
            self,
            Self::Or | Self::And | Self::Eq | Self::Ne | Self::Lt | Self::Le | Self::Gt | Self::Ge
        )
    }

    /// Comparisons and logical operators give 1 or 0, and any other value than 0 is true.
    #[inline]
    #[cfg_attr(kani, kani::ensures(|result| result.is_err() || right != 0 || !matches!(self, Self::Div | Self::Rem)))]
    #[cfg_attr(kani, kani::ensures(|result| !self.is_condition() || matches!(result, Ok(0 | 1))))]
    #[cfg_attr(kani, kani::ensures(|result| result.is_err() || right >= 0 || !matches!(self, Self::Shl | Self::Shr)))]
    pub(crate) fn apply(self, left: i128, right: i128) -> Result<i128, &'static str> {
        let result = match self {
            Self::Or => i128::from(left != 0 || right != 0),
            Self::And => i128::from(left != 0 && right != 0),
            Self::Eq => i128::from(left == right),
            Self::Ne => i128::from(left != right),
            Self::Lt => i128::from(left < right),
            Self::Le => i128::from(left <= right),
            Self::Gt => i128::from(left > right),
            Self::Ge => i128::from(left >= right),
            Self::BitOr => left | right,
            Self::BitXor => left ^ right,
            Self::BitAnd => left & right,
            Self::Shl => return shift_left(left, right),
            Self::Shr if right < 0 => return Err(NEGATIVE_SHIFT),
            // Further than this, only the sign is left.
            Self::Shr => left >> right.min(127),
            Self::Div | Self::Rem if right == 0 => return Err("division by zero"),
            Self::Add => return left.checked_add(right).ok_or(TOO_LARGE),
            Self::Sub => return left.checked_sub(right).ok_or(TOO_LARGE),
            Self::Mul => return left.checked_mul(right).ok_or(TOO_LARGE),
            Self::Div => return left.checked_div(right).ok_or(TOO_LARGE),
            Self::Rem => return left.checked_rem(right).ok_or(TOO_LARGE),
        };
        Ok(result)
    }
}

/// `left` times 2 to the power of `right`.
#[cfg_attr(kani, kani::ensures(|result| match result {
    Ok(value) if left == 0 => *value == 0,
    Ok(value) => 0 <= right && right < 128 && value >> right == left && value.trailing_zeros() >= right as u32,
    // The bits that do not fit are not all like the sign.
    Err(_) => right < 0 || (left != 0 && (right > 127 || left >> (127 - right) != left >> 127)),
}))]
fn shift_left(left: i128, right: i128) -> Result<i128, &'static str> {
    match right {
        ..0 => Err(NEGATIVE_SHIFT),
        _ if left == 0 => Ok(0),
        0..128 if left << right >> right == left => Ok(left << right),
        _ => Err(TOO_LARGE),
    }
}

impl fmt::Display for Operator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A reference to a field or a parameter, such as `$header.length`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldReference {
    /// The names on the path: `["header", "length"]`.
    pub segments: Vec<String>,
}

impl FieldReference {
    pub fn path(&self) -> String {
        self.segments.join(".")
    }
}

/// A reference to an element of an array, such as `$sizes[0]` or `$entries[0].size`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementReference {
    pub array: FieldReference,
    pub index: Operand,
    /// The field of the element, if the elements are schemes.
    pub member: Option<FieldReference>,
}

/// A reference to a member of an enum, such as `PacketType.LOGIN`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumMemberReference {
    pub enum_name: String,
    pub member: String,
}

impl EnumMemberReference {
    pub fn path(&self) -> String {
        format!("{}.{}", self.enum_name, self.member)
    }
}

/// The byte order of a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Endian {
    Big,
    Little,
    /// The byte order that [`Item::Endian`] has set.
    Dynamic,
}

/// An integer with a fixed number of bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntegerType {
    pub bits: u8,
    pub signed: bool,
    pub endian: Endian,
}

impl IntegerType {
    #[cfg_attr(kani, kani::requires(self.is_valid()))]
    #[cfg_attr(kani, kani::ensures(|min| *min == if self.signed { -self.max() - 1 } else { 0 }))]
    pub fn min(self) -> i128 {
        if self.signed {
            -(1 << (self.bits - 1))
        } else {
            0
        }
    }

    #[cfg_attr(kani, kani::requires(self.is_valid()))]
    #[cfg_attr(kani, kani::ensures(|max| *max - self.min() == (1 << self.bits) - 1))]
    pub fn max(self) -> i128 {
        (1 << (self.bits - u8::from(self.signed))) - 1
    }
}

/// How a [`VarintType`] is put into bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum VarintEncoding {
    Leb128,
    /// LEB128 of a number whose lowest bit is the sign. Only for signed types.
    ZigZag,
    /// The groups of 7 bits start with the highest ones. Only for unsigned types.
    Vlq,
    /// Like `Vlq`, but a ninth byte has 8 bits of the number. Only for 64 bits.
    Sqlite,
}

/// An integer that takes more bytes the further it is from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VarintType {
    /// How many bits the value may have.
    pub bits: u8,
    pub signed: bool,
    pub encoding: VarintEncoding,
}

impl VarintType {
    fn range(self) -> IntegerType {
        IntegerType {
            bits: self.bits,
            signed: self.signed,
            endian: Endian::Little,
        }
    }

    pub fn min(self) -> i128 {
        self.range().min()
    }

    pub fn max(self) -> i128 {
        self.range().max()
    }

    /// How many bytes the longest number takes. Each has 7 bits of it, except for the ninth
    /// byte of [`VarintEncoding::Sqlite`], which has 8.
    #[cfg_attr(kani, kani::requires(self.is_valid()))]
    #[cfg_attr(kani, kani::ensures(|bytes| {
        let more = usize::from(self.encoding == VarintEncoding::Sqlite);
        bytes * 7 + more >= usize::from(self.bits) && (bytes - 1) * 7 < usize::from(self.bits)
    }))]
    pub fn max_bytes(self) -> usize {
        match self.encoding {
            VarintEncoding::Sqlite => 9,
            _ => usize::from(self.bits.div_ceil(7)),
        }
    }
}

/// The type of the values of an enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseType {
    Integer(IntegerType),
    Varint(VarintType),
}

impl BaseType {
    pub fn min(self) -> i128 {
        match self {
            Self::Integer(ty) => ty.min(),
            Self::Varint(ty) => ty.min(),
        }
    }

    pub fn max(self) -> i128 {
        match self {
            Self::Integer(ty) => ty.max(),
            Self::Varint(ty) => ty.max(),
        }
    }
}

/// How text is put into bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

impl Encoding {
    /// The number of bytes `text` takes in this encoding.
    pub fn encoded_len(self, text: &str) -> usize {
        match self {
            Self::Utf8 => text.len(),
            Self::Utf16Le | Self::Utf16Be => text.encode_utf16().count() * 2,
        }
    }
}

/// Elements for an array, bytes for a string or a region, bits for a bit type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Size {
    Fixed(u64),
    Field(FieldReference),
    Element(Box<ElementReference>),
    Function(Function),
    /// How many elements an array has.
    Count(FieldReference),
    /// A calculation that depends on the data.
    Expression(Box<Expression>),
    /// Everything up to the end of the region.
    Rest,
    /// Up to the first element for which the condition is true. The fields in the
    /// condition are those of the element. Only for arrays.
    Until(Box<Expression>),
    /// Up to a zero, which is not part of the text. Only for strings.
    UntilZero,
}

/// The type of a field or of the elements of an array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Integer(IntegerType),
    Varint(VarintType),
    Float {
        bits: u8,
        endian: Endian,
    },
    Bit {
        bits: u8,
    },
    /// An integer of as many bits as `size` says. The size is fixed only if the type is
    /// signed. Otherwise it is a [`Type::Bit`].
    SizedBit {
        signed: bool,
        size: Size,
    },
    /// The number of 0 bits before the next 1.
    Unary,
    /// A signed integer as a Rice code with this many bits after the unary part.
    Rice {
        size: Size,
    },
    Scheme {
        name: String,
        /// The values of the parameters.
        arguments: Vec<Operand>,
    },
    Enum(String),
    Array {
        element: Box<Type>,
        size: Size,
    },
    String {
        encoding: Encoding,
        size: Size,
    },
    /// A value that takes exactly `size` bytes.
    Sized {
        inner: Box<Type>,
        size: Size,
    },
}

/// An `enum`: names for the values of an integer.
#[derive(Debug, Clone, PartialEq)]
pub struct Enum {
    pub name: String,
    pub base_type: BaseType,
    pub values: NamedMap<EnumMember>,
}

/// A name for one value of an [`Enum`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumMember {
    pub name: String,
    pub value: i128,
}

/// Named values for the fields of a scheme, written in the schema.
#[derive(Debug, Clone, PartialEq)]
pub struct Instance {
    pub name: String,
    pub scheme_name: String,
    /// The explicitly set values. A derived instance holds the values of its base
    /// with the overrides applied.
    pub values: Vec<(String, Value)>,
}

impl Instance {
    pub fn value(&self, name: &str) -> Option<&Value> {
        self.values.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }
}

/// A value of a field: in data, or in the schema as a default or in an instance. One from
/// a schema always fits the type of its field.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Integer(i128),
    Float(f64),
    String(String),
    EnumMember(EnumMemberReference),
    Array(Vec<Value>),
    /// An array of unsigned 8-bit integers, as the decoder returns it.
    Bytes(Vec<u8>),
    Scheme(Vec<(String, Value)>),
}

macro_rules! impl_named {
    ($($ty:ty),*) => {$(
        impl Named for $ty {
            fn name(&self) -> &str {
                &self.name
            }
        }
    )*};
}
impl_named!(Scheme, Enum, EnumMember, Instance);

#[cfg(kani)]
mod proofs;
