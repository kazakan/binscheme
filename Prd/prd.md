# `binScheme` Technical Specification

## 1. Preface

`binScheme` is a library and language for representing serialized binary data structures. It provides a way to formally describe the schema of binary data, which can then be used to generate code for serialization and parsing, or for dynamic interpretation. This approach makes working with binary data easier to read, manage, and reuse across different software components and platforms.

This document specifies the syntax and features of the `.binscheme` language.

## 2. File Structure

A `.binscheme` file is a UTF-8 encoded text file. The file extension should be `.binscheme`.

The key words "must", "must not" and "may" in this document describe requirements on every implementation, whatever language it is written in.

### 2.1. Comments and Terminators

Two comment forms are allowed anywhere whitespace is allowed. Comments do not nest.

```
// Line comment, up to the end of the line
/* Block comment,
   may span several lines */
```

The `;` after the closing `}` of a `scheme` or `enum` definition is optional. The `;` after a field, an import and an instance definition is required.

### 2.2. Imports

You can import other `.binscheme` files to use their definitions. This allows for modular and reusable schemas. Imports must be at the top of the file, before any definition.

```
import "shared/common_types.binscheme";
import "game/player_stats.binscheme";
```

*   A relative path is resolved against the directory of the file that contains the `import`, not the working directory.
*   Imported definitions, including those the imported file itself imports, share one flat namespace with the importing file.
*   A file reached through several import paths is loaded once. This is not a name conflict.
*   Two different definitions with the same name are an error, whether they are in one file or in several. Schemes, enums and instances share the namespace.
*   A circular import is an error, and so is a file that cannot be found.

## 3. Scheme Definition

A `scheme` is the core building block, analogous to a `struct` in C. It defines a collection of fields that represent a data structure.

```
scheme SCHEME_NAME {
    FIELD_DEFINITION+;
};
```

Fields are serialized in declaration order, with no implicit padding other than the bit padding described in 4.1.3.

**Example:**
```
scheme Player {
    uint32_be id;
    uint16_be max_hp;
    uint16_be current_hp;
    Stats player_stats; // Using a scheme defined in an imported file
};
```

## 4. Field Definitions

A field is a single piece of data within a scheme. It has a type and a name.

`TYPE_NAME field_name;`

### 4.1. Primitive Types

#### 4.1.1. Integer Types
Named as `u?int(8|16|32|64)_(be|le)`. `be` stands for Big Endian, `le` for Little Endian. The default value for an integer is `0`.

*   **Signed:** `int8_be`, `int16_le`, `int32_be`, `int64_le`, etc.
*   **Unsigned:** `uint8_be`, `uint16_le`, `uint32_be`, `uint64_le`, etc.

You can assign a default value:
```
scheme Settings {
    uint32_be timeout = 5000;
    int8_be retries = 3;
}
```

#### 4.1.2. Float Types
Standard IEEE 754 floating-point numbers.
*   `float32_be`, `float32_le` (4 bytes)
*   `float64_be`, `float64_le` (8 bytes)

`float32` and `float64` without a suffix are big endian: they are aliases of `float32_be` and `float64_be`.

#### 4.1.3. Bit Types
For integers smaller than a byte. These are packed into bytes by the serializer. Consecutive bit fields are packed into bytes starting from the most significant bit (MSB) to the least significant bit (LSB). A bit field cannot cross a byte boundary; a declaration that would do so is a schema error.
*   `bit1` (0-1)
*   `bit2` (0-3)
*   `bit3` (0-7)
*   ...
*   `bit7` (0-127)

A run of consecutive bit fields ends at the next field that is not a bit field, at the start or end of a conditional block, and at the end of the scheme. If the run ends partway through a byte, the remaining bits are written as `0` and the next field starts at the next byte. When reading, the padding bits are ignored.

```
scheme Flags {
    bit1 urgent;      // byte 0, bit 7
    bit3 priority;    // byte 0, bits 6-4
                      // byte 0, bits 3-0 are padding
    uint8_be code;    // byte 1
};
```

### 4.2. Enum Definition

An `enum` defines a set of named constants, making schemas more readable. It must be based on an integer type.

```
enum <ENUM_NAME> : <INTEGER_TYPE> {
    NAME_1 = VALUE_1,
    NAME_2 = VALUE_2,
    ...
};
```

**Example:**
```
enum PacketType : uint8_be {
    LOGIN = 0,
    LOGOUT = 1,
    MESSAGE = 2,
};

scheme Header {
    PacketType type;
};
```

An enum value is serialized as its base integer type. Each member value must fit in the base type, and member names must be unique within the enum.

When a value read from binary data matches no member, it is not an error: the value is kept as its integer, and writing it back produces the same bytes. This lets a reader accept data from a newer version of the schema.

### 4.3. Composite & Referenced Types

#### 4.3.1. Using Other Schemes
You can use a previously defined `scheme` as a field type.

```
scheme Position {
    int64_be x;
    int64_be y;
};

scheme Player {
    uint8_be age;
    Position pos; // Reusing the Position scheme
};
```

#### 4.3.2. Array
A fixed-size or dynamically-sized list of elements.
`array<TYPE, (SIZE | $FIELD_REF)>`

*   `TYPE`: Can be any primitive type, enum, or scheme name.
*   `SIZE`: A literal unsigned integer for fixed-size arrays.
*   `$FIELD_REF`: A reference to a previously defined integer field in the same or a nested scheme for dynamic sizing. The `$` prefix indicates a field reference. See 4.3.4.

**Fixed-size array:**
```
scheme Scoreboard {
    array<uint32_be, 10> top_scores; // Array of 10 scores
};
```

**Dynamic-size array:**
```
scheme NameList {
    uint8_be name_count;
    array<string_utf8<16>, $name_count> names; // Array of strings
};
```

#### 4.3.3. String Types
A sequence of characters. The size parameter indicates the number of bytes.

*   `string_utf8<(SIZE | $FIELD_REF)>`
*   `string_utf16_le<(SIZE | $FIELD_REF)>`
*   `string_utf16_be<(SIZE | $FIELD_REF)>`

**Fixed-size string:**
```
scheme Player {
    string_utf8<16> name; // 16-byte UTF-8 string
};
```

**Dynamic-size string (prefixed with length):**
```
scheme Message {
    uint16_be message_length;
    string_utf8<$message_length> text; // Length is in bytes
};
```

For a fixed-size string, if the encoded text is shorter than `SIZE`, the remaining bytes are written as `0x00`. When reading, trailing zero code units are removed (one byte for UTF-8, two bytes for UTF-16). If the encoded text is longer than `SIZE`, it is an error: the text is never truncated.

A dynamic-size string is neither padded nor stripped. The `SIZE` of a UTF-16 string must be even.

#### 4.3.4. Size References
`$FIELD_REF` names an integer field that is serialized before the field using it. To reach a field of a nested scheme, separate the names with `.`, as in `$header.length`.

The referenced field counts elements for an `array` and bytes for a string.

When writing:
*   If no value is given for the referenced field, it is computed from the actual size of the data.
*   If a value is given and it differs from the actual size, it is an error.
*   If several fields refer to the same size field, their actual sizes must be equal.
*   A size that does not fit in the referenced field's type is an error.

A size field's default value does not count as a given value.

### 4.4. Branching (Conditional Fields)

You can conditionally include fields based on the value of a previously defined field using `if`/`else if`/`else` blocks. This is useful for defining variant data structures like network packets.

**Comparison operators:** `&&`, `||`, `==`, `!=`, `>`, `>=`, `<`, `<=`

Precedence follows C. From the tightest to the loosest:

1.  `( )`
2.  `>`, `>=`, `<`, `<=`
3.  `==`, `!=`
4.  `&&`
5.  `||`

Operators of the same precedence group from left to right. For example, `a == 1 || a == 2 && b == 3` means `a == 1 || (a == 2 && b == 3)`.

An `else if` or `else` belongs to the `if` chain immediately before it, with no field in between. An `else` without such an `if` is an error. Each new `if` starts a new, independent chain. Conditional blocks may be nested, and fields may follow a conditional block.

A condition may refer only to fields serialized before it. Fields of nested schemes and enum members are both written with `.`; the name before the first `.` is looked up as a field first, then as an enum.

**Example:**
```
enum BodyType : uint8_be {
    TEXT = 0,
    IMAGE = 1,
};

scheme Message {
    BodyType type;
    
    if (type == BodyType.TEXT) {
        uint32_be text_length;
        string_utf8<$text_length> content;
    } else if (type == BodyType.IMAGE) {
        uint32_be width;
        uint32_be height;
        uint32_be data_size;
        array<uint8_be, $data_size> image_data;
    }
};
```

## 5. Data Instance Definition

After defining schemas, you can define concrete `instance`s of them using a C-style initialization syntax. This is useful for creating default data, test fixtures, or presets that can be compiled into their binary representation.

### 5.1. Basic Definition
You can define an instance by providing values for its fields.

```
<SCHEME_NAME> <INSTANCE_NAME> = {
    field_name_1 = VALUE,
    field_name_2 = VALUE,
    ...
};
```

### 5.2. Using Default Values
If a `scheme` has default values, you can leverage them during instance definition.

**1. Omitting Fields:** Any field not specified in the definition will use its default value from the `scheme`.

**2. Creating an All-Default Instance:** To create an instance where all fields use their default values, simply declare it without an initializer block: `<SCHEME_NAME> <INSTANCE_NAME>;`.

### 5.3. Deriving Instances
To keep the language declarative, you can create a new instance based on another while overriding specific fields. This is useful for creating variations of a template.

The syntax is `<SCHEME_NAME> <NEW_INSTANCE> = <BASE_INSTANCE> { ...overrides... };`

```
Player guest = { age = 20 };
Player senior_guest = guest { age = 70 };
```

The base instance must be defined earlier and must have the same scheme as the new instance.

## 6. `binScheme_parser` Technical Specification

### 6.1. Overview

The `binScheme_parser` is a Python library responsible for parsing `.binscheme` files into a structured, in-memory representation. This allows developers to programmatically inspect, analyze, or build tools around the schemas defined in `.binscheme` files, such as code generators or data validators. The API is designed to be intuitive and easily navigable.

The structure in 6.4 is a language-neutral model. Every implementation, such as the Python library or a native one, must expose the same information and the same order. The Python names and types shown here are the Python binding of that model; another language may use its own naming and container types.

### 6.2. Core API

The primary entry point is the `load()` function, which takes a file path and returns a `SchemaCollection` object.

```python
import binscheme_parser

# Load the .binscheme file into a navigable object structure
schema_col = binscheme_parser.load('path/to/your/definitions.binscheme')
```

### 6.3. Navigating the Schema

The returned `SchemaCollection` object provides dictionary-style access to all the definitions in the file.

```python
# Access a scheme by its name
human_scheme = schema_col.schemes['Human']

# Access a specific field within a scheme
level_field = human_scheme.fields['level']

# Access enums and instances similarly
packet_type_enum = schema_col.enums['PacketType']
```

#### 6.3.1. Example: Parsing a Complex Scheme

Let's assume we have a `network.binscheme` file:

```
// network.binscheme
enum PacketType : uint8_be {
    CHAT_MESSAGE = 1,
    PLAYER_UPDATE = 2,
}

scheme Vec3 { float32 x; float32 y; float32 z; }

scheme Packet {
    uint32_be sequence_id;
    PacketType type;

    if (type == PacketType.CHAT_MESSAGE) {
        uint8_be msg_len;
        string_utf8<$msg_len> message;
    } else if (type == PacketType.PLAYER_UPDATE) {
        string_utf8<16> player_name;
        Vec3 position;
        uint8_be inventory_count;
        array<uint32_be, $inventory_count> item_ids;
    }
}
```

The parser allows you to inspect this structure, including conditional blocks:

```python
import binscheme_parser

net_schema = binscheme_parser.load('network.binscheme')
packet = net_schema.schemes['Packet']

# The body keeps declaration order: sequence_id, type, then the if/else chain
conditional = packet.body[2]

# Get the first branch (the 'if')
if_block = conditional.branches[0]

# The condition is an expression with a left operand, an operator and a right operand
cond = if_block.condition
print(f"Condition: {cond.left.path} {cond.op} {cond.right.path}")
# Expected output: Condition: type == PacketType.CHAT_MESSAGE

# Inspect fields inside the conditional block
message_field = if_block.fields['message']

# Check the dynamic size reference
size_ref = message_field.type.size
print(f"Message size depends on: {size_ref.path}") # Expected output: msg_len
```

### 6.4. Data Structure Reference

The parser converts the `.binscheme` file into a tree of Python objects. The main classes are detailed below.

#### `SchemaCollection`
The root object returned by `load()`.
- `schemes` (dict[str, Scheme]): A dictionary mapping scheme names to `Scheme` objects.
- `enums` (dict[str, Enum]): A dictionary mapping enum names to `Enum` objects.
- `instances` (dict[str, Instance]): A dictionary mapping instance names to `Instance` objects.

#### `Scheme`
Represents a single `scheme` definition.
- `name` (str): The name of the scheme (e.g., "Player").
- `body` (list[Field | Conditional]): Every field and `if` chain, in declaration order. This is the authoritative content of the scheme, and serialization follows it.
- `fields` (dict[str, Field]): A lookup by name of the fields in `body` that are outside of any conditional. It is derived from `body`.

#### `Conditional`
Represents one whole `if`/`else if`/`else` chain.
- `branches` (list[ConditionalBlock]): The branches in order. At most one of them applies: the first whose condition is true, or the `else`.

#### `ConditionalBlock`
Represents one `if`, `else if`, or `else` branch.
- `condition` (Expression or None): The condition. For an `else` block, this is `None`.
- `body` (list[Field | Conditional]): The content of the branch in declaration order, including nested conditionals.
- `fields` (dict[str, Field]): A lookup by name of the fields directly in `body`.

Field names must be unique within a scheme, except that different branches of the same chain may use the same name.

#### `Expression`
Represents a binary operation in a condition.
- `left`, `right`: An `Expression`, a `FieldReference`, an `EnumMemberReference`, or an integer.
- `op` (str): The operator, such as `==` or `&&`.

#### `Field`
Represents a single field within a `Scheme` or `ConditionalBlock`.
- `name` (str): The name of the field.
- `type` (Type): An object representing the field's type.
- `default` (any, optional): The default value for the field, if provided.

#### `Enum`
Represents an `enum` definition.
- `name` (str): The name of the enum.
- `base_type` (IntegerType): The underlying integer type for the enum.
- `values` (dict[str, int]): A dictionary mapping member names to their integer values.

#### `Instance`
Represents a data `instance` definition.
- `name` (str): The name of the instance.
- `scheme_name` (str): The name of the base scheme for this instance.
- `values` (dict[str, any]): A dictionary of the explicitly set field values. For a derived instance, this is the base instance's values with the overrides applied.

#### Type and Reference Objects
- **`IntegerType(Type)`**: `bits`, `signed`, `endian`
- **`FloatType(Type)`**: `bits`, `endian`
- **`BitType(Type)`**: `bits`
- **`SchemeType(Type)`**: Represents a field whose type is another scheme.
- **`EnumType(Type)`**: Represents a field whose type is an enum.
- **`ArrayType(Type)`**: `element_type`, `size` (which is an `int` or `FieldReference`).
- **`StringType(Type)`**: `encoding`, `size` (which is an `int` or `FieldReference`).
- **`FieldReference`**: Represents a reference to another field (e.g., `$list_size`).
  - `path` (str): The path to the referenced field (e.g., "list_size" or "header.length").
- **`EnumMemberReference`**: Represents a reference to a member of an enum (e.g., `PacketType.CHAT_MESSAGE`).
  - `path` (str): The full path to the enum member.