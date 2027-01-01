# Python API

`binscheme_parser` is a Python library that parses `.binscheme` files into a structured, in-memory representation. Parsing and checking are done by the Rust crate `binscheme-core`. Use it to inspect or analyze schemas, or to build tools around them, such as code generators or data validators.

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

## Classes

The classes are in `binscheme_parser.data_structures`. Their names and attributes are those of the [schema model](spec.md#6-schema-model), with these Python types:

| Schema model | Python |
| --- | --- |
| text | `str` |
| integer | `int` |
| map of name to X | `dict[str, X]` |
| ordered list of X | `list[X]` |
| none, or an absent value | `None` |

Values are `int`, `float`, `str`, `EnumMemberReference`, `list` for an array and `dict` for a nested scheme. `true` and `false` are stored as `1` and `0`.

`endian` is `"be"` or `"le"`. `encoding` is `"string_utf8"`, `"string_utf16_le"` or `"string_utf16_be"`.
