from io import BytesIO
import json
import tomllib


def windows_version(data: bytes) -> str | None:
    with BytesIO(data) as stream:
        lockfile = tomllib.load(stream)
    for row in lockfile.get("package", []):
        if row.get("name") == "windows":
            return row.get("version")
    return None


def lookup(text: str) -> str | None:
    for row in tomllib.loads(text).get("rows", []):
        if row.get("id") == "12":
            return row.get("value")
    return None


def label(name: str, source: str, checksum: str | None) -> str:
    if checksum is None:
        return name + "@" + source
    return name + "@" + source + "#" + checksum


def external(text: str) -> set[str]:
    return {
        label(row["name"], row["source"], row.get("checksum"))
        for row in tomllib.loads(text).get("package", [])
        if "source" in row
    }


lockfile = """version = 4
metadata = { built = 2026-01-01 }
[[package]]
name = "local"
version = 3
checksum = false
[[package]]
name = "windows"
version = "0.61"
source = "registry"
dependencies = ["a", "b"]
checksum = ""
[[package]]
name = "ß"
source = ""
[[package]]
name = "a"
source = "git"
checksum = "0123"
"""
print(windows_version(lockfile.encode()))
print(sorted(external(lockfile)))
print(sorted(external("")), sorted(external("package = []")))
print(lookup("rows = [{id = 12, value = 'int'}, {id = '12', value = 'str'}]"))

for doc in [
    b"other = 1",
    b"package = []",
    b"[[package]]\nname = 'windows'",
    b"[[package]]\nname = 'windows'\nversion = ''",
    b"package = [{}, {name=1}, {name=['windows']}, {name='windows', version='v'}, false]",
]:
    print(repr(windows_version(doc)))

# Even an early return cannot hide a syntax or UTF-8 error later in the file.
try:
    print(windows_version(lockfile.encode() + b"broken = ["))
except tomllib.TOMLDecodeError:
    print("malformed")
try:
    print(windows_version(lockfile.encode() + b"# \xff"))
except UnicodeDecodeError:
    print("invalid utf-8")

try:
    print(windows_version(b"package = [{name='other'}, 2]"))
except AttributeError:
    print("row has no get")

try:
    found = windows_version(b"package = [{name='windows', version=false}]")
    if found is not None:
        print("version " + found)
except TypeError:
    print("version must be a string")

try:
    print(sorted(external("[[package]]\nsource = ''")))
except KeyError as missing:
    print(missing)

# Concatenation in label requires actual strings under CPython as well.
for text in [
    "package = 3",
    "package = [true]",
    "package = [{name = 12, source = 'git'}]",
    "package = [{name = 'x', source = []}]",
    "package = [{name = 'x', source = 'git', checksum = false}]",
    "package = [{name = 'x', source = 'git', checksum = 2026-01-01}]",
]:
    try:
        print(sorted(external(text)))
    except TypeError:
        print("wrong type")


# Dates format like ISO strings but never compare or serialize as strings.
dates = tomllib.loads("values = [2026-01-01, 12:34:56.123456789, 2026-01-01T00:00:00Z]")
for date in dates["values"]:
    print(date, f"{date}", repr(date), date == "2026-01-01")
    try:
        print(json.dumps(date))
    except TypeError as error:
        print(error)

# TOML creates distinct NaN objects, unlike JSON's shared NaN constant.
text = "a = [nan]\nb = [nan]\nflag = true"
mixed = tomllib.loads(text)
a = mixed["a"]
print(a[0] == a[0], a[:] == a, a + a == a + a)
print(a == mixed["b"], mixed == tomllib.loads(text), json.dumps(mixed))
