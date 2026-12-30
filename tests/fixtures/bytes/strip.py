def trim(data: bytes, chars: bytes | None) -> None:
    print(data.lstrip(chars), data.rstrip(chars), data.strip(chars))


data = b" \t\n\v\f\r\x1c\x80\xa0\r\n"
print(data.lstrip(), data.rstrip(), data.strip())
trim(data, None)
trim(b"", None)
trim(b"\xff\0\0a\0b\xff\0", b"\0\xff\xff")
trim(b"\0\0", b"\0")
trim(data, b"")
print(data.strip(b"\0") is data)
