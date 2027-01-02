"""Codecs on Python objects. The binary format is tested in crates/binscheme."""

import copy
import io
import json
import pickle
import struct
import threading
from pathlib import Path

import pytest

from binscheme_parser import CodecError, EnumValue, load, loads
from binscheme_parser import data_structures as ds

FIXTURES = Path(__file__).parent / "fixtures"


@pytest.fixture(scope="module")
def network():
    return load(FIXTURES / "network.binscheme")


def test_network_packets(network):
    packet = network.codec("Packet")
    chat = {"sequence_id": 7, "type": 1, "message": "안녕"}
    data = struct.pack(">IBB", 7, 1, 6) + "안녕".encode()
    assert packet.encode(chat) == data
    assert packet.decode(data) == {**chat, "msg_len": 6}
    assert list(packet.decode(data)) == ["sequence_id", "type", "msg_len", "message"]

    update = {
        "sequence_id": 2**32 - 1,
        "type": ds.EnumMemberReference("PacketType.PLAYER_UPDATE"),
        "player_name": "dododo",
        "position": {"x": 1.0, "y": 2.5, "z": -3},
        "item_ids": [1, 2, 3],
    }
    data = struct.pack(">IB16s3fB3I", 2**32 - 1, 2, b"dododo", 1, 2.5, -3, 3, 1, 2, 3)
    assert packet.encode(update) == data
    decoded = packet.decode(data)
    assert decoded == {**update, "type": 2, "inventory_count": 3}
    assert packet.encode(decoded) == data


def test_enum_values(network):
    packet = network.codec("Packet")
    kind = packet.decode(struct.pack(">IBB", 0, 1, 0))["type"]
    assert kind == 1 and isinstance(kind, EnumValue)
    assert (kind.path, kind.name, str(kind)) == (
        "PacketType.CHAT_MESSAGE", "CHAT_MESSAGE", "PacketType.CHAT_MESSAGE",
    )
    assert repr(kind) == "<PacketType.CHAT_MESSAGE: 1>"
    assert json.dumps(kind) == "1"
    for other in (pickle.loads(pickle.dumps(kind)), copy.deepcopy(kind)):
        assert (other, other.path) == (kind, kind.path)
    unknown = packet.decode(struct.pack(">IB", 0, 200))["type"]
    assert type(unknown) is int and unknown == 200


def test_arrays():
    codec = loads(
        "scheme S { uint8_be n; array<uint8_le, $n> raw; array<int8_be, 2> small;"
        " array<int32_le, 2> wide; array<uint64_be, 1> big; }"
    ).codec("S")
    value = {"raw": b"\x00\xff", "small": [-1, 127], "wide": [-(2**31), 5], "big": [2**64 - 1]}
    data = b"\x02\x00\xff\xff\x7f" + struct.pack("<2i", -(2**31), 5) + b"\xff" * 8
    assert codec.decode(data) == {"n": 2, **value}
    for raw in (b"\x00\xff", bytearray(b"\x00\xff"), [0, 255], (0, 255)):
        assert codec.encode({**value, "raw": raw}) == data


def test_bit_arrays():
    codec = loads("scheme S { uint8_be n; array<bit1, $n> flags; array<bit3, 3> x; }").codec("S")
    value = {"flags": [True, False] + [1] * 7, "x": (1, 2, 3)}
    data = b"\x09\xbf\x94\xc0"
    assert codec.encode(value) == data
    assert codec.decode(data) == {"n": 9, "flags": [1, 0] + [1] * 7, "x": [1, 2, 3]}


def test_input_types(network):
    packet = network.codec("Packet")
    data = struct.pack(">IB", 1, 9)
    expected = packet.decode(data)
    assert packet.decode(bytearray(data)) == expected
    assert packet.decode(memoryview(b"xx" + data)[2:]) == expected
    with pytest.raises(TypeError, match="not str"):
        packet.decode("text")


def test_consecutive_packets(network):
    packet = network.codec("Packet")
    packets = [{"sequence_id": i, "type": 1, "message": "m" * i} for i in range(4)]
    stream = b"".join(map(packet.encode, packets))
    offset, found = 0, []
    while offset < len(stream):
        value, offset = packet.decode_prefix(stream, offset)
        found.append(value["message"])
    assert found == ["", "m", "mm", "mmm"]
    with pytest.raises(CodecError) as caught:
        packet.decode_prefix(stream[:-1], len(stream) - 9)
    assert caught.value.offset == len(stream) - 3
    with pytest.raises(ValueError):
        packet.decode_prefix(stream, len(stream) + 1)


def test_decode_many(network):
    packet = network.codec("Packet")
    packets = [{"sequence_id": i, "type": 1, "message": "m" * i} for i in range(4)]
    packets.append({"sequence_id": 4, "type": 9})
    stream = b"".join(map(packet.encode, packets))
    values = packet.decode_many(stream)
    assert values == [packet.decode(packet.encode(p)) for p in packets]
    assert packet.decode_many(b"") == []
    with pytest.raises(CodecError) as caught:
        packet.decode_many(stream[:-1])
    assert (caught.value.path, caught.value.offset) == ("[4].type", len(stream) - 1)


def test_encode_to(network, tmp_path):
    packet = network.codec("Packet")
    packets = [{"sequence_id": i, "type": 1, "message": "m" * i} for i in range(4)]
    stream = b"".join(map(packet.encode, packets))
    with open(tmp_path / "packets", "wb") as file:
        assert packet.encode_to(file, packets) is None
        packet.encode_to(file, [])
        packet.encode_to(file, tuple(packets))
    assert (tmp_path / "packets").read_bytes() == stream * 2

    # Each packet is written before the next one is taken from the generator.
    file = io.BytesIO()

    def generate():
        for value in packets:
            assert file.getvalue() == b"".join(map(packet.encode, packets[:value["sequence_id"]]))
            yield value

    packet.encode_to(file, generate())
    assert file.getvalue() == stream


def test_encode_to_errors(network):
    packet = network.codec("Packet")
    good = {"type": 1, "message": "a"}
    file = io.BytesIO()
    with pytest.raises(CodecError) as caught:
        packet.encode_to(file, [good, good, {"type": 1, "message": 5}, good])
    assert caught.value.path == "[2].message"
    assert file.getvalue() == packet.encode(good) * 2

    def broken():
        yield good
        raise LookupError("no more")

    file = io.BytesIO()
    with pytest.raises(LookupError, match="no more"):
        packet.encode_to(file, broken())
    assert file.getvalue() == packet.encode(good)

    file.close()
    with pytest.raises(ValueError, match="closed"):
        packet.encode_to(file, [good])
    with pytest.raises(TypeError):
        packet.encode_to(io.StringIO(), [good])
    with pytest.raises(AttributeError):
        packet.encode_to("name", [good])
    with pytest.raises(TypeError):
        packet.encode_to(io.BytesIO(), 5)
    with pytest.raises(CodecError, match="takes no bytes") as caught:
        codec = loads("scheme S { array<uint8_be, 0> a; }").codec("S")
        codec.encode_to(io.BytesIO(), [{"a": b""}])
    assert caught.value.path == "[0]"


def test_encode_to_files_that_take_only_some_bytes(network):
    class Raw(io.RawIOBase):
        def __init__(self, sizes):
            self.sizes = iter(sizes)
            self.data = b""

        def write(self, data):
            size = next(self.sizes, len(data))
            self.data += data[:size or 0]
            return size

    packet = network.codec("Packet")
    packets = [{"sequence_id": i, "type": 1, "message": "hello"} for i in range(2)]
    stream = b"".join(map(packet.encode, packets))
    file = Raw([1, 3])
    packet.encode_to(file, packets)
    assert file.data == stream
    with pytest.raises(BlockingIOError):
        packet.encode_to(Raw([1, None]), packets)
    with pytest.raises(OSError, match="no more bytes"):
        packet.encode_to(Raw([0]), packets)

    class Collector:
        def __init__(self):
            self.parts = []

        def write(self, data):
            self.parts.append(data)

    collector = Collector()
    packet.encode_to(collector, packets)
    assert collector.parts == [packet.encode(p) for p in packets]


def test_decode_columns(network):
    packet = network.codec("Packet")
    position = {"x": 1.5, "y": 0.0, "z": 0.0}
    update = {"type": 2, "player_name": "a", "position": position, "item_ids": [5]}
    stream = packet.encode({"type": 1, "message": "hi"}) + packet.encode(update)
    for data in (stream, bytearray(stream), memoryview(stream)):
        columns = packet.decode_columns(data, ("position.x", "type", "message", "position"))
        assert columns == {
            "position.x": [None, 1.5],
            "type": [1, 2],
            "message": ["hi", None],
            "position": [None, position],
        }
        assert isinstance(columns["type"][0], EnumValue)
    assert packet.decode_columns(b"", ["type"]) == {"type": []}
    with pytest.raises(CodecError, match="position.w: scheme `Packet` has no such field"):
        packet.decode_columns(stream, ["position.w"])
    with pytest.raises(TypeError):
        packet.decode_columns(stream, "type")


def test_view(network):
    packet = network.codec("Packet")
    position = {"x": 1.5, "y": 0.0, "z": 0.0}
    update = {"type": 2, "player_name": "a", "position": position, "item_ids": [5]}
    data = packet.encode(update)
    source = bytearray(data)
    view = packet.view(source)
    source[:] = b"\xff" * len(source)
    assert dict(view) == packet.decode(data)
    assert list(view) == view.keys() == list(packet.decode(data))
    assert len(view) == 6
    assert isinstance(view["type"], EnumValue)
    assert view["position.x"] == view.get("position.x") == 1.5
    assert "position.x" in view and "position" in view
    for missing in ("message", "nope", "position.w", "item_ids.x"):
        assert missing not in view
        assert view.get(missing) is None
        assert view.get(missing, 3) == 3
        with pytest.raises(KeyError, match=missing):
            view[missing]


def test_view_errors(network):
    packet = network.codec("Packet")
    data = struct.pack(">IBB", 0, 1, 2) + b"\xff\xff"
    view = packet.view(data)
    assert view["msg_len"] == 2
    with pytest.raises(CodecError) as caught:
        view["message"]
    assert (caught.value.path, caught.value.offset) == ("message", 6)
    for wrong in (data[:-1], data + b"x"):
        with pytest.raises(CodecError):
            packet.view(wrong)


def test_instances():
    schema = load(FIXTURES / "complex.binscheme")
    instance = schema.instances["complex_instance"]
    data = schema.codec(instance.scheme_name).encode(instance.values)
    assert data == b"\x02\x01\x02\x00\x03\x04\x00"


@pytest.mark.parametrize(
    "change, path, message",
    [
        ({"sequence_id": "1"}, "sequence_id", "expected an integer, not str"),
        ({"sequence_id": 1.5}, "sequence_id", "expected an integer, not float"),
        ({"sequence_id": -1}, "sequence_id", "-1 is out of range (0 to 4294967295)"),
        ({"sequence_id": 2**200}, "sequence_id", "the integer is out of range"),
        ({"type": ds.EnumMemberReference("Other.X")}, "type", "not in this enum"),
        ({"position": []}, "position", "expected a dict with the fields of a scheme, not list"),
        ({"position": {"x": 1, "y": 2}}, "position.z", "a value is missing"),
        ({"item_ids": [1, None]}, "item_ids[1]", "expected an integer, not NoneType"),
        ({"item_ids": "12"}, "item_ids", "expected a list, not str"),
        ({"inventory_count": 3}, "item_ids", "has 1 elements, but `inventory_count` is 3"),
        ({"player_name": b"x"}, "player_name", "expected a str, not bytes"),
        ({"message": "x"}, "message", "must not be set"),
        ({"nope": 1}, "nope", "scheme `Packet` has no such field"),
        ({5: 1}, "5", "scheme `Packet` has no such field"),
    ],
)
def test_encode_errors(network, change, path, message):
    value = {
        "type": 2,
        "player_name": "a",
        "position": {"x": 1, "y": 2, "z": 3},
        "item_ids": [1],
    }
    packet = network.codec("Packet")
    packet.encode(value)
    with pytest.raises(CodecError) as caught:
        packet.encode({**value, **change})
    assert caught.value.path == path
    assert message in caught.value.message
    assert caught.value.offset is None


def test_decode_errors(network):
    with pytest.raises(CodecError) as caught:
        network.codec("Packet").decode(struct.pack(">IBB", 0, 1, 5) + b"abc")
    error = caught.value
    assert (error.path, error.offset) == ("message", 6)
    assert str(error) == "message: needs 5 bytes, but only 3 are left (at byte 6)"
    assert str(pickle.loads(pickle.dumps(error))) == str(error)


def test_limits():
    schema = loads("scheme S { uint8_be more; if (more == 1) { S next; } }")
    nested = b"\x01" * 64 + b"\x00"
    with pytest.raises(CodecError, match="64 levels"):
        schema.codec("S").decode(nested)
    deeper = schema.codec("S", max_depth=65)
    assert deeper.encode(deeper.decode(nested)) == nested

    cycle = {"more": 1}
    cycle["next"] = cycle
    with pytest.raises(CodecError, match="64 levels"):
        schema.codec("S").encode(cycle)


def test_deep_nesting_does_not_overflow_a_small_stack():
    codec = loads(
        "scheme S { uint8_be more; if (more == 1) { array<array<S, 1>, 1> next; } }"
    ).codec("S", max_depth=100_000)
    value = {"more": 0}
    for _ in range(5_000):
        value = {"more": 1, "next": [[value]]}
    calls = [lambda: codec.decode(b"\x01" * 5_000 + b"\x00"), lambda: codec.encode(value)]
    messages = []

    def run():
        for call in calls:
            with pytest.raises(CodecError) as caught:
                call()
            messages.append(caught.value.message)

    previous = threading.stack_size(512 * 1024)
    try:
        thread = threading.Thread(target=run)
        thread.start()
        thread.join()
    finally:
        threading.stack_size(previous)
    assert messages == ["schemes and arrays are nested too deeply for the stack"] * 2


def test_schemas_without_a_codec(network):
    with pytest.raises(KeyError):
        network.codec("Nope")
    copied = copy.deepcopy(network)
    assert copied == network
    with pytest.raises(ValueError, match="load"):
        copied.codec("Packet")


def test_formats_with_their_own_rules():
    schema = loads(
        """
        scheme Body(kind) {
            if (kind == 1) { uint16_be size; } else { array<uint8_be, ...> raw; }
        }
        scheme Chunk {
            uint8_be length;
            uint8_be kind;
            sized<Body($kind), $length - 2> body;
        }
        scheme File {
            const uint16_be magic = 0xCAFE;
            array<Chunk, until (kind == 0)> chunks;
            uint8_be offset;
            at ($offset) string_utf8<until 0> name;
        }
        """
    )
    codec = schema.codec("File")
    value = {
        "chunks": [
            {"kind": 1, "body": {"size": 5}},
            {"kind": 2, "body": {"raw": b"xy"}},
            {"kind": 0, "body": {"raw": b""}},
        ],
        "offset": 15,
        "name": "a",
    }
    data = b"\xca\xfe\x04\x01\x00\x05\x04\x02xy\x02\x00\x0f\x00\x00a\x00"
    assert codec.encode(value) == data
    decoded = codec.decode(data)
    assert decoded["magic"] == 0xCAFE
    assert decoded["chunks"][1] == {"length": 4, "kind": 2, "body": {"raw": b"xy"}}
    assert codec.encode(decoded) == data
    assert codec.view(data)["name"] == "a"
    with pytest.raises(CodecError, match="must be 51966"):
        codec.decode(b"\xca\xff" + data[2:])


def test_parameters():
    schema = loads("scheme Image(w, h) { array<uint16_le, $w * $h> pixels; }")
    codec = schema.codec("Image", {"w": 2, "h": 1})
    assert codec.decode(b"\1\0\2\0") == {"pixels": [1, 2]}
    assert codec.encode({"pixels": [1, 2]}) == b"\1\0\2\0"
    with pytest.raises(ValueError, match="needs parameters: h"):
        schema.codec("Image", {"w": 2})
    with pytest.raises(ValueError, match="no parameter `d`"):
        schema.codec("Image", {"w": 2, "h": 1, "d": 3})


def test_overlap_limit():
    schema = loads(
        "scheme P { at (0) array<uint8_be, 4> x; } scheme S { uint8_be n; array<P, $n> ps; }"
    )
    data = b"\x09abc"
    with pytest.raises(CodecError, match="8 times"):
        schema.codec("S").decode(data)
    assert len(schema.codec("S", max_overlap=9).decode(data)["ps"]) == 9


def test_gap_limit():
    schema = loads("scheme S { uint64_be o; at ($o) uint8_be x; }")
    with pytest.raises(CodecError, match="x: more than 16777216 bytes belong to no field"):
        schema.codec("S").encode({"o": 2**32, "x": 1})
    value = {"o": 12, "x": 1}
    assert schema.codec("S", max_gap_bytes=4).encode(value) == b"\0" * 7 + b"\x0c\0\0\0\0\1"
    with pytest.raises(CodecError, match="more than 3 bytes"):
        schema.codec("S", max_gap_bytes=3).encode(value)


NUMBER_TYPES = {
    "int8_be": "b",
    "uint16_be": "H",
    "int16_le": "h",
    "uint32_le": "I",
    "int32_be": "i",
    "uint64_be": "Q",
    "int64_le": "q",
    "float32_be": "f",
    "float32_le": "f",
    "float64_be": "d",
    "float64_le": "d",
}


@pytest.mark.parametrize("name", NUMBER_TYPES)
def test_number_arrays_match_struct(name):
    code = NUMBER_TYPES[name]
    order = "<" if name.endswith("_le") else ">"
    if code in "fd":
        values = [0.0, -0.0, 1.5, -2.25, 7, float("inf"), 1e-40]
    else:
        bits = 8 * struct.calcsize("=" + code)
        low = -(1 << bits - 1) if code.islower() else 0
        high = low + (1 << bits) - 1
        values = [low, 0, 1, True, high]
    codec = loads(f"scheme A {{ uint8_be n; array<{name}, $n> x; }}").codec("A")
    expected = bytes([len(values)]) + struct.pack(f"{order}{len(values)}{code}", *values)
    assert codec.encode({"x": values}) == expected
    assert codec.encode({"x": tuple(values)}) == expected
    assert codec.encode({"x": []}) == b"\0"


@pytest.mark.parametrize(
    "type_name, values, path, message",
    [
        ("uint16_be", [1, 65536], "x[1]", "65536 is out of range (0 to 65535)"),
        ("uint16_be", [1, 2, "3"], "x[2]", "expected an integer, not str"),
        ("uint16_be", [2**200], "x[0]", "the integer is out of range"),
        ("float32_be", [1.0, 1e39], "x[1]", "is out of range for a 32-bit float"),
        ("float32_be", [None], "x[0]", "expected a number, not NoneType"),
        ("uint16_be", 5, "x", "expected a list, not int"),
    ],
)
def test_number_array_errors(type_name, values, path, message):
    codec = loads(f"scheme A {{ array<{type_name}, ...> x; }}").codec("A")
    with pytest.raises(CodecError) as error:
        codec.encode({"x": values})
    assert error.value.path == path
    assert message in error.value.message


def test_list_that_shrinks_while_it_is_written():
    class Clearing:
        def __index__(self):
            values.clear()
            return 1

    codec = loads("scheme A { uint8_be n; array<uint16_be, $n> x; }").codec("A")
    values = [Clearing(), 2, 3]
    with pytest.raises(CodecError, match="changed while it was written"):
        codec.encode({"x": values})


def test_variable_length_integers_and_bit_operators():
    schema = loads("""
        enum Kind : uint8_leb128 { NUMBER = 0, TEXT = 2 }
        scheme Message {
            uint32_leb128 tag;
            if (tag & 7 == Kind.TEXT) {
                uint32_leb128 length;
                string_utf8<$length> text;
            } else {
                int64_zigzag number;
            }
        }
        scheme Numbers { uint8_be n; array<int64_leb128, $n>>1> items; }
    """)
    message = schema.codec("Message")
    # The example of the Protocol Buffers documentation.
    assert message.encode({"tag": 2 << 3 | 2, "text": "testing"}) == b"\x12\x07testing"
    for number in (0, -1, 150, 2**63 - 1, -(2**63)):
        value = {"tag": 8, "number": number}
        assert message.decode(message.encode(value)) == value
    data = message.encode({"tag": 8, "number": 1}) + b"\x12\x02hi"
    assert message.decode_columns(data, ["number", "text"]) == {
        "number": [1, None],
        "text": [None, "hi"],
    }
    assert message.view(b"\x12\x02hi")["text"] == "hi"
    with pytest.raises(CodecError, match="more than 5 bytes"):
        message.decode(b"\x80" * 6)

    numbers = schema.codec("Numbers")
    data = numbers.encode({"items": [300, -1]})
    assert data == b"\x04\xac\x02\x7f"
    assert numbers.decode(data) == {"n": 4, "items": [300, -1]}

    assert schema.enums["Kind"].base_type == ds.VarintType(8, False, "leb128")
    size = schema.schemes["Numbers"].fields["items"].type.size
    assert size == ds.Expression(ds.FieldReference("n"), ">>", 1)


def test_streams_of_bits():
    schema = loads(
        "packed scheme Part { bit4 size; array<rice<$size>, 2> items; }"
        " scheme Block { array<Part, 2> parts; float16_be level; uint32_vlq next; }"
    )
    block = schema.codec("Block")
    value = {
        "parts": [{"size": 1, "items": [0, 1]}, {"size": 0, "items": [0, -1]}],
        "level": -1.5,
        "next": 300,
    }
    data = block.encode(value)
    assert data == bytes([0b0001_10_01, 0b0_0000_1_01]) + b"\xbe\x00\x82\x2c"
    assert block.decode(data) == value
    assert block.view(data)["level"] == -1.5
    assert block.decode_columns(data * 2, ["next"]) == {"next": [300, 300]}
    with pytest.raises(CodecError, match="level"):
        block.encode({**value, "level": 1e6})


def test_sums_over_elements():
    schema = loads(
        "scheme Event { uint32_vlq delta; let time = previous(time, 0) + delta; }"
        " scheme Track { array<Event, ...> events; let n = count(events); }"
    )
    track = schema.codec("Track")
    value = track.decode(b"\x05\x82\x2c\x01")
    assert [event["time"] for event in value["events"]] == [5, 305, 306]
    assert value["n"] == 3
    assert track.encode({"events": [{"delta": d} for d in (5, 300, 1)]}) == b"\x05\x82\x2c\x01"


def test_remaining_bytes_and_elements():
    schema = loads(
        """
        scheme Entry { uint8_be tag; uint8_be size; }
        scheme S {
            uint8_be n;
            array<Entry, $n> entries;
            array<array<uint8_be, $entries[index()].size>, $n> parts;
            if (remaining() > 2) { array<uint8_be, remaining() - 2> extra; }
            uint16_be crc;
        }
        """
    )
    codec = schema.codec("S")
    value = {
        "entries": [{"tag": 1, "size": 1}, {"tag": 2, "size": 2}],
        "parts": [b"a", b"bc"],
        "crc": 258,
    }
    data = b"\x02\x01\x01\x02\x02abc\x01\x02"
    assert codec.encode(value) == data
    assert codec.decode(data) == {"n": 2, **value}
    assert dict(codec.view(data)) == {"n": 2, **value}
    longer = {**value, "extra": b"xyz"}
    data = b"\x02\x01\x01\x02\x02abcxyz\x01\x02"
    assert codec.encode(longer) == data
    assert codec.decode(data) == {"n": 2, **longer}
    assert codec.decode_columns(data, ["extra"]) == {"extra": [b"xyz"]}
    # One size does not fit.
    with pytest.raises(CodecError) as e:
        codec.encode({**value, "parts": [b"a", b"b"]})
    assert e.value.path == "parts[1]"


def test_calculated_variables():
    schema = loads(
        """
        scheme Frame {
            bit1 long; bit7 high;
            if (long) { uint8_be low; }
            let _base = high << 8;
            let length = long ? _base | low : high;
            string_utf8<4> octal;
            let mode = number(octal, 8);
            array<uint8_be, $length> payload;
        }
        """
    )
    codec = schema.codec("Frame")
    data = b"\x81\x010755" + bytes(257)
    value = {"long": 1, "high": 1, "low": 1, "octal": "0755", "payload": bytes(257)}
    decoded = codec.decode(data)
    assert list(decoded) == ["long", "high", "low", "length", "octal", "mode", "payload"]
    assert decoded == {**value, "length": 257, "mode": 0o755}
    assert codec.encode(value) == data
    assert codec.encode(decoded) == data
    view = codec.view(data)
    assert dict(view) == decoded
    assert "_base" not in view
    assert codec.decode_columns(data, ["length"]) == {"length": [257]}
    del value["long"], value["high"], value["low"]
    assert codec.encode(value) == data
    assert codec.encode({**value, "length": 257}) == data
    value.update(long=1, high=1, low=1)
    with pytest.raises(CodecError, match="calculated as 257, but 5 is given") as e:
        codec.encode({**value, "length": 5})
    assert e.value.path == "length"
