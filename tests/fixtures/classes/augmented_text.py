class Message:
    text: str
    raw: bytes

    def __init__(self, text: str, raw: bytes) -> None:
        self.text = text
        self.raw = raw


def select(m: Message) -> Message:
    print("receiver")
    return m


def change(m: Message, fail: bool) -> str:
    previous = m.text
    print("change", previous, fail)
    m.text = "changed"
    if fail:
        raise ValueError("side effect")
    return previous


def change_raw(m: Message) -> bytes:
    m.raw = b"mutated"
    return b"\x00b"


def run() -> None:
    m = Message("🍐", b"a\xff")
    select(m).text += change(m, False)
    print(m.text)
    select(m).raw += change_raw(m)
    print(m.raw)
    m.raw += m.raw
    print(m.raw)
    m.text += "é"
    print(m.text)
    try:
        select(m).text += change(m, True)
    except ValueError as error:
        print(str(error), m.text)


run()
