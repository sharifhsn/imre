def copies(source: bytes) -> None:
    first = bytearray(source)
    first.append(33)
    second = bytearray(first)
    second.extend(b"?")
    print(len(first), len(second), len(bytearray()))
    print(bytes(first), bytes(second), source)
    frozen = bytes(second)
    second.append(46)
    print(frozen, bytes(second).lower())


copies(b"ABC")
copies(b"")
