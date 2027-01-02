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

### 2.2. Integer Literals

Integers are written in decimal (`1000`) or in hexadecimal with the prefix `0x` (`0x3E8`). Both can be used wherever the syntax asks for an integer.

### 2.3. Imports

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

Fields are serialized in declaration order, with no implicit padding other than the bit padding described in 4.1.3. Fields at an offset (see 4.6) are the exception.

**Example:**
```
scheme Player {
    uint32_be id;
    uint16_be max_hp;
    uint16_be current_hp;
    Stats player_stats; // Using a scheme defined in an imported file
};
```

A scheme can also have calculated variables, which start with `let`. They are not part of the data; see 4.11.

`packed scheme` starts a scheme whose bit fields do not stop at its borders; see 4.1.6.

## 4. Field Definitions

A field is a single piece of data within a scheme. It has a type and a name.

`TYPE_NAME field_name;`

### 4.1. Primitive Types

#### 4.1.1. Integer Types
Named as `u?int(8|16|24|32|64)_(be|le|dyn)`. `be` stands for Big Endian, `le` for Little Endian. With `dyn`, the data decides; see 4.1.4. The default value for an integer is `0`.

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
*   `float16_be`, `float16_le` (2 bytes)
*   `float32_be`, `float32_le` (4 bytes)
*   `float64_be`, `float64_le` (8 bytes)
*   `float16_dyn`, `float32_dyn`, `float64_dyn`; see 4.1.4

`float16`, `float32` and `float64` without a suffix are big endian: they are aliases of `float16_be`, `float32_be` and `float64_be`.

When writing, a number is rounded to the nearest one that the type has, and to the one with an even last bit if two are equally near. A finite number that would become infinite is an error.

#### 4.1.3. Bit Types
Unsigned integers of 1 to 64 bits, named `bit1` to `bit64`. Consecutive bit fields are packed into bytes without gaps, starting from the most significant bit (MSB) to the least significant bit (LSB). A bit field may cross byte boundaries; its most significant bit comes first.
*   `bit1` (0-1)
*   `bit2` (0-3)
*   `bit3` (0-7)
*   ...
*   `bit64` (0-18446744073709551615)

A run of consecutive bit fields ends at the next field that is not a bit field, at the start or end of a conditional block, at a field at an offset, at an `endian` statement, and at the end of the scheme. A `packed scheme` has fewer of these ends; see 4.1.6. If the run ends partway through a byte, the remaining bits are written as `0` and the next field starts at the next byte. When reading, the padding bits are ignored. A calculated variable does not end a run. Arrays of a bit type are part of such a run; see 4.3.2.

```
scheme Flags {
    bit1 urgent;      // byte 0, bit 7
    bit3 priority;    // byte 0, bits 6-4
                      // byte 0, bits 3-0 are padding
    uint8_be code;    // byte 1
};

scheme Fragment {
    bit3 flags;       // byte 0, bits 7-5
    bit13 offset;     // byte 0, bit 4 to byte 1, bit 0
};
```

#### 4.1.4. Byte Order Chosen by the Data
Some formats, such as TIFF, say in the data which byte order they use. Numbers with the suffix `_dyn` use the byte order that the last `endian` statement before them has set:

```
scheme Tiff {
    uint16_be order;
    if (order == 0x4949) { endian = le; } else { endian = be; }
    uint16_dyn magic;
    uint32_dyn first_directory;
};
```

An `endian` statement may stand wherever a field may, including conditional blocks. It applies to the fields after it until the end of the scheme, also after the end of the conditional block, and to the schemes that these fields contain. It does not apply to the scheme that contains this one. Reading or writing a `_dyn` number when no byte order is set is an error.

#### 4.1.5. Variable-Length Integers
Integers that take fewer bytes when they are closer to 0, as in Protocol Buffers, DWARF and WebAssembly. Named as `u?int(8|16|24|32|64)_leb128` and `int(8|16|24|32|64)_zigzag`. The number in the name says how many bits the value may have, as for the other integer types, not how many bytes it takes.

Each byte holds 7 bits of the number, starting with the lowest ones. Its highest bit is `1` if another byte follows.

*   **`uint32_leb128`** etc.: Unsigned LEB128. The missing upper bits are `0`.
*   **`int32_leb128`** etc.: Signed LEB128. The number is in two's complement, and the missing upper bits are like the highest bit of the last group of 7.
*   **`int32_zigzag`** etc.: The numbers 0, -1, 1, -2, 2 and so on are written as 0, 1, 2, 3, 4 and so on in unsigned LEB128.

| Value | `uint16_leb128` | `int16_leb128` | `int16_zigzag` |
| --- | --- | --- | --- |
| 1 | `01` | `01` | `02` |
| -1 | | `7F` | `01` |
| 64 | `40` | `C0 00` | `80 01` |
| 300 | `AC 02` | `AC 02` | `D8 04` |

When writing, a number takes as few bytes as possible. When reading, it may take more, because some programs reserve space that way, but not more than the longest number of its type: 2 bytes for 8 bits, 3 for 16, 4 for 24, 5 for 32 and 10 for 64. A longer number is an error, and so is a value that does not fit the type. Writing a value that was read from a longer form gives the shorter one.

**Highest bits first:** Some formats write the groups of 7 bits in the opposite order, starting with the highest ones. The highest bit of a byte says again whether another byte follows.

*   **`uint32_vlq`** etc.: A variable-length quantity, as in MIDI files and the object identifiers of ASN.1. There is no signed form, because formats do not agree on one.
*   **`uint64_sqlite`** and **`int64_sqlite`**: The integers of SQLite. They are written like `uint64_vlq`, but take at most 9 bytes: a ninth byte holds 8 bits of the number, and no byte follows it. `int64_sqlite` is in two's complement of 64 bits, so every negative number takes 9 bytes.

| Value | `uint32_vlq` | `int64_sqlite` |
| --- | --- | --- |
| 1 | `01` | `01` |
| 300 | `82 2C` | `82 2C` |
| -1 | | `FF FF FF FF FF FF FF FF FF` |

What is said above about the number of bytes holds for these types too: writing gives the shortest form, and reading accepts up to the longest one, which is 9 bytes for the types of SQLite and the same as for LEB128 for the others.

These types can be used wherever the other integer types can: for sizes, conditions, enums, constants, array elements and default values.

```
enum WireType : uint8_leb128 {
    VARINT = 0,
    BYTES = 2,
};

scheme Message {
    uint32_leb128 tag;         // the field number and 3 bits for the wire type
    if (tag & 7 == WireType.BYTES) {
        uint32_leb128 length;
        string_utf8<$length> text;
    } else if (tag & 7 == WireType.VARINT) {
        uint64_leb128 number;
    }
};
```

In Protocol Buffers, `uint32` and `uint64` correspond to the `_leb128` types and `sint32` and `sint64` to the `_zigzag` types. `int32` and `int64` are `uint64_leb128`, where a negative number appears as itself plus 2^64.

#### 4.1.6. Bit Streams
Compressed data, such as the sound in FLAC files, is often a stream of bits. The width of a number then depends on the data, and nothing in it starts at a full byte. These types belong to a run of bit fields, like `bit5` (see 4.1.3):

*   **`bit<SIZE>`**: An unsigned integer of `SIZE` bits. `bit<5>` is the same as `bit5`.
*   **`sbit<SIZE>`**: A signed integer of `SIZE` bits in two's complement.
*   **`unary`**: The number of `0` bits before the next `1` bit, which is part of the field. The bits `0001` are the number 3.
*   **`rice<SIZE>`**: A signed integer as a Rice code. It starts with a number in the form of `unary`. Then follow `SIZE` bits, which are the lowest bits of a number whose upper bits are the first number. This number stands for 0, -1, 1, -2, 2 and so on, as for the `_zigzag` types.

| Value | `sbit<4>` | `unary` | `rice<0>` | `rice<2>` |
| --- | --- | --- | --- | --- |
| 0 | `0000` | `1` | `1` | `100` |
| 3 | `0011` | `0001` | `0000001` | `0110` |
| -3 | `1101` | | `000001` | `0101` |

`SIZE` is written like the size of an array (see 4.3.4), but without `remaining()` and `end()`. It is 1 to 64 for `bit` and `sbit`, and 0 to 63 for `rice`. If the data decides it, it may also be 0 for `bit` and `sbit`: the field then takes no bits and has the value 0. Any other size is an error. A number of a Rice code that does not fit 64 bits is an error, too.

These types can be used like other bit types: in arrays, sizes, conditions and calculated variables. They cannot be constants or have a default value, and they cannot be the base of an enum.

When writing, a value that does not fit the size is an error. The size is not computed from the value, so the fields that it refers to must be given if nothing else computes them.

A large number in the form of `unary`, or in a Rice code with a small `SIZE`, needs a huge output. The `0` bits of a number that fill more than 8 bytes therefore count towards the limit for bytes that belong to no field (see 4.6).

**`packed scheme`:** The bit fields of a normal scheme start at a full byte and are padded at its end. In a `packed scheme`, they continue across its borders:

*   The start and the end of the scheme do not end a run. If the scheme is the type of a field or of an array element, its first bits follow the bits before it, and what comes after it continues after its last bit.
*   Conditional blocks do not end a run, either.
*   Everything else is as in 4.1.3: a field that is not a bit field starts at the next full byte, and so does what comes after a field at an offset or an `endian` statement. A packed scheme counts as a bit field here, and so does an array of packed schemes.

```
packed scheme Samples(count) {
    bit4 parameter;
    if (parameter == 15) {
        bit5 width;
        array<sbit<$width>, $count> plain;
    } else {
        array<rice<$parameter>, $count> coded;
    }
};

scheme Block {
    uint8_be count;
    array<Samples($count), 2> channels;  // the second one starts right after the last bit of the first one
    uint16_be checksum;                  // starts at the next full byte
};
```

A packed scheme that is read on its own, or as the type of a `sized` field, starts at a full byte and is padded at its end.

The size of an array of packed schemes must not be `...`, as for an array of a bit type.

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

A scheme may contain itself, directly or through other schemes, only if every such path passes through a dynamic-size array or a conditional block. An array with `until` (see 4.3.2) has at least one element, so it does not count as a dynamic-size array here. Any other recursion could never end and is a schema error.

When reading and writing, an implementation must limit how deeply schemes are nested and report an error beyond the limit. The default limit is 64. An implementation must let the caller raise or lower it.

#### 4.3.2. Array
A fixed-size or dynamically-sized list of elements.
`array<TYPE, (SIZE | ... | until (CONDITION))>`

*   `TYPE`: Can be any primitive type, enum, scheme name, or another array or string type.
*   `SIZE`: The number of elements: an integer, a reference to a previously defined integer field such as `$count` or to an element of an array such as `$sizes[0]`, or a calculation such as `$length - 8`. See 4.3.4.
*   `...`: As many elements as there are until the end of the data. See 4.3.5.
*   `until (CONDITION)`: Elements up to and including the first one for which the condition is true.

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

**Array that ends with a certain element:**
```
scheme Chunk {
    uint32_be length;
    uint32_be type;
    array<uint8_be, $length> data;
    uint32_be crc;
};

scheme Chunks {
    array<Chunk, until (type == 0x49454E44)> chunks; // up to and including IEND
};
```

The elements of an array with `until` must be schemes. The names in the condition are fields of the element that was just read, or enum members. `remaining()` (see 4.9) counts from the end of that element. When writing, the condition must be true for the last element and for no other, and there must be at least one element.

**Array of a bit type:**
```
scheme Samples {
    bit2 mode;              // byte 0, bits 7-6
    array<bit3, 4> levels;  // byte 0, bit 5 to byte 1, bit 2: 12 bits without gaps
    bit1 last;              // byte 1, bit 1; bit 0 is padding
    uint8_be code;          // byte 2
};
```

An array of a bit type belongs to a run of consecutive bit fields (see 4.1.3) and continues it. Its elements follow each other without gaps. What follows the array continues the run if it is a bit field or another array of a bit type. Otherwise the run ends and is padded as usual. The same holds for nested arrays, such as `array<array<bit3, 4>, 2>`.

The size of an array of a bit type must not be `...`, because padding could not be told from elements. The types in 4.1.6 and packed schemes count as bit types here and in the following rules.

When reading, an implementation must not trust the element count before checking it:
*   If every element takes at least one byte, or at least one bit in an array of a bit type, a count that needs more than remains in the input is an error, reported before memory is reserved for the elements.
*   If an element can take zero bytes (zero bits for a bit type), for example a scheme whose fields are all conditional, the input size does not bound the count. A count above a limit is an error. The default limit is 65536. An implementation must let the caller raise or lower it. Other arrays have no such limit.
*   Arrays of such elements can contain each other, so the schemes and elements that take zero bytes are also limited in total: to the same number, and 8 more for each byte of the input. The outermost scheme does not count.
*   In an array with `...` or `until`, an element that takes zero bytes and does not end the array is an error.

#### 4.3.3. String Types
A sequence of characters. The size parameter indicates the number of bytes.

*   `string_utf8<(SIZE | ... | until 0)>`
*   `string_utf16_le<(SIZE | ... | until 0)>`
*   `string_utf16_be<(SIZE | ... | until 0)>`

`SIZE` and `...` are written as for arrays.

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

**Zero-terminated string:**
```
scheme Entry {
    string_utf8<until 0> name; // the text and a 0x00 byte
};
```

A string with `until 0` ends at the first zero code unit, which is not part of the value. When writing, the zero is added, and a text that contains a zero is an error.

#### 4.3.4. Sizes
A size is an integer, a field reference, an element of an array (see 4.10), a function (see 4.9), or a calculation with them. `$FIELD_REF` names an integer field that is serialized before the field using it, a calculated variable before it (see 4.11), or a parameter of the scheme (see 4.7). To reach a field of a nested scheme, separate the names with `.`, as in `$header.length`.

Calculations are described in 4.8. A size can use the operators that calculate, but not those that compare, and no enum members. A negative size or offset is an error.

```
scheme Frame {
    uint16_be type_and_length; // 4 bits and 12 bits
    array<uint8_be, $type_and_length & 0x0FFF> data;
    uint8_be block_size;       // the exponent of a power of two
    array<uint8_be, 1 << $block_size> block;
};
```

```
scheme Datagram {
    uint16_be length; // includes the 4 bytes of this header
    uint16_be port;
    array<uint8_be, $length - 4> payload;
};
```

The size counts elements for an `array` and bytes for a string or `sized`.

When writing:
*   If no value is given for a referenced field, it is computed from the actual size of the data. In a calculation this is possible if the field occurs in it once, not within `%`, `&`, `^` or `|`, and the other fields in it have a value: one that is given, one that is computed, or a default value.
*   If several fields could be computed from the same calculation, those with a default value take it, in declaration order, until one is left.
*   If several values are possible because `/` or `>>` rounds, the one closest to 0 is used, and the positive one of two.
*   If a value is given and the size calculated from it differs from the actual size, it is an error.
*   If several fields refer to the same size field, they must lead to the same value.
*   A size that does not fit in the referenced field's type is an error.
*   Nothing is computed from a size that uses `remaining()` or `end()`, and elements of an array are not computed.
*   A calculated variable in a size is computed like a field, if it is not given and fields in its calculation are missing. Then these fields are computed from it; see 4.11.
*   A size is not computed from a `sized` field if the size itself decides, in a condition, whether that field is there.

A size field's default value does not count as a given value: it is only used if the value cannot be computed.

#### 4.3.5. Regions and the End of the Data
`sized<TYPE, SIZE>` is a field of any type that takes exactly `SIZE` bytes. It is used when the data gives a length in bytes for something that has a structure of its own.

```
scheme Option {
    uint8_be kind;
    if (kind > 1) {
        uint8_be length; // includes kind and length
        array<uint8_be, $length - 2> data;
    }
};

scheme Segment {
    bit4 header_words;
    bit4 flags;
    sized<array<Option, ...>, $header_words * 4 - 1> options;
    array<uint8_be, ...> payload;
};
```

The bytes are a region of their own: what is inside cannot read past its end, and bytes that are left over in it are an error. The value of the field is the value of `TYPE`. `sized` must be the outermost type of a field: it cannot be the element of an array or stand inside another `sized`.

`...` as the size of an array or a string means everything up to the end of the innermost `sized` region, or of the whole input. Nothing may follow it there: a field after it, in the same scheme or in one that contains it, is a schema error, unless that field is at an offset. Such an array cannot be the element of an array either.

### 4.4. Branching (Conditional Fields)

You can conditionally include fields based on the value of a previously defined field using `if`/`else if`/`else` blocks. This is useful for defining variant data structures like network packets.

A condition is an expression, which is described in 4.8. It is true when its value is not `0`.

An `else if` or `else` belongs to the `if` chain immediately before it, with no field in between. An `else` without such an `if` is an error. Each new `if` starts a new, independent chain. Conditional blocks may be nested, and fields may follow a conditional block.

A condition may refer only to fields serialized before it, to calculated variables before it (see 4.11) and to parameters of the scheme (see 4.7). Fields of nested schemes and enum members are both written with `.`; the name before the first `.` is looked up as a field first, then as an enum.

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

### 4.5. Constants

`const` marks a field that always has the same value, such as the signature of a file format.

```
scheme Png {
    const uint64_be signature = 0x89504E470D0A1A0A;
    array<uint8_be, ...> chunks;
};
```

An integer, bit, enum or string field can be a constant. When reading, any other value is an error. When writing, the value may be omitted, and giving another value is an error.

### 4.6. Fields at an Offset

`at (OFFSET)` before a field says where it is in the data, instead of after the field before it.

```
scheme Directory {
    uint16_le count;
    array<uint32_le, $count> entries;
};

scheme File {
    uint32_le directory_offset;
    uint8_be version;
    at ($directory_offset) Directory directory;
};
```

`OFFSET` is written like a size (see 4.3.4). It counts bytes from the start of the innermost `sized` region, or of the outermost value if there is none. The field does not move the position of the fields after it: they follow the last field without `at`.

When reading:
*   A value ends where the last of its bytes ends, whether they were read at an offset or not. Bytes between them that belong to no field are ignored.
*   Fields at offsets can overlap, so a small input could stand for a huge value. An implementation must limit the bytes that these fields take in total. Each field counts as at least one byte. The default limit is 8 times the size of the input. An implementation must let the caller raise or lower it.

When writing:
*   Offsets are not computed: a field that `OFFSET` refers to needs a value.
*   An offset that uses `end()` or `remaining()` is described in 4.9.
*   Bytes that belong to no field are written as `0x00`. Offsets can be large, so a small value could need a huge output. An implementation must limit these bytes in total, and report an error before it reserves memory for more. The default limit is 16777216 (16 MiB). An implementation must let the caller raise or lower it. Bytes of fields do not count, whether the fields are at offsets or not.
*   Fields may overlap only if they write the same bytes.
*   A field that would extend something that reaches to the end of the data (`...`) is an error.

### 4.7. Parameters

A scheme can have parameters: integers that come from outside of it. They are used like fields that were serialized before, with `$` in a size and without it in a condition.

```
enum BlockType : uint8_be {
    SIZE = 1,
    TEXT = 2,
};

scheme BlockBody(type) {
    if (type == BlockType.SIZE) {
        uint32_be width;
        uint32_be height;
    } else {
        string_utf8<...> text;
    }
};

scheme Block {
    BlockType type;
    uint32_be length;
    sized<BlockBody($type), $length> body;
};

scheme Image(width, height) {
    array<uint16_le, $width * $height> pixels;
};
```

A field whose type is such a scheme gives a value for each parameter, in the same order. An argument is written like a size, and it may also refer to an enum field and be negative. It cannot use `remaining()` or `end()` (see 4.9). Parameters are not part of the data. Parameters and fields of a scheme share their names, so a field cannot have the name of a parameter.

To read or write a scheme with parameters on its own, the caller gives their values.

When writing, a field is not computed from its use as an argument.

### 4.8. Expressions and Operator Precedence

Conditions, calculated variables, sizes, offsets and arguments share these operators. The table goes from the operators that bind the tightest to those that bind the loosest. Parentheses come before all of them.

| Precedence | Operators | Meaning |
| --- | --- | --- |
| 1 | `*` `/` `%` | multiply, divide, remainder |
| 2 | `+` `-` | add, subtract |
| 3 | `<<` `>>` | shift |
| 4 | `&` | bitwise and |
| 5 | `^` | bitwise exclusive or |
| 6 | `\|` | bitwise or |
| 7 | `>` `>=` `<` `<=` | compare |
| 8 | `==` `!=` | equal, not equal |
| 9 | `&&` | logical and |
| 10 | `\|\|` | logical or |
| 11 | `? :` | choose |

Conditions and calculated variables can use all of them. Sizes, offsets and arguments can use those that calculate, which are 1 to 6.

This is the precedence of C, except that `&`, `^` and `|` bind tighter than comparisons, as in Python and Rust. `flags & 4 == 4` means `(flags & 4) == 4`.

Operators of the same precedence group from left to right, except `? :`, which groups from right to left. For example, `a == 1 || a == 2 && b == 3` means `a == 1 || (a == 2 && b == 3)`.

```
scheme Options {
    uint8_be flags;
    if (flags & 0x80) { uint32_be id; }         // the highest bit is set
    if (flags & 0x03 == 2) { uint16_be size; }  // the value of the lowest two bits
};
```

**Calculating:** `/` rounds towards zero. A division by zero and a result outside of -2^127 to 2^127 - 1 are errors.

**Bits:** `<<`, `>>`, `&`, `^` and `|` work on the bits of a number:

*   `a & b`, `a ^ b` and `a | b` combine the bits of two numbers: and, exclusive or, or.
*   `a << b` is `a` times 2^`b`. `a >> b` is `a` divided by 2^`b`, rounded down. A negative `b` is an error.

Numbers have no fixed width. A negative number acts as if its two's complement had endless `1` bits in front, so `-1 & 0xFF` is `255` and `-1 >> 4` is `-1`. There is no operator that inverts all bits, because its result would depend on a width. `$x ^ 0xFFFF` inverts the lowest 16 bits.

**Comparing:** Integers are compared by their mathematical value, whatever their types. There is no C-style conversion between signed and unsigned: an `int64_be` field holding `-1` is less than every `uint64_be` value.

**Logic:** A value is true when it is not `0`. A condition, and each side of `&&` and `||`, may therefore be a single field: `if (flag)` means `if (flag != 0)`. A comparison gives `1` when it holds and `0` when it does not.

**Choosing:** `a ? b : c` is `b` if `a` is true, and `c` otherwise. `a ? b : c ? d : e` means `a ? b : (c ? d : e)`.

`&&`, `||` and `? :` calculate only what they need. In `a ? b : c`, a problem in `c`, such as a division by zero, is not an error when `a` is true.

### 4.9. Functions

A function gives a number that depends on the place in the data. It is written with parentheses, and without `$` also in sizes:

*   `remaining()`: how many bytes are left until the end of the innermost `sized` region, or of the whole input.
*   `end()`: the offset of this end, counted like the offsets in 4.6. `at (end() - 4)` is 4 bytes before the end.
*   `index()`: the position of the current element in the innermost array around it. The first element has the position 0.

Two more functions are about arrays and have arguments: `count($ARRAY)` in 4.10 and `previous(NAME, FIRST)` in 4.11. `number(FIELD)` in 4.11 is about text.

```
scheme Gzip {
    array<uint8_be, 10> header;
    array<uint8_be, remaining() - 8> data; // all but the last 8 bytes
    uint32_le crc;
    uint32_le size;
};

scheme Padded {
    uint8_be flags;
    if (flags & 0x20) {
        at (end() - 1) uint8_be padding;   // the last byte
        array<uint8_be, remaining() - $padding> data;
        array<uint8_be, $padding - 1> zeros;
    } else {
        array<uint8_be, ...> all;
    }
    // Nothing can follow here, because `all` reaches to the end.
};

scheme Option {
    bit4 number;
    bit4 length;
    array<uint8_be, $length> value;
};

scheme Options {
    if (remaining() > 0) {
        array<Option, until (remaining() == 0 || number == 15)> options;
    }
    if (remaining() > 0) {
        array<uint8_be, ...> payload;
    }
};
```

The names of the functions are not reserved: `remaining` without parentheses is a field.

`remaining()` and `end()` can be used in conditions, sizes and offsets, but not in arguments, in calculated variables or in the index of an element. `remaining()` counts from the place of the expression: a condition stands before the fields of its branch, and a size before its field or array element. A byte of which bit fields have used a part does not count. In `sized<TYPE, SIZE>`, `SIZE` stands outside of the region and `TYPE` inside of it. In the offset of a field, `remaining()` counts from the end of the field before it, and in the type of this field from its offset.

`index()` can be used in the sizes and arguments of the element type of an array: in `array<array<uint8_be, index() + 1>, 3>`, the inner arrays have 1, 2 and 3 elements.

When writing, the end is only known after everything else in the region is written. Therefore:

*   If a condition depends on the end, the given values decide which branch applies. It is the branch that leaves the fewest given values without a field. Of several such branches, it is the one with the fewest fields without a value, and then the first one. That no branch applies counts as an empty last branch, unless there is an `else`.
*   Fields at an offset that depends on the end follow everything else in the region, as close as possible. If this contradicts a condition or a size, they lie within what the other fields have written.
*   When the end is known, a condition, size or offset that does not fit it is an error.

### 4.10. Elements of Arrays

`$ARRAY[INDEX]` is the value of an element of an array that is serialized before. If the elements are schemes, `.` and the path of a field follow, as in `$entries[0].size`. Conditions leave out the `$`, as for fields: `if (entries[0].size > 4)`.

```
scheme Entry {
    uint32_be tag;
    uint32_be size;
};

scheme Container {
    uint8_be count;
    array<Entry, $count> entries;
    array<array<uint8_be, $entries[index()].size>, $count> parts; // one for each entry
};

scheme Glyph(from, to) {
    at ($from) array<uint8_be, $to - $from> outline;
};

scheme Font {
    uint16_be count;
    array<uint32_be, $count + 1> offsets;
    array<Glyph($offsets[index()], $offsets[index() + 1]), $count> glyphs;
};
```

`INDEX` is a calculation like a size. The first element has the index 0. An index outside of the array is an error.

The value must be an integer, or an enum where a field with an enum could be used as well. The array may also be in a `sized` region or in a nested scheme, as in `$table.offsets[0]`. Elements of an array of arrays cannot be used.

When writing, the elements are not computed from the data that uses them. They must be given.

**Number of elements:** `count($ARRAY)` is how many elements an array has that is serialized before. Conditions and calculated variables leave out the `$`, as in `count(types)`. It is for arrays whose size is not in the data as a number, because they end with `...` or `until`:

```
scheme Record {
    uint8_be types_length;
    sized<array<uint8_vlq, ...>, $types_length> types;
    array<array<uint8_be, $types[index()]>, count($types)> values; // one for each type
};
```

The elements can have any type. The array may also be in a nested scheme, as in `count($header.types)`, but it cannot be an element of another array.

### 4.11. Calculated Variables

`let NAME = EXPRESSION;` gives a name to the result of a calculation. What starts with `let` is a calculated variable and takes no bytes. Everything else is a field and is in the data.

```
scheme WebSocketFrame {
    bit1 fin;
    bit3 reserved;
    bit4 opcode;
    bit1 mask;
    bit7 len;
    if (len == 126) { uint16_be len16; }
    if (len == 127) { uint64_be len64; }

    let length = len < 126 ? len : len == 126 ? len16 : len64;

    if (mask) { uint32_be key; }
    array<uint8_be, $length> payload;
};
```

A calculated variable may stand wherever a field may. It has no type: its value is an integer from -2^63 to 2^64 - 1, and any other result is an error. What comes after it can use it like an integer field: conditions, sizes, offsets, arguments and other calculated variables, also those of a scheme that contains this one, as in `$header.length`. It shares its name space with the fields and parameters of the scheme.

The expression is written like a condition: names have no `$`, and all operators in 4.8 and enum members can be used. It can use fields, parameters and calculated variables before it, and elements of arrays. Unlike a condition, it can also use fields and calculated variables of a conditional block before it. If several branches have the name, it means the one that is there. Using one that is not there is an error, so an expression should choose with `? :`, as `length` does above.

**Names that start with `_`:** Such a calculated variable is only a step in a calculation. It is not part of the value of the scheme: reading does not return it, and it cannot be given when writing. Fields with such names are like all other fields.

**When reading,** the value of the scheme has the calculated variable at its place among the fields.

**When writing,** the value is calculated from the fields and is not written. It may be omitted. If it is given and differs from the calculated one, it is an error. If calculated variables of nested schemes decide, over several levels, which sizes there are, an implementation may also need values for these sizes.

**Computing the fields in a calculation:** When writing, fields that a calculated variable is calculated from can be left out if the value of the variable is known: because it is given, or because it is computed from the size of the data (see 4.3.4). They are computed so that the calculation gives this value. With the scheme above, `length = 300` or a `payload` of 300 bytes is enough to write `len = 126` and `len16 = 300`.

*   The conditions in the calculation, and those of the conditional blocks with its fields, are part of the computation. They decide together which fields are there.
*   Fields that are given keep their values. With `len = 127`, the 300 is written to `len64`.
*   If several solutions are possible, it is one that has a place for every given field in the calculation. Of these, it is the one where the missing fields of the calculation take the fewest bits. A variable of another scheme counts as 8 bits. Of several such solutions, it is the one whose choices come first in the calculation. Within it, each field has the value closest to 0, and the positive one of two.
*   If several variables are calculated from the same missing field, their known values are used together. In `let number = tag >> 3; let wire_type = tag & 7;`, `number = 2` and `wire_type = 1` give `tag = 17`. Bits that no variable tells are `0`.
*   An enum field gets the value of one of its members.
*   A default value does not count as given, but it is kept if there is a solution with it. If there is none with all default values, those of the last fields are given up first.
*   If a scheme field is missing, and a calculated variable in it is known from the size of the data, the field is written as if it was given without any values.

An operation can be undone if all but one of its operands are known and it is one that a size can undo (see 4.3.4), or `&`, `|`, `^` or a `%` by a power of two with a number. Two unknown operands of `|`, `^` or `+` can be told apart if they use different bits, as in `high << 8 | low`. If no solution is found this way, the missing fields are treated as if the variable was not known, which usually leads to an error, because the result differs from the known value.

Parameters, elements of arrays, the text in `number()` and fields of the types in 4.1.6 are not computed. Neither is anything in the element before, when `previous()` refers to it. `bit<SIZE>` is computed like `bit5` if the data does not decide the size.

**Numbers in text:** `number(FIELD)` is the number that the text of a string field stands for. `number(FIELD, BASE)` reads it with a base from 2 to 36 instead of 10. It can only be used in calculated variables.

```
scheme TarHeader {
    string_utf8<100> name;
    array<uint8_be, 24> mode_and_owner;
    string_utf8<12> size_text;      // such as "00000001750"
    array<uint8_be, 376> rest;
    let size = number(size_text, 8);
    array<uint8_be, $size> data;
    array<uint8_be, (512 - $size % 512) % 512> padding;
};
```

Spaces and zero characters at both ends of the text are ignored. Then follow an optional `-` and digits. Digits above 9 are the letters from `a` or `A`. Text that has nothing else than spaces and zero characters is the number 0. Any other text is an error if its number is used.

**The element before:** `previous(NAME, FIRST)` is the value that the field or calculated variable `NAME` has in the element before, when the scheme is the element of an array. In the first element, and where the scheme is not the element of an array, it is `FIRST`. It can only be used in calculated variables.

With it, an element can depend on what all elements before it have in common, such as a sum:

```
scheme Event {
    uint32_vlq delta;
    let time = previous(time, 0) + delta;    // the sum of all `delta` up to here
    uint8_be data;
};

scheme Constant {
    let skipped = previous(wide, 0);         // the constant before takes two places
    if (skipped == 0) {
        uint8_be tag;
        array<uint8_be, 8> value;
    }
    let wide = skipped ? 0 : tag == 5 || tag == 6;
};
```

`NAME` is a field or a calculated variable of the same scheme that is not in a conditional block. It may stand after the expression, as `wide` does above, and it must be an integer or an enum. `.` leads to a field of a nested scheme. `FIRST` is an expression like the one around it.

The scheme that is the element itself has to use `previous()`. A scheme inside of it can get the value as a parameter.

## 5. Data Instance Definition

After defining schemas, you can define concrete `instance`s of them using a C-style initialization syntax. This is useful for creating default data, test fixtures, or presets that can be compiled into their binary representation.

### 5.1. Basic Definition
You can define an instance by providing values for its fields. Calculated variables cannot be set.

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

## 6. Schema Model

Loading a `.binscheme` file produces the structure described in this chapter. It is language-neutral: every implementation must expose the same information in the same order, but may use its own naming and container types.

The Python form of this model is described in [python-api.md](python-api.md).

### 6.1. `SchemaCollection`
The root of a loaded schema.
- `schemes` (map of name to Scheme): Maps scheme names to schemes.
- `enums` (map of name to Enum): Maps enum names to enums.
- `instances` (map of name to Instance): Maps instance names to instances.

### 6.2. `Scheme`
Represents a single `scheme` definition.
- `name` (text): The name of the scheme (e.g., "Player").
- `packed` (true or false): Whether it is a `packed scheme`.
- `parameters` (ordered list of text): The names of the parameters.
- `body` (ordered list of Field, Variable, Conditional or EndianStatement): Every field, calculated variable and `if` chain, in declaration order. This is the authoritative content of the scheme, and serialization follows it.
- `fields` (map of name to Field): A lookup by name of the fields in `body` that are outside of any conditional. It is derived from `body`. It has no calculated variables.
- `variables` (map of name to Variable): The same for the calculated variables.

### 6.3. `Conditional`
Represents one whole `if`/`else if`/`else` chain.
- `branches` (ordered list of ConditionalBlock): The branches in order. At most one of them applies: the first whose condition is true, or the `else`.

### 6.4. `ConditionalBlock`
Represents one `if`, `else if`, or `else` branch.
- `condition` (Expression or none): The condition. A single value is represented as a comparison: `if (flag)` has the condition `flag != 0`. For an `else` block, it is absent.
- `body` (ordered list of Field, Variable, Conditional or EndianStatement): The content of the branch in declaration order, including nested conditionals.
- `fields` (map of name to Field): A lookup by name of the fields directly in `body`.
- `variables` (map of name to Variable): The same for the calculated variables.

The names of fields and calculated variables must be unique within a scheme, except that different branches of the same chain may use the same name.

### 6.5. `Expression`
Represents a binary operation in a condition, a calculated variable, a size, an offset or an argument.
- `left`, `right`: An `Expression`, a `Choice`, a `FieldReference`, an `ElementReference`, a `FunctionCall`, an `EnumMemberReference`, or an integer.
- `op` (text): The operator, such as `==`, `&&`, `+` or `<<`.

### 6.6. `Field`
Represents a single field within a `Scheme` or `ConditionalBlock`.
- `name` (text): The name of the field.
- `type` (Type): An object representing the field's type.
- `default` (value, optional): The default value for the field, or the value of a constant.
- `constant` (true or false): Whether the field is a `const`.
- `offset` (Expression, FieldReference, ElementReference, FunctionCall, integer or none): Where the field is, if it is at an offset.

### 6.7. `Enum`
Represents an `enum` definition.
- `name` (text): The name of the enum.
- `base_type` (IntegerType or VarintType): The underlying integer type for the enum.
- `values` (map of name to integer): Maps member names to their integer values.

### 6.8. `Instance`
Represents a data `instance` definition.
- `name` (text): The name of the instance.
- `scheme_name` (text): The name of the base scheme for this instance.
- `values` (map of name to value): A map of the explicitly set field values. For a derived instance, this is the base instance's values with the overrides applied.

### 6.9. Type and Reference Objects
- **`IntegerType(Type)`**: `bits`, `signed`, `endian` (`be`, `le` or `dyn`)
- **`VarintType(Type)`**: `bits`, `signed`, `encoding` (`leb128`, `zigzag`, `vlq` or `sqlite`)
- **`FloatType(Type)`**: `bits`, `endian`
- **`BitType(Type)`**: `bits`. Also for `bit<SIZE>` if the data does not decide the size.
- **`SizedBitType(Type)`**: `signed`, `size` (like that of a `SizedType`), for `sbit<SIZE>` and for `bit<SIZE>` if the data decides the size.
- **`UnaryType(Type)`**: The type `unary`.
- **`RiceType(Type)`**: `size` (like that of a `SizedType`).
- **`SchemeType(Type)`**: Represents a field whose type is another scheme. `name`, and `arguments` (ordered list of Expression, FieldReference, ElementReference, FunctionCall or integer).
- **`EnumType(Type)`**: Represents a field whose type is an enum.
- **`ArrayType(Type)`**: `element_type`, `size` (which is an integer, `FieldReference`, `ElementReference`, `FunctionCall`, `Expression`, `Rest` or `Until`). A calculation without references is stored as its result.
- **`StringType(Type)`**: `encoding`, `size` (which is an integer, `FieldReference`, `ElementReference`, `FunctionCall`, `Expression`, `Rest` or `UntilZero`).
- **`SizedType(Type)`**: `type`, `size` (which is an integer, `FieldReference`, `ElementReference`, `FunctionCall` or `Expression`).
- **`Rest`**: The size `...`.
- **`Until`**: The size `until (CONDITION)`, with the `condition` as an Expression.
- **`UntilZero`**: The size `until 0`.
- **`FieldReference`**: Represents a reference to another field (e.g., `$list_size`).
  - `path` (text): The path to the referenced field (e.g., "list_size" or "header.length").
- **`ElementReference`**: Represents a reference to an element of an array (e.g., `$entries[0].size`).
  - `array` (text): The path to the array (e.g., "entries").
  - `index` (Expression, Choice, FieldReference, ElementReference, FunctionCall, EnumMemberReference or integer): The index.
  - `member` (text or none): The path to a field of the element (e.g., "size"), if the elements are schemes.
- **`FunctionCall`**: Represents a function (e.g., `remaining()`).
  - `name` (text): `remaining`, `end`, `index`, `count`, `number` or `previous`.
  - `arguments` (ordered list): For `count`, the FieldReference of the array. For `number`, the FieldReference and the base, which is 10 if the schema has none. For `previous`, the FieldReference and the value for the first element, which is like the side of an `Expression`. Empty for the others.
- **`Choice`**: Represents `condition ? then : otherwise`.
  - `condition`, `then`, `otherwise`: Like the sides of an `Expression`.
- **`EnumMemberReference`**: Represents a reference to a member of an enum (e.g., `PacketType.CHAT_MESSAGE`).
  - `path` (text): The full path to the enum member.

### 6.10. `EndianStatement`
Represents `endian = be;` or `endian = le;`.
- `endian` (text): `be` or `le`.

### 6.11. `Variable`
Represents a calculated variable, such as `let size = count * 4;`. It is not a `Field`, because it is not in the data.
- `name` (text): The name of the variable.
- `value` (Expression, Choice, FieldReference, ElementReference, FunctionCall, EnumMemberReference or integer): The calculation.
