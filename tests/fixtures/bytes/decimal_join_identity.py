def header(data: bytes) -> str:
    rows = []
    rows.append("hello" + ",".join(str(b) for b in data))
    return "\n".join(rows)


# With no bytes to format, the singleton join returns the original prefix.
prefix = "hello"
print(header(b"") is prefix, header(b"X") is prefix)
