def parse(field):
    original = field
    field = int(field)
    if field == 0:
        field = None
    else:
        field += 1
    print(original, "sequence"[:field])


def rows():
    for row in ["010 -2", "0 1267650600228229401496703205376"]:
        a, b = row.split()
        a = int(a)
        b = int(b)
        print(a, b, [x - a for x in [b]])


def discard() -> None:
    line = "0 128 255"
    words = [int(s) for s in line.split()]
    alias = words
    del line
    data = bytes(words)
    del words
    alias.pop()
    print(alias, data)
    del data
    line = "again"
    print(line)


parse("0")
parse("2")
try:
    parse("invalid")
except ValueError:
    print("invalid")
rows()
discard()
