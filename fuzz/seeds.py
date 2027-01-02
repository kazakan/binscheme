"""Writes the inputs that fuzzing starts from into `fuzz/corpus`.

They are the samples in `tests/formats` and the schemas in the tests and examples.
"""

import re
from pathlib import Path

ROOT = Path(__file__).parent.parent
CORPUS = ROOT / "fuzz/corpus"


def samples(name):
    """The bytes of every sample of a format. See tests/formats/README.md."""
    found = []
    for line in (ROOT / f"tests/formats/{name}.txt").read_text("utf-8").splitlines():
        if line.startswith("["):
            found.append(b"")
        elif found and line and " = " not in line and line[0] != "#":
            for part in line.split():
                byte, _, count = part.partition("*")
                found[-1] += bytes.fromhex(byte) * int(count or 1)
    return found


def write(target, name, data):
    path = CORPUS / target / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


for index, path in enumerate(sorted((ROOT / "examples/formats").iterdir())):
    for number, data in enumerate(samples(path.stem)):
        # Long inputs only make fuzzing slow.
        if len(data) < 4000:
            write("formats", f"{path.stem}-{number}", bytes([index]) + data)
            schema = re.sub(r"\s*//.*", "", path.read_text("utf-8")).encode()
            write("schemas", f"{path.stem}-{number}", schema + b"\xff" + data)

data = bytes([2, 1, 0, 3, 65, 66, 67, 0, 0x81, 1, 4, 0, 0, 0, 9, 8, 7, 6, 5])
for path in (ROOT / "crates/binscheme/tests").glob("*.rs"):
    source = path.read_text("utf-8")
    strings = re.findall(r'r#"(.*?)"#|"((?:[^"\\]|\\.)*)"', source, re.DOTALL)
    for number, (raw, text) in enumerate(strings):
        # Joined lines and escaped characters.
        text = raw or re.sub(r"\\\n\s*", "", text).replace('\\"', '"').replace("\\n", "\n")
        if "scheme " in text and "{" in text:
            write("schemas", f"{path.stem}-{number}", text.encode() + b"\xff" + data)
