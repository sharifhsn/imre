KNOWN = {"one", "two"}


def split_pair(line):
    return line[:1], line[1:]


def group(records: list[str]):
    buckets = {}
    for line in records:
        if line == "":
            continue
        section = line[:1]
        if section not in buckets:
            buckets[section] = []
        buckets[section].append(line)
    return buckets


def matches(rows):
    words = set()
    for row in rows:
        fields = row.split()
        if fields:
            words.add(fields[-1])
    return sorted(words & KNOWN)


table = {}
for line in ["ab", "ac", "def"]:
    pair = split_pair(line)
    table[pair[0]] = pair[1]
table = {key: value for key, value in table.items()}
print(table["d"], table["a"])
print(group(["ab", "", "ac"])["a"])
print(matches(["", "entry two", "three", "one"]))
