from collections.abc import Callable


class Reading:
    def __init__(self, label: str | bytes) -> None:
        self.label = label.decode() if isinstance(label, bytes) else label


class Line(Reading):
    def __init__(
        self, text: str | bytes, enabled: bool | None = None, *, extra: int | None = 1
    ) -> None:
        label = text.decode() if isinstance(text, bytes) else text
        super().__init__(label + str(extra) + ("!" if enabled is None else "?"))


class Message(Line):
    pass


def create(
    factory: Callable[[str | bytes], Reading] | type[Reading], text: str | bytes
) -> Reading:
    return factory(text)


print(create(Message, "text").label, create(Message, b"raw").label)
