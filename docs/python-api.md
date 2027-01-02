# Python API

`binscheme_parser` is a Python library that parses `.binscheme` files into a structured, in-memory representation. The work is done by the Rust crate `binscheme`. Use it to inspect or analyze schemas, to read and write binary data, or to build tools such as code generators or data validators.

The language itself is described in [spec.md](spec.md).

## Loading a Schema

The primary entry point is the `load()` function, which takes a file path and returns a `SchemaCollection` object.

```python
import binscheme_parser

# Load the .binscheme file into a navigable object structure
schema_col = binscheme_parser.load('path/to/your/definitions.binscheme')
```

`loads()` parses a string instead. The string cannot use `import`, because there is no file that the paths could be relative to.

```python
schema_col = binscheme_parser.loads('scheme Point { uint8_be x; uint8_be y; }')
```

### Errors

A schema that breaks a rule of the specification raises `SchemaError`, a subclass of `ValueError`. Its `message`, `file`, `line` and `column` attributes describe the first problem; `file` is `None` for `loads()`. If the file passed to `load()` cannot be read, an `OSError` such as `FileNotFoundError` is raised.

```python
try:
    binscheme_parser.load('broken.binscheme')
except binscheme_parser.SchemaError as e:
    print(e)  # broken.binscheme:3:5: unknown type `Foo`
```

## Reading and Writing Binary Data

`codec()` returns an object that reads and writes the binary form of one scheme. Create it once and use it for every packet. These examples use the `network.binscheme` file [below](#example-parsing-a-complex-scheme).

```python
net_schema = binscheme_parser.load('network.binscheme')
packet = net_schema.codec('Packet')

data = packet.encode({'sequence_id': 7, 'type': 1, 'message': 'hello'})
# b'\x00\x00\x00\x07\x01\x05hello'

packet.decode(data)
# {'sequence_id': 7, 'type': <PacketType.CHAT_MESSAGE: 1>, 'msg_len': 5, 'message': 'hello'}
```

A scheme with [parameters](spec.md#47-parameters) needs their values:

```python
images = binscheme_parser.loads('scheme Image(w, h) { array<uint16_le, $w * $h> pixels; }')
image = images.codec('Image', {'w': 640, 'h': 480})
```

`codec()` raises `KeyError` when there is no such scheme, and `ValueError` when the parameters are not those of the scheme. A schema that was copied or unpickled has no codecs; load it again.

### Decoding

`decode()` takes `bytes`, `bytearray` or another contiguous buffer and returns a `dict` in declaration order. Fields of branches that do not apply are left out.

| Type | Decoded value |
| --- | --- |
| integer, also of variable length, bit field | `int` |
| float | `float` |
| string | `str` |
| enum | `EnumValue` for a member, otherwise `int` |
| `array<uint8_be, N>`, `array<uint8_le, N>` | `bytes` |
| other arrays | `list` |
| scheme | `dict` |
| calculated variable (`let`) | `int` |

[Calculated variables](spec.md#411-calculated-variables) are in the result like fields, except those whose name starts with `_`. To tell them from the data, look at the [schema](#navigating-the-schema).

`EnumValue` is an `int` that also has a `name`, such as `CHAT_MESSAGE`, and a `path`, such as `PacketType.CHAT_MESSAGE`.

`decode()` raises an error when bytes are left over. To read packets that follow each other, use `decode_prefix()`, which returns the value and the position after it:

```python
offset = 0
while offset < len(stream):
    value, offset = packet.decode_prefix(stream, offset)
```

### Reading Many Packets

`decode_many()` reads packets that follow each other until the data ends, and returns a `list` of what `decode()` returns:

```python
packets = packet.decode_many(stream)
```

`decode_columns()` reads only some fields of each packet, which is much faster. It returns a `dict` with one `list` per field. Packets without the field have `None` there, so all lists have the same length:

```python
columns = packet.decode_columns(stream, ['sequence_id', 'position.x'])
# {'sequence_id': [7, 8, 9], 'position.x': [None, 1.5, None]}
```

A field of a nested scheme is written with `.`, as in `position.x`. The fields of array elements cannot be selected. A name that the scheme does not have raises a `CodecError`.

An incomplete packet at the end is an error, and so is a packet that takes no bytes. The `path` of an error starts with the index of the packet, such as `[2].message`, and `offset` counts from the start of `data`.

### Views

`view()` finds the fields of one packet without converting them. Each field is converted when it is read, every time it is read. It is faster than `decode()` when you read one or two fields or when the packet is large; to read most fields of a small packet, `decode()` is as fast:

```python
view = packet.view(data)
if view['type'] == 2:
    print(view['player_name'], view['position.x'])
```

A view works like a read-only `dict`: `view['name']` raises `KeyError` when the packet does not have the field, and `view.get('name', default)`, `'name' in view`, `len(view)`, `view.keys()` and iteration are supported. The keys are the fields of the scheme itself, but reading also accepts fields of nested schemes, such as `position.x`. `dict(view)` is the same as `decode(data)`.

`view()` raises the errors of `decode()` for data of the wrong size. Invalid text is only an error when the field is read. `decode_columns()` also checks only the text that it returns.

A view of a `bytearray` or a `memoryview` copies the data, so later changes do not affect it.

### Encoding

`encode()` takes a `dict` and returns `bytes`. Enums can be given as an `int` or an `EnumMemberReference`, arrays as a `list` or a `tuple`, and arrays of 8-bit unsigned integers also as `bytes` or `bytearray`. The `values` of an instance can be encoded too.

Fields can be left out:

- A size field is computed from the data that refers to it, also in a calculation such as `$length - 8`. If it is given, it must match the data.
- A constant has its value. If it is given, it must be that value.
- The offset of a field at an offset is not computed, so it must be given. So are the elements of an array that other fields refer to, as in `$sizes[0]`.
- If a condition uses `remaining()` or `end()`, the names that are given [decide which branch applies](spec.md#49-functions).
- A calculated variable is not written. If it is given, it must be the calculated value. Integer, bit and enum fields in its calculation that are left out are [computed](spec.md#411-calculated-variables) from it, or from the size of the data that uses it:

  ```python
  schema = binscheme_parser.loads('''
      scheme Frame {
          uint8_be len;
          if (len == 254) { uint16_be len16; }
          let length = len < 254 ? len : len16;
          array<uint8_be, $length> payload;
      }
  ''')
  data = schema.codec('Frame').encode({'payload': bytes(300)})
  data[:3]  # b'\xfe\x01,': len is 254 and len16 is 300
  ```
- Other fields take their default value. Integers and bit fields without one are `0`; for other types a missing value is an error.

Names that the scheme does not have, and fields of branches that do not apply, are errors.

### Writing Many Packets

`encode_to()` writes packets that follow each other into a file that is open for writing bytes. It takes them from a `list`, a generator or another iterable, one at a time, and writes each one when it is complete. So the packets do not have to fit in memory together:

```python
def packets():
    for i in range(1_000_000):
        yield {'sequence_id': i, 'type': 1, 'message': 'hello'}

with open('packets.bin', 'wb') as file:
    packet.encode_to(file, packets())
```

`decode_many()` reads them again. This does not work for a scheme that takes the rest of the data, as with `...` as a size, because nothing tells where a packet ends.

`file` can be any object with a method `write()` that takes `bytes`, such as `gzip.open('packets.gz', 'wb')` or `socket.makefile('wb')`. It is called at least once for each packet. `encode_to()` neither flushes nor closes the file.

When a packet has an error, the packets before it are already written, and nothing of the packet itself. The `path` of the `CodecError` starts with the index of the packet, such as `[2].message`. A packet that takes no bytes is an error. Errors of the file and of the iterable are raised unchanged; if the file fails, a part of a packet may be written.

### Codec Errors

`CodecError`, a subclass of `ValueError`, is raised for data that does not fit the schema. `message` describes the problem, `path` is the field, such as `items[2].name`, and `offset` is the position in the input, or `None` when encoding.

### Limits

Four limits protect against malicious data. All can be changed for each codec:

```python
packet = net_schema.codec('Packet', max_depth=16, max_empty_elements=1000)
```

- `max_depth` (64) is how deeply schemes can be nested. Nesting that would overflow the stack is an error whatever this limit is.
- `max_empty_elements` (65536) is the longest array whose elements can take zero bytes. In the whole input, this many schemes and elements may take zero bytes, and 8 more for each byte of the input.
- `max_overlap` (8) is how many times the size of the input the [fields at offsets](spec.md#46-fields-at-an-offset) may take in total. They can overlap, so a small input could stand for a huge value.
- `max_gap_bytes` (16777216, which is 16 MiB) is how many bytes `encode()` may write in total that belong to no field. They fill the gaps before fields at offsets, so a small value with a large offset could need a lot of memory. The `0` bits of `unary` and `rice` count too, where a number has more than 8 bytes of them. Raise it to write files with larger gaps.

## Navigating the Schema

The returned `SchemaCollection` object provides dictionary-style access to all the definitions in the file.

```python
# Access a scheme by its name
human_scheme = schema_col.schemes['Human']

# Access a specific field within a scheme
level_field = human_scheme.fields['level']

# Access enums and instances similarly
packet_type_enum = schema_col.enums['PacketType']
```

## Example: Parsing a Complex Scheme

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

`fields` does not contain the fields inside conditionals. To visit every field in declaration order, use `iter_fields()`, which schemes and conditional blocks both have:

```python
names = [field.name for field in packet.iter_fields()]
# ['sequence_id', 'type', 'msg_len', 'message', 'player_name', ...]
```

Calculated variables are not in the data, so they are neither in `fields` nor in `iter_fields()`. They have their own class, `Variable`, and are in `variables` and `iter_variables()`:

```python
frame = binscheme_parser.loads('''
    scheme Frame { bit4 words; bit4 flags; let size = words * 4; array<uint8_be, $size> data; }
''').schemes['Frame']

list(frame.fields)     # ['words', 'flags', 'data']
list(frame.variables)  # ['size']
[type(item).__name__ for item in frame.body]  # ['Field', 'Field', 'Variable', 'Field']
```

## Classes

The classes are in `binscheme_parser.data_structures`. Their names and attributes are those of the [schema model](spec.md#6-schema-model), with these Python types:

| Schema model | Python |
| --- | --- |
| text | `str` |
| integer | `int` |
| map of name to X | `dict[str, X]` |
| ordered list of X | `list[X]` |
| none, or an absent value | `None` |
| true or false | `bool` |

Values in the schema, such as defaults and instances, are `int`, `float`, `str`, `EnumMemberReference`, `list` for an array and `dict` for a nested scheme. `true` and `false` are stored as `1` and `0`.

`endian` is `"be"`, `"le"` or `"dyn"`. The `encoding` of a string is `"string_utf8"`, `"string_utf16_le"` or `"string_utf16_be"`, and that of a `VarintType` is `"leb128"`, `"zigzag"`, `"vlq"` or `"sqlite"`.
