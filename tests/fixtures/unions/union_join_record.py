class Label:
    def __init__(self, title: str):
        self.text = title


def pick(value: Label | str | None) -> str:
    if isinstance(value, str):
        value = None

    def read() -> str:
        if value is None:
            return 'absent'
        return value.text

    return read()


print(pick("off"), pick(None), pick(Label('')), pick(Label('on')))
