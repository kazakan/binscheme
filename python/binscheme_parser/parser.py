import os
from typing import Union

from . import _core
from . import data_structures as ds


def load(file_path: Union[str, "os.PathLike[str]"]) -> ds.SchemaCollection:
    """Loads a .binscheme file and everything it imports.

    Raises SchemaError when the schema is invalid, and OSError when file_path
    cannot be read.
    """
    return _core.load(file_path)


def loads(text: str) -> ds.SchemaCollection:
    """Parses a schema from a string. The schema cannot use imports.

    Raises SchemaError when the schema is invalid.
    """
    return _core.loads(text)
