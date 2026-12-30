from pathlib import Path


def project(left: int, right: int) -> None:
    last = None
    with open("result", "w") as out:
        for last, line in enumerate(open("fields")):
            row = line.rstrip("\r\n").split("|")
            if len(row) > 1:
                try:
                    out.write("%s %% %s\n" % (row[left], row[right]))
                except IndexError as error:
                    print(last, error)
    print(last, Path("result").read_bytes())


Path("fields").write_bytes(
    b"\r\n|\nshort|row\rmore|\r\n"
    + ("é|a|b|c|d|e|f|g|🪴|i|j|" * 3).encode()
)
project(0, 1)
project(-1, -2)
project(9, 8)
project(8, 8)
# These fit an index-sized integer but exceed the row length.
project(2**62, 1)
project(0, -(2**63))
project(2**100, 3)
project(3, 2**100)


def retained(value: str, index: int) -> None:
    fields = value.split(":")
    with open("result", "w") as out:
        value = "other string"
        out.write("%s=%s" % (fields[index], fields[0]))
    print(Path("result").read_text(), value)


retained("x:π:🍊", -1)
