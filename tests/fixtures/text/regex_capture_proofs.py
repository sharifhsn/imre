import re


def codes(text: str) -> None:
    pat = r"(?P<name>[A-Z]+)=(\d+)([a-z])?"
    match = re.match(pat, text)
    print(match == None, None != match)
    if match:
        print(match[0], match["name"].lower(), int(match[2]), match[3])
        try:
            print(match["missing"])
        except IndexError:
            print("missing")


def rebound(optional: bool) -> None:
    pat = r"(a)b"
    if optional:
        pat = r"(a)?b"
    found = re.match(pat, "b")
    if found:
        print(found[1] is None)


def macros(text):
    pattern = r"^([A-Z]+)=(\d+)$"
    regex = re.compile(pattern, re.MULTILINE)
    match = regex.search(text)
    if match:
        return match.groups()
    raise ValueError("missing macro")


print(".".join(macros("build\nVERSION=24\nversion")))
try:
    macros("no match")
except ValueError as error:
    print(error)

codes("NO=23")
codes("YES=44k")
codes("")
rebound(False)
rebound(True)

for line in ["ab", "b", ""]:
    if line:
        found = re.match(r"(a)?(b)", line)
        if found:
            print(found[1], found.group(2).upper())

first = re.match(br"(?P<key>a)(b)?", b"a")
if first:
    print(first["key"], first[2], first[-0])
    try:
        print(first[-1])
    except IndexError:
        print("negative")

names = []
PAIRS = re.compile(r'(yes|no):"(.*)"')
for data in ['', 'yes:"🍎"\nno:""\nyes:"two"']:
    print(PAIRS.findall(data))
    print(re.findall(r'(yes|no):"(.*)"', data))
    for pair in PAIRS.finditer(data):
        print(pair[1].upper(), "{:s}".format(pair.group(2)), pair.groups())
    for row in PAIRS.findall(data):
        names.append(row[1])
print(names)

for outer in re.finditer("(a)", "a"):
    for outer in re.finditer("(a)?b", "b"):
        print(outer[1])
    print(outer[1] is None)
