"""The schema model of docs/spec.md, chapter 6."""

from dataclasses import dataclass, field
from typing import Any, Dict, Iterator, List, Optional, Union

from ._core import Codec, Schema


@dataclass
class Type:
    pass


@dataclass
class IntegerType(Type):
    bits: int
    signed: bool
    endian: str  # "be" or "le"


@dataclass
class FloatType(Type):
    bits: int
    endian: str  # "be" or "le"


@dataclass
class BitType(Type):
    bits: int


@dataclass
class SchemeType(Type):
    name: str


@dataclass
class EnumType(Type):
    name: str


@dataclass
class FieldReference:
    path: str


@dataclass
class EnumMemberReference:
    path: str


@dataclass
class ArrayType(Type):
    element_type: Type
    size: Union[int, FieldReference]


@dataclass
class StringType(Type):
    encoding: str  # "string_utf8", "string_utf16_le" or "string_utf16_be"
    size: Union[int, FieldReference]


@dataclass
class Expression:
    """A binary operation in a condition."""

    left: "Operand"
    op: str
    right: "Operand"


Operand = Union[Expression, FieldReference, EnumMemberReference, int]


@dataclass
class Field:
    name: str
    type: Type
    default: Any = None


class _HasBody:
    body: List["Item"]

    @property
    def fields(self) -> Dict[str, Field]:
        """The fields directly in the body, without those inside conditionals."""
        return {item.name: item for item in self.body if isinstance(item, Field)}

    def iter_fields(self) -> Iterator[Field]:
        """Every field in declaration order, including those inside conditionals."""
        for item in self.body:
            if isinstance(item, Field):
                yield item
            else:
                for branch in item.branches:
                    yield from branch.iter_fields()


@dataclass
class ConditionalBlock(_HasBody):
    """One branch. The condition of an else branch is None."""

    condition: Optional[Expression]
    body: List["Item"] = field(default_factory=list)


@dataclass
class Conditional:
    """A whole if / else if / else chain."""

    branches: List[ConditionalBlock] = field(default_factory=list)


Item = Union[Field, Conditional]


@dataclass
class Scheme(_HasBody):
    name: str
    body: List[Item] = field(default_factory=list)


@dataclass
class Enum:
    name: str
    base_type: IntegerType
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
        self, scheme: str, *, max_depth: int = 64, max_empty_elements: int = 65536
    ) -> Codec:
        """Returns a codec that reads and writes the binary form of a scheme.

        max_depth limits how deeply schemes are nested. Nesting that is too deep for the
        stack is an error whatever max_depth is. max_empty_elements limits the
        length of arrays whose elements can take zero bytes.

        The codec follows the schema as it was loaded, not later changes to these
        objects. Raises KeyError when there is no such scheme.
        """
        if self._core is None:
            raise ValueError("only a schema that load() or loads() returned has codecs")
        return self._core.codec(scheme, max_depth, max_empty_elements)

    def __getstate__(self):
        # The compiled schema cannot be copied or pickled.
        return {**self.__dict__, "_core": None}
