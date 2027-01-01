from typing import Optional


class SchemaError(ValueError):
    """The first problem found while loading a schema."""

    def __init__(
        self,
        message: str,
        file: Optional[str] = None,
        line: Optional[int] = None,
        column: Optional[int] = None,
    ):
        super().__init__(message, file, line, column)
        self.message = message
        self.file = file
        self.line = line
        self.column = column

    def __str__(self) -> str:
        place = [str(p) for p in (self.file, self.line, self.column) if p is not None]
        return ":".join(place) + f": {self.message}" if place else self.message


class CodecError(ValueError):
    """Why a value could not be read or written."""

    def __init__(self, message: str, path: str = "", offset: Optional[int] = None):
        super().__init__(message, path, offset)
        self.message = message
        self.path = path
        self.offset = offset

    def __str__(self) -> str:
        text = f"{self.path}: {self.message}" if self.path else self.message
        return text if self.offset is None else f"{text} (at byte {self.offset})"
