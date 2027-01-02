"""The schema model of docs/spec.md, chapter 6."""

from dataclasses import dataclass, field
from typing import Any, Dict, Iterator, List, Mapping, Optional, Union

from ._core import Codec, Schema


@dataclass
class Type:
    pass


@dataclass
class IntegerType(Type):
    bits: int
    signed: bool
    endian: str  # "be", "le" or "dyn"


@dataclass
class VarintType(Type):
    """An integer that takes more bytes the further it is from 0."""

    bits: int
    signed: bool
    encoding: str  # "leb128", "zigzag", "vlq" or "sqlite"


@dataclass
class FloatType(Type):
    bits: int
    endian: str  # "be", "le" or "dyn"


@dataclass
class BitType(Type):
    bits: int


@dataclass
class SizedBitType(Type):
    """An integer of size bits. The data decides the size, unless the integer is signed."""

    signed: bool
    size: "Size"


@dataclass
class UnaryType(Type):
    """The number of 0 bits before the next 1."""


@dataclass
class RiceType(Type):
    """A signed integer as a Rice code with size bits after the unary part."""

    size: "Size"


@dataclass
class SchemeType(Type):
    name: str
    arguments: List["Operand"] = field(default_factory=list)


@dataclass
class EnumType(Type):
    name: str


@dataclass
class FieldReference:
    path: str


@dataclass
class ElementReference:
    """An element of an array, or a field of the element if member is not None."""

    array: str
    index: "Operand"
    member: Optional[str] = None


@dataclass
class FunctionCall:
    """A value that depends on the place in the data, on an array or on a text.

    The argument of "count" is a FieldReference. Those of "number" are a FieldReference and
    the base, and those of "previous" a FieldReference and the value for the first element.
    The others have none."""

    name: str  # "remaining", "end", "index", "count", "number" or "previous"
    arguments: List["Operand"] = field(default_factory=list)


@dataclass
class EnumMemberReference:
    path: str


@dataclass
class Rest:
    """The size of an array or a string that reaches to the end of the data."""


@dataclass
class Until:
    """The size of an array that ends with the first element that fulfils a condition."""

    condition: "Expression"


@dataclass
class UntilZero:
    """The size of a string that ends with a zero."""


@dataclass
class ArrayType(Type):
    element_type: Type
    size: Union["Size", Rest, Until]


@dataclass
class StringType(Type):
    encoding: str  # "string_utf8", "string_utf16_le" or "string_utf16_be"
    size: Union["Size", Rest, UntilZero]


@dataclass
class SizedType(Type):
    """A value that takes exactly size bytes."""

    type: Type
    size: "Size"


@dataclass
class Expression:
    """A binary operation in a condition, a variable, a size, an offset or an argument."""

    left: "Operand"
    op: str
    right: "Operand"


@dataclass
class Choice:
    """condition ? then : otherwise"""

    condition: "Operand"
    then: "Operand"
    otherwise: "Operand"


Size = Union[int, FieldReference, ElementReference, FunctionCall, Expression]
Operand = Union[Size, Choice, EnumMemberReference]


@dataclass
class Field:
    name: str
    type: Type
    default: Any = None
    constant: bool = False
    offset: Optional[Operand] = None


@dataclass
class Variable:
    """A calculated variable (let). It is not in the data, so it is not a Field."""

    name: str
    value: Operand

    @property
    def hidden(self) -> bool:
        """Whether codecs leave it out, because its name starts with "_"."""
        return self.name.startswith("_")


class _HasBody:
    body: List["Item"]

    @property
    def fields(self) -> Dict[str, Field]:
        """The fields directly in the body, without those inside conditionals."""
        return {item.name: item for item in self.body if isinstance(item, Field)}

    @property
    def variables(self) -> Dict[str, Variable]:
        """The calculated variables directly in the body."""
        return {item.name: item for item in self.body if isinstance(item, Variable)}

    def iter_fields(self) -> Iterator[Field]:
        """Every field in declaration order, including those inside conditionals.

        These are the parts of the data. Calculated variables are not included."""
        for item in self.body:
            if isinstance(item, Field):
                yield item
            elif isinstance(item, Conditional):
                for branch in item.branches:
                    yield from branch.iter_fields()

    def iter_variables(self) -> Iterator[Variable]:
        """Every calculated variable, including those inside conditionals."""
        for item in self.body:
            if isinstance(item, Variable):
                yield item
            elif isinstance(item, Conditional):
                for branch in item.branches:
                    yield from branch.iter_variables()


@dataclass
class ConditionalBlock(_HasBody):
    """One branch. The condition of an else branch is None."""

    condition: Optional[Expression]
    body: List["Item"] = field(default_factory=list)


@dataclass
class Conditional:
    """A whole if / else if / else chain."""

    branches: List[ConditionalBlock] = field(default_factory=list)


@dataclass
class EndianStatement:
    """Sets the byte order of the "dyn" types after it."""

    endian: str  # "be" or "le"


Item = Union[Field, Variable, Conditional, EndianStatement]


@dataclass
class Scheme(_HasBody):
    name: str
    body: List[Item] = field(default_factory=list)
    parameters: List[str] = field(default_factory=list)
    packed: bool = False


@dataclass
class Enum:
    name: str
    base_type: Union[IntegerType, VarintType]
    values: Dict[str, int] = field(default_factory=dict)


@dataclass
class Instance:
    name: str
    scheme_name: str
    values: Dict[str, Any] = field(default_factory=dict)


@dataclass
class SchemaCollection:
    schemes: Dict[str, Scheme] = field(default_factory=dict)
    enums: Dict[str, Enum] = field(default_factory=dict)
    instances: Dict[str, Instance] = field(default_factory=dict)
    _core: Optional[Schema] = field(default=None, repr=False, compare=False)

    def codec(
        self,
        scheme: str,
        parameters: Optional[Mapping[str, int]] = None,
        *,
        max_depth: int = 64,
        max_empty_elements: int = 65536,
        max_overlap: int = 8,
        max_gap_bytes: int = 16 * 1024 * 1024,
    ) -> Codec:
        """Returns a codec that reads and writes the binary form of a scheme.

        parameters holds the values for a scheme with parameters.

        max_depth limits how deeply schemes are nested. Nesting that is too deep for the
        stack is an error whatever max_depth is. max_empty_elements limits the
        length of arrays whose elements can take zero bytes, and together with the size of
        the input, how many schemes and elements take zero bytes in total. max_overlap
        limits how many times the size of the input the fields at offsets may take in
        total. max_gap_bytes limits how many bytes encode() may write in total to fill
        the gaps before fields at offsets.

        The codec follows the schema as it was loaded, not later changes to these
        objects. Raises KeyError when there is no such scheme, and ValueError when the
        parameters are not those of the scheme.
        """
        if self._core is None:
            raise ValueError("only a schema that load() or loads() returned has codecs")
        return self._core.codec(
            scheme,
            max_depth,
            max_empty_elements,
            max_overlap,
            max_gap_bytes,
            list((parameters or {}).items()),
        )

    def __getstate__(self):
        # The compiled schema cannot be copied or pickled.
        return {**self.__dict__, "_core": None}
