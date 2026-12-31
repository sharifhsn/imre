with open("split", "wb") as file:
    file.write(("x" * 8191 + "🐈" + "y" * 8188 + "\r\nnext\r").encode())
with open("split", encoding="utf-8") as source:
    print(len(source.read(8191)))
    print(source.read(1))
    print(len(source.read(8188)))
    print(repr(source.read(1)))
    print(repr(source.read(88)))
    print(source.read())
