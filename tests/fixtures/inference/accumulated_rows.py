def row(text):
    print("split", text)
    return text.split()


def record(headings, rows):
    if headings:
        print("/".join(headings))
    for columns in rows:
        print("/".join(columns))


def report(lines):
    headings = []
    rows = []
    for line in lines:
        if not line:
            record(headings, rows)
            rows = []
            headings = []
        elif not headings:
            headings.extend(line.partition(":"))
        else:
            rows.append(row(line))
    record(headings, rows)


def flatten(lines):
    words = []
    alias = words
    for line in lines:
        fields = row(line)
        words.extend(fields)
    print("|".join(alias))


# Empty callers precede the concrete argument. Only executed writes call row().
report([])
report(["", "name:value", "a b", "", "more:values", "", "end:", "c d"])
flatten([])
flatten(["naïve text", "", "last"])

names, sizes = [], []
names.extend(["entry"])
sizes.extend((1.5, 2.0))
print(names, sizes)
