def keep(row: str, allowed: set[str], blocked: set[str]) -> bool:
    fields = row.split("|")
    tokens = fields[2].replace("/", " ").replace(":", " ").strip().split(" ")
    return (
        int(fields[1]) >= 2
        and fields[0] in allowed
        and fields[0] not in blocked
        and len(blocked.intersection(tokens)) == 0
    )


for row in [
    "name|2|:/safe:",
    "name|2|/safe:stop",
    "name|2|safe::other",
    "name|๒|\x1c/é:\u3000",
    "name|2|/\t:\u2003",
    "name|2|safe\tstop",
    "name|0|safe",
    "stop|3|safe",
    "other|4|safe",
    "name|bad|safe",
    "name|bad",
]:
    try:
        print(keep(row, {"name", "stop"}, {"stop", "é", ""}))
    except ValueError:
        print("invalid integer")
    except IndexError:
        print("missing field")


def update(s: str, keys: set[str]) -> bool:
    words = s.replace(";", ",").split(",")
    s = "rebound"
    keys.add("")
    return len(keys.intersection(words)) != 0


def replace_slot(s: str, keys: set[str]) -> bool:
    fields = s.split(":")
    matched = fields[0] in keys
    if matched:
        fields = s.split("/")
    return len(fields) > 1 and fields[1] in keys


def escaped(s: str) -> bool:
    words = s.split(",")
    alias = words
    alias.append("added")
    return len({"added"}.intersection(words)) == 0


def tabs(s: str) -> bool:
    parts = s.replace(";", "\t").strip().split("\t")
    return bool({"match"}.intersection(parts))


def lookup(row: str, keys: set[str]) -> bool:
    fields = row.split(":")
    return fields[1] in keys and int(fields[2]) == 0


def add_key(keys: set[str]) -> set[str]:
    print("adding")
    keys.add("found")
    return keys


def check(raw: bytes) -> bool:
    keys = {"old"}
    fields = raw.decode("utf-8").split(":")
    words = fields[0].split(" ")
    keys = {"new"}
    fields = raw.decode("utf-8").split("/")
    return (
        int(fields[1]) == 1
        and fields[2] in add_key(keys)
        and bool(keys.intersection(words))
    )


print(update("x;", {"z"}), update("x", {"z"}))
print(replace_slot("x:/z", {"x", "z"}), replace_slot("q:z", {"z"}))
print(escaped("old"))
print(tabs(";\u3000match\tother"), tabs("no match;other"))
for text in ["x", "x:no", "x:yes", "x:yes:bad", "x:yes:0", "x:yes:12_345_678_901_234_567_890"]:
    try:
        print(lookup(text, {"yes"}))
    except IndexError:
        print("missing")
    except ValueError:
        print("invalid")
for raw in [b"found:/1/found", b"old:/1/new", b"new:/1", b"new:/\xff/new"]:
    try:
        print(check(raw))
    except IndexError:
        print("missing")
    except UnicodeDecodeError:
        print("invalid encoding")
