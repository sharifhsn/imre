import retainer


class Observer:
    items: list[int]

    def __init__(self, items: list[int]) -> None:
        self.items = items

    def changed(self, value: int) -> int:
        assert retainer.first() == value
        self.items.append(value + 1)
        return self.items[0] + self.items[-1]


def start(items: list[int]) -> None:
    retainer.remember(items, Observer(items).changed)


def failing(value: int) -> int:
    raise ValueError("callback failed")


def releasing(value: int) -> int:
    retainer.release()
    return value + 1


def maximum(value: int) -> int:
    assert value == 18446744073709551615
    return value


class Label:
    text: str

    def __init__(self, count: int) -> None:
        self.text = "λ\0" * count

    def reenter(self, value: int) -> int:
        # Replace C's retained reference and then the Python field. The
        # outer FASTCALL still borrows the original text and its UTF-8 span.
        data = retainer.pin(b"\xff\0end", maximum)
        assert isinstance(data, bytes) and data == b"\xff\0end"
        self.text = "replaced"
        return maximum(value)


def keep_text(repeats: int) -> None:
    retainer.pin("é" * repeats, maximum)


def keep_marker(label: str) -> int:
    if label.startswith("keep"):
        retainer.pin(label, maximum)
    return len(label)


def scan(data: bytes) -> list[int]:
    return [keep_marker(x) for x in data.decode().split(":")]


def scan_bytes(data: bytes) -> None:
    for i, field in enumerate(data.split(b":")):
        # Ask C for its view even on iterations where it keeps no reference.
        assert retainer.buffer_bytes(field, 0) == field
        if i == 0 or i == 4:
            retainer.pin(field, maximum)
        elif i == 2:
            assert retainer.read_span() == b"\0\xff" * 8 + b"\0"
            retainer.release()


def main() -> None:
    try:
        retainer.describe()
    except TypeError as error:
        assert str(error) == "bad argument type for built-in operation"
    else:
        raise AssertionError("None treated as text")
    assert retainer.buffer_bytes(b"a\0b\xff", 5) == b"\xffb\0a"
    try:
        retainer.buffer_bytes(b"valid", 6)
    except SystemError:
        pass
    else:
        raise AssertionError("accepted a null bytes output pointer")
    try:
        retainer.buffer_bytes(b"", 7)
    except ValueError as error:
        assert str(error) == "��"
    except SystemError as error:
        assert "UTF-8" in str(error)
    else:
        raise AssertionError("missing formatted error")
    # These buffers must keep their addresses for as long as Python owns
    # them, even when C holds no references between calls.
    payloads = [part * 17 for part in [b"a", b"b", b"c", b"d", b"e"]]
    addresses = [retainer.buffer_address(data) for data in payloads]
    assert len(set(addresses)) == len(payloads)
    for i in range(len(payloads)):
        assert addresses[i] == retainer.buffer_address(payloads[i])

    # Only C roots the text after the producing frame leaves.
    keep_text(80)
    assert retainer.read_span() == b"\xc3\xa9" * 80 + b"\0"
    try:
        retainer.describe()
    except ValueError as error:
        assert str(error) == "160 bytes (" + "é" * 80 + ") %"
    else:
        raise AssertionError("missing formatted error")

    retainer.pin_args(37)
    label = Label(retainer.pinned_value())
    text = retainer.pin(label.text, label.reenter)
    assert isinstance(text, str) and text == "λ\0" * 37
    assert label.text == "replaced"
    assert retainer.read_span() == b"\xff\0end\0"
    try:
        retainer.describe()
    except ValueError as error:
        assert str(error) == "embedded null byte"
    else:
        raise AssertionError("expected an embedded NUL error")

    # Only C keeps the first field across later pulls and after scan returns.
    marker = "λ\0" * 40
    first, second, tail = scan(("keep" + marker + ":next" + marker + ":").encode())
    assert first == second == 84 and tail == 0
    assert retainer.read_span() == ("keep" + marker + "\0").encode()

    # Equal-width fields would fit the same buffer. Only C holds the first.
    records = b":abcdefghijklmnop:ABCDEFGHIJKLMNOP:0123456789abcdef"
    scan_bytes(b"\0\xff" * 8 + records + b":second:third:fourth:fifth:" + b"x" * 32)
    assert retainer.read_span() == b"second\0"

    assert retainer.buffer_bytes(b"a\x00\xff", 0) == b"a\x00\xff"
    assert retainer.buffer_bytes(b"", 1) == b""
    assert len(retainer.buffer_bytes(b"abcd", 1)) == 4
    assert retainer.buffer_bytes(b"", 4) == b"\x00\xff"
    try:
        retainer.buffer_bytes(b"", 2)
    except SystemError as error:
        assert str(error) == "Negative size passed to PyBytes_FromStringAndSize"
    else:
        raise AssertionError("expected a negative size error")
    try:
        retainer.buffer_bytes(b"", 3)
    except OverflowError as error:
        assert str(error) == "byte string is too large"
    else:
        raise AssertionError("expected a size overflow")

    items = [1]
    start(items)
    assert retainer.same(items) == 1
    assert retainer.same([1]) == 0
    items[0] = 10
    assert retainer.first() == 10
    assert retainer.replace_and_call(7) == 15
    print(f"{items[0]} {items[1]}")
    large = 100000000000000000000000000000000
    first = items[0]
    # Only C's retained tuple owns this computed integer across the callback.
    retainer.pin_args(large + first)
    assert retainer.replace_and_call(large) == 2 * large + 1
    assert retainer.pinned_value() == large + first

    retainer.remember(items, failing)
    try:
        retainer.replace_and_call(11)
    except ValueError as error:
        print(str(error))
    assert items[0] == 11

    retainer.remember(items, releasing)
    assert retainer.replace_and_call(19) == 20
    try:
        retainer.first()
    except RuntimeError as error:
        print(str(error))
    print(items[0])

    # Only C retains this list and bound receiver after start returns.
    start([2])
    assert retainer.replace_and_call(23) == 47
    # The module free hook releases these last references at shutdown.


if __name__ == "__main__":
    main()
