from os.path import join


def run(root: bytes, items: tuple[bytes, ...]) -> None:
    print(join(root, *items))


run(b"", ())
run(b".//", (b"x", b"y", b""))
run(b"/a/", (b"/b", b"\xff", b"z"))
