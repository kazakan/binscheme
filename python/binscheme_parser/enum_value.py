class EnumValue(int):
    """An enum member that a codec read. It is equal to its integer value."""

    path: str

    def __new__(cls, value: int, path: str) -> "EnumValue":
        self = super().__new__(cls, value)
        self.path = path
        return self

    @property
    def name(self) -> str:
        """The member name, without the enum name."""
        return self.path.rpartition(".")[2]

    def __repr__(self) -> str:
        return f"<{self.path}: {int(self)}>"

    def __str__(self) -> str:
        return self.path

    def __reduce__(self):
        return EnumValue, (int(self), self.path)
