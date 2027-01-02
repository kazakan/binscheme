//! What the parser reads, before names are resolved and rules are checked.

use crate::error::Pos;
use crate::model::{BaseType, Encoding, Endian, Function, IntegerType, Operator, VarintType};

#[derive(Debug)]
pub struct Name {
    pub text: String,
    pub pos: Pos,
}

#[derive(Debug)]
pub struct File {
    pub imports: Vec<Name>,
    pub definitions: Vec<Definition>,
}

#[derive(Debug)]
pub enum Definition {
    Scheme(Scheme),
    Enum(Enum),
    Instance(Instance),
}

impl Definition {
    pub fn name(&self) -> &Name {
        match self {
            Self::Scheme(d) => &d.name,
            Self::Enum(d) => &d.name,
            Self::Instance(d) => &d.name,
        }
    }
}

#[derive(Debug)]
pub struct Scheme {
    pub name: Name,
    pub parameters: Vec<Name>,
    pub packed: bool,
    pub body: Vec<Item>,
}

#[derive(Debug)]
pub enum Item {
    Field(Field),
    Variable(Variable),
    Conditional(Vec<Branch>),
    /// `endian = be;` or `endian = le;`.
    Endian(Endian),
}

#[derive(Debug)]
pub struct Field {
    pub name: Name,
    pub ty: Type,
    pub default: Option<Value>,
    pub constant: bool,
    /// The offset in `at (offset)`.
    pub offset: Option<Expr>,
}

/// `let name = value;`.
#[derive(Debug)]
pub struct Variable {
    pub name: Name,
    pub value: Expr,
}

#[derive(Debug)]
pub struct Branch {
    pub condition: Option<Expr>,
    pub body: Vec<Item>,
}

#[derive(Debug)]
pub struct Type {
    pub kind: TypeKind,
    pub pos: Pos,
}

#[derive(Debug)]
pub enum TypeKind {
    Integer(IntegerType),
    Varint(VarintType),
    Float { bits: u8, endian: Endian },
    Bit { bits: u8 },
    SizedBit { signed: bool, size: Size },
    Unary,
    Rice { size: Size },
    Named(String, Vec<Expr>),
    Array { element: Box<Type>, size: Size },
    String { encoding: Encoding, size: Size },
    Sized { inner: Box<Type>, size: Size },
}

#[derive(Debug)]
pub enum Size {
    Expression(Expr, Pos),
    /// `...`.
    Rest,
    /// `until (condition)`, for arrays.
    Until(Expr),
    /// `until 0`, for strings.
    UntilZero,
}

#[derive(Debug)]
pub struct Path {
    pub segments: Vec<String>,
    pub pos: Pos,
}

#[derive(Debug)]
pub enum Expr {
    Binary(Box<Expr>, Operator, Box<Expr>),
    Path(Path),
    Element(Box<Element>),
    Function(Function, Pos),
    /// `count(array)`.
    Count(Path),
    /// `number(text, base)`. The position is that of the function.
    Number(Path, u32, Pos),
    /// `previous(field, first)`. The position is that of the function.
    Previous(Box<(Path, Expr)>, Pos),
    /// `condition ? then : otherwise`.
    Choice(Box<[Expr; 3]>),
    Integer(i128),
}

/// `array[index]` or `array[index].member`.
#[derive(Debug)]
pub struct Element {
    pub array: Path,
    pub index: Expr,
    pub member: Option<Path>,
}

#[derive(Debug)]
pub struct Enum {
    pub name: Name,
    pub base_type: BaseType,
    pub members: Vec<(Name, i128)>,
}

#[derive(Debug)]
pub struct Instance {
    pub scheme: Name,
    pub name: Name,
    pub base: Option<Name>,
    pub values: Vec<(Name, Value)>,
}

#[derive(Debug)]
pub struct Value {
    pub kind: ValueKind,
    pub pos: Pos,
}

#[derive(Debug)]
pub enum ValueKind {
    Integer(i128),
    Float(f64),
    Bool(bool),
    String(String),
    Path(Path),
    List(Vec<Value>),
    Map(Vec<(Name, Value)>),
}
