# Python API

`binscheme_parser` is a Python library that parses `.binscheme` files into a structured, in-memory representation. Use it to inspect or analyze schemas, or to build tools around them, such as code generators or data validators.

The language itself is described in [spec.md](spec.md).

> **Status:** this page describes the target API. The current parser does not provide `body`, `Conditional`, `Expression`, `EnumType` or `FloatType.endian` yet.

## Loading a Schema

The primary entry point is the `load()` function, which takes a file path and returns a `SchemaCollection` object.

```python
import binscheme_parser

# Load the .binscheme file into a navigable object structure
schema_col = binscheme_parser.load('path/to/your/definitions.binscheme')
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

## Classes

The classes are in `binscheme_parser.data_structures`. Their names and attributes are those of the [schema model](spec.md#6-schema-model), with these Python types:

| Schema model | Python |
| --- | --- |
| text | `str` |
| integer | `int` |
| map of name to X | `dict[str, X]` |
| ordered list of X | `list[X]` |
| none, or an absent value | `None` |
