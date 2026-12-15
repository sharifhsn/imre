from io import BytesIO
from tomllib import TOMLDecodeError, load, loads as parse


def names(text: str) -> list[str]:
    return parse(text)['project']['dependencies']


def counts(text: str) -> dict[str, list[int]]:
    return parse(text)


def show(text: str) -> None:
    print(parse(text)["x"])


show("x=1")
show("x='hello'")
print(parse("x=[true, 1]"))
print(parse("v=2020-01-01")["v"])

# Normalize physical line endings before unescaping, on both storage paths.
multiline = 'x = """α\r\nb\\r\\nc"""\r\n'
normalized: str = parse(multiline)["x"]
print(repr(normalized), repr(load(BytesIO(multiline.encode()))["x"]))
for lone_cr in ['x="""a\rb"""', 'x="""a\r\r\nb"""']:
    try:
        show(lone_cr)
    except TOMLDecodeError:
        print("bare CR")

project = "date = 2025-12-31\n[project]\nversion = 2\ndependencies = ['a', 'ß']"
print(names(project))
# Explicit headers preserve the first appearance of implicit parent tables.
for key in parse("[x.a]\n[y]\n[x]").keys():
    print(key)
print(parse("[x.a.b]\n[y]\n[x.z]\n[x.a]\n[x]\nlast=1"))
print(parse("[[x.a]]\n[y]\n[x]"))
print(counts("a = []\nb = [0xff, 999999999999999999999]"))
for key in parse(project).keys():
    print(key)

table = parse("a = []\nb = [1, 2]")
table["a"].append(3)
print(repr(table), repr(table["b"]))
print(parse("value = false\nx = 1")["value"])
print(parse('["x.y"]\n"" = -0.0')["x.y"][""])
print(load(BytesIO(b"[n]\ncount = 15"))["n"]["count"])
print(parse('["é"]\n"\\u0000" = "ß"')["é"]["\0"])

stream = BytesIO(b"!name = 'reader'")
stream.read(1)
values: dict[str, str] = load(stream)
print(repr(values), repr(stream.read()))
empty: dict[str, str] = parse("")
print(empty)

for malformed in ["x = { a=1, }", "nested = [?", "x=1\nx=2", 'x="\\e"']:
    try:
        names(project + "\n" + malformed)
    except TOMLDecodeError:
        print("syntax")

# A header can add subtables to an array row. An assignment outside the
# row cannot extend it, even through a pre-existing implicit table.
show('[[x.row]]\n"a.b".n=1\n[x.row.details]\nv=2\n[x]\nother=3')
show("[parent.child]\n[[x]]\na.b.c=1")
for invalid in [
    "[[x.row]]\n[x]\nrow.a.b=1",
    '[[x."a.b"]]\na.n=1\n[x]\n"a.b".a.m=2',
]:
    try:
        show(invalid)
    except TOMLDecodeError:
        print("redefined array")

try:
    names("[project]\nversion = 2")
except KeyError as missing:
    print(missing)

try:
    ignored: dict[str, str] = load(BytesIO(b"a='\xff'"))
except UnicodeDecodeError:
    print("utf-8")
