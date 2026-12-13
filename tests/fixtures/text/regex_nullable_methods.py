import re


def prefix() -> str:
    print("argument")
    return "a"


def check(pattern: str, text: str) -> None:
    found = re.search(pattern, text)
    try:
        print(found.group(1).startswith(prefix()))
    except AttributeError as error:
        print(error)
    except IndexError as error:
        print(error)


check("(a)?b", "ab")
check("(a)?b", "b")
check("(a*)b", "b")
check("(a)?b", "")
check("b", "b")


def rows(lines: list[str]) -> list[tuple[str, str]]:
    records: list[tuple[str, str]] = []
    for line in lines:
        pattern = re.compile(r"(\w+):(.+)")
        match = pattern.match(line)
        if match:
            records.append(match.groups())
    return records


print(rows(["name:value", "miss", "x:y:z"]))


def different_layouts(first: bool) -> None:
    if first:
        found = re.match("(a)(b)", "ab")
        print(found.groups())
    else:
        found = re.match("(z)?b", "b")
        print(found.groups())
    print(found.group(1) is None)


different_layouts(True)
different_layouts(False)
for data in (b"ab", b"b"):
    try:
        print(re.match(b"(a)?b", data).group(1).decode())
    except AttributeError as error:
        print(error)


def groups(lines: list[str]):
    pattern = re.compile(r"(a)?(b)")
    records = []
    for line in lines:
        found = pattern.search(line)
        if found:
            records.append(found.groups())
    return records


print(groups(["a", "b", "ab"]))


def byte_tags(lines: list[bytes]):
    records = []
    for line in lines:
        records.append(re.match(b"(.)", line).groups())
    return records


print(byte_tags([b"X", b"y"]))
