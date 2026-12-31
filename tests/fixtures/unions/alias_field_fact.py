class Box:
    value: str | bytes
    def __init__(self, value: str | bytes) -> None:
        self.value = value
def bad(box: Box) -> str:
    if isinstance(box.value, bytes):
        return box.value.decode()
    return ''
print(bad(Box(b"hi")), bad(Box("string")))
