"""Reads and writes samples of real formats with the schemas in examples/formats.

The samples and the values they must have are in tests/formats, described in its README.
crates/binscheme/tests/formats.rs checks the same samples without Python.
"""

import re
from pathlib import Path

import pytest

from binscheme_parser import load

ROOT = Path(__file__).parent.parent
SCHEMAS = ROOT / "examples" / "formats"
SAMPLES = ROOT / "tests" / "formats"


def read_samples(path):
    """The scheme of a file, and the title, data and expected values of each sample."""
    scheme, samples = None, []
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        if line.startswith("scheme "):
            scheme = line.removeprefix("scheme ")
        elif line.startswith("["):
            samples.append((line[1:-1], bytearray(), []))
        elif " = " in line:
            samples[-1][2].append(tuple(line.split(" = ", 1)))
        else:
            for part in line.split():
                byte, _, count = part.partition("*")
                samples[-1][1].extend(bytes.fromhex(byte) * int(count or 1))
    return scheme, samples


def cases():
    for path in sorted(SAMPLES.glob("*.txt")):
        scheme, samples = read_samples(path)
        for title, data, values in samples:
            yield pytest.param(path.stem, scheme, bytes(data), values, id=f"{path.stem}: {title}")


def lookup(value, path):
    for name, index in re.findall(r"(\w+)|\[(\d+)\]", path):
        value = value[name] if name else value[int(index)]
    return value


def check(value, expected, path):
    if expected.endswith(" elements"):
        assert len(value) == int(expected.split()[0]), path
    elif expected.startswith("hex "):
        assert value == bytes.fromhex(expected[4:]), path
    elif expected.startswith('"'):
        assert value == expected[1:-1], path
    elif expected == "{}":
        assert value == {}, path
    elif expected[0].isalpha():
        assert str(value) == expected, path
    else:
        number = float(expected) if "." in expected else int(expected)
        assert value == number and type(value) is type(number), path


def without(value, names):
    if isinstance(value, dict):
        return {k: without(v, names) for k, v in value.items() if k not in names}
    return [without(v, names) for v in value] if isinstance(value, list) else value


def test_every_schema_has_samples():
    schemas = {path.stem for path in SCHEMAS.glob("*.binscheme")}
    assert schemas == {path.stem for path in SAMPLES.glob("*.txt")}
    assert schemas


@pytest.mark.parametrize("name, scheme, data, expected", cases())
def test_format(name, scheme, data, expected):
    schema = load(SCHEMAS / f"{name}.binscheme")
    codec = schema.codec(scheme)
    value = codec.decode(data)
    assert expected
    for path, text in expected:
        check(lookup(value, path), text, path)
    assert codec.encode(value) == data

    view = codec.view(data)
    assert {key: view[key] for key in view} == value

    # Calculated variables may be left out. Their names are also fields in other schemes.
    schemes = schema.schemes.values()
    variables = {v.name for s in schemes for v in s.iter_variables()}
    variables -= {f.name for s in schemes for f in s.iter_fields()}
    assert codec.encode(without(value, variables)) == data
