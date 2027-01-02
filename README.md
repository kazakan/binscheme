# binScheme Parser

Describe a binary format once, then read and write it from Python or Rust.

A `.binscheme` file defines the layout of binary data, such as an image file or a network packet. This library turns it into a codec, with a core written in Rust, so there is no parsing code to write and no code to generate.

## Installation

```bash
pip install binscheme-parser
```

## Reading a PNG file

Save this as `png.binscheme`. It describes every chunk of a PNG image:

```
enum ChunkType : uint32_be {
    HEADER = 0x49484452,  // IHDR
    DATA = 0x49444154,    // IDAT
    END = 0x49454E44,     // IEND
}

scheme Png {
    const uint64_be signature = 0x89504E470D0A1A0A;
    array<Chunk, until (type == ChunkType.END)> chunks;
}

scheme Chunk {
    uint32_be length;
    ChunkType type;
    sized<Body($type), $length> body;
    uint32_be crc;
}

scheme Body(type) {
    if (type == ChunkType.HEADER) {
        uint32_be width;
        uint32_be height;
        uint8_be bit_depth;
        uint8_be color_type;
    }
    array<uint8_be, ...> data;  // the rest of the chunk
}
```

Then read an image:

```python
from pathlib import Path
from binscheme_parser import load

png = load('png.binscheme').codec('Png')
image = png.decode(Path('photo.png').read_bytes())

header = image['chunks'][0]['body']
print(header['width'], header['height'])  # 640 480
```

The result is made of plain `dict`, `list`, `int` and `bytes` values. A file with a wrong signature or a chunk that is cut off raises an error that says where the problem is.

## Writing a network packet

The same schema also writes data. Here it is a UDP packet, with the schema in a string:

```python
from binscheme_parser import loads

udp = loads('''
    scheme Udp {
        uint16_be source_port;
        uint16_be destination_port;
        uint16_be length;  // includes the 8 bytes of the header
        uint16_be checksum;
        array<uint8_be, $length - 8> payload;
    }
''').codec('Udp')

data = udp.encode({'source_port': 5000, 'destination_port': 53, 'payload': b'hello'})
# b'\x13\x88\x005\x00\r\x00\x00hello'

udp.decode(data)
# {'source_port': 5000, 'destination_port': 53, 'length': 13, 'checksum': 0, 'payload': b'hello'}
```

`length` was left out, so it is computed from the payload.

When you only need some of the fields, these are faster than decoding everything:

```python
udp.view(data)['destination_port']  # 53
udp.decode_columns(data + data, ['source_port'])  # {'source_port': [5000, 5000]}, from packets that follow each other
```

## More formats

[examples/formats](https://github.com/kazakan/binscheme/tree/main/examples/formats) has schemas of 29 formats that you can use or start from. The tests check them with sample data.

- **Images and media:** PNG, GIF, JPEG, TIFF, WAV, FLAC, MP4, Ogg, TrueType
- **Archives and programs:** ZIP, GZIP, TAR, ELF, WebAssembly, Java class files
- **Network:** Ethernet with IPv4, IPv6, TCP and UDP, DNS, TLS, HTTP/2, QUIC, WebSocket, MQTT, CoAP, RTP
- **Data:** SQLite, Protocol Buffers, MessagePack, CBOR, ASN.1 DER

## Documentation

- [Language specification](https://github.com/kazakan/binscheme/blob/main/docs/spec.md): the syntax and binary format of `.binscheme` files.
- [Python API](https://github.com/kazakan/binscheme/blob/main/docs/python-api.md): loading a schema, and reading and writing binary data from Python.
- [Rust API](https://github.com/kazakan/binscheme/blob/main/crates/binscheme/README.md): using the core, the crate `binscheme`, in a Rust program without Python.

## Development

The parser and the codec are a Rust crate, `crates/binscheme`. `crates/binscheme-py` connects it to the Python package in `python/binscheme_parser` with [PyO3](https://pyo3.rs). Building from source needs a [Rust toolchain](https://rustup.rs).

```bash
cargo test -p binscheme
pip install . pytest
pytest
```

Some functions have contracts that [Kani](https://model-checking.github.io/kani/) proves. [AGENTS.md](https://github.com/kazakan/binscheme/blob/main/AGENTS.md) explains how to run it, and the rules for changing the code.

## License

Copyright 2025 JunHyung Do

Licensed under the [Apache License 2.0](https://github.com/kazakan/binscheme/blob/main/LICENSE). Version 0.1.0 and earlier were released under the MIT License.
