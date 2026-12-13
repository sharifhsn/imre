from io import BytesIO
from tomllib import TOMLDecodeError, load, loads as parse


def names(text: str) -> list[str]:
    return parse(text)['project']['dependencies']


def counts(text: str) -> dict[str, list[int]]:
    return parse(text)


project = "date = 2025-12-31\n[project]\nversion = 2\ndependencies = ['a', 'ß']"
print(names(project))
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

try:
    names("[project]\nversion = 2")
except KeyError as missing:
    print(missing)

try:
    ignored: dict[str, str] = load(BytesIO(b"a='\xff'"))
except UnicodeDecodeError:
    print("utf-8")
