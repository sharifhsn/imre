def start() -> int:
    print("start")
    return 2**70


def check(text: str, stop: bool) -> None:
    number, field = -7, "before"
    for number, field in enumerate(text.split("|"), start()):
        if "é" in field:
            print(f"{number}:{field}")
            if stop:
                break
    else:
        print(f"exhausted {number}:{field}")
    print(f"last {number}:{field}")


def unfiltered(text: str, needle: str) -> None:
    for i, field in enumerate(text.split("|")):
        if needle in field:
            print(f"{i}:{field}")
    for j, field in enumerate(text.split("|")):
        if "|" in field:
            print(f"{j}:{field}")
        else:
            print(f"other {j}:{field}")


def find_fields(text: str) -> None:
    i, field = 0, "before"
    for i, field in enumerate(text.split("|"), -3):
        if field.find("é") >= 0:
            print(i, field)
    print("last", i, field)
    for i, field in enumerate(text.split("|")):
        if field.find("é") != -1:
            print("first", i, field)
            break
    for i, field in enumerate(text.split("|")):
        if field.find("é") > -1:
            print(i, field)


for sample in ["", "no hit", "||", "éé||x|", "|x|é|ü|éé", "un|deux", "é|later"]:
    check(sample, False)
    check(sample, True)
    find_fields(sample)
find_fields("a|ßé|b")
unfiltered("é||", "")


def compare_fields(row: str) -> None:
    fields = row.split("|")
    if 1 < len(fields):
        print(fields[1] == "🌲", "" != fields[0])
    print(fields[2] != "x\0y")


for row in ["", "a|", "||", "|🌲|x\0y", "|🌲🌲|x" + "|" * 50]:
    try:
        compare_fields(row)
    except IndexError as error:
        print(str(error))


def project(text: str) -> None:
    fields = text.split("|")
    text = "rebound"
    if len(fields) > 10:
        print(fields[10], len(fields), fields[0])
    else:
        print(fields[1], text)
    fields = text.split()
    print(len(fields), fields[0])


for row in ["", "🌲", "a||z", "|" * 10, "Ω" + "|" * 10 + "é🌲" + "|" * 40]:
    try:
        project(row)
    except IndexError:
        print("short row")


def edge(row: str) -> None:
    i, j = -1, -2
    try:
        i, j = [int(x) for x in row.strip("\n").split(" ")]
    except ValueError as e:
        print(str(e))
    print(i, j)


for line in ["", "one", "  ab\u2003cd\t", "a b c d", "x " * 20]:
    label, score = "before", "before"
    try:
        label, score = line.rstrip().split()
    except ValueError as error:
        print(str(error))
    print(label, score)


for row in [
    "\n+1_0 -٢\n",
    "7",
    "1 2 3",
    "1 2 3 4 invalid",
    "1  2",
    "1 2 ",
    str(1 << 100) + " 0",
    str(1 << 100),
    str(1 << 100) + " 2 invalid",
    "00000001 99999999",
    "111111111 ２",
    "12345678 9bad",
    "12345678 ",
]:
    edge(row)

# Digits can themselves be delimiters.
left, right = [int(n) for n in "123405678".split("0")]
print(left, right)

# A failed target store preserves earlier stores and drops remaining owners.
dest = [0]
k = -1
tail = -2
try:
    k, dest[k], tail = [int(x) for x in ("1,2," + str(1 << 100)).split(",")]
except IndexError:
    print(k, dest, tail)

# A map only pulls one extra field before reporting a length mismatch.
try:
    a, b = map(int, "1 2 3 4 invalid".split(" "))
except ValueError as error:
    print(str(error))
