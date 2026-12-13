import csv
import io
from csv import DictReader


def read(lines: list[str], key: str) -> None:
    reader = DictReader(lines)
    cursor = iter(reader)
    print(reader.line_num)
    lines.append("1,2,3")
    row = next(cursor)
    extra = row[None]
    extra.append("4")
    print(row, row[key], len(row), reader.line_num)
    for name in ["a", "absent"]:
        print(row.get(name))
    try:
        print(row["absent"])
    except KeyError as e:
        print(str(e))
    lines.append("5")
    short = next(reader)
    print(short.get(None) is None, short["b"] is None)
    try:
        print(short[None])
    except KeyError as e:
        print(str(e))
    print(row, short, next(cursor, None) is None)


def parse() -> None:
    source = io.StringIO('a;b;a\n\n1;"line 1\nline 2";3\n1;2\n\n\n')
    reader = csv.DictReader(source, delimiter=";")
    for row in reader:
        print(reader.line_num, row, row["a"], len(row), isinstance(row, dict))
    print(reader.line_num)

    bad = csv.DictReader(["name", "1", "", '"a"x', "3"], strict=True)
    print(next(bad))
    try:
        print(next(bad))
    except csv.Error as e:
        print(str(e), bad.line_num)
    print(next(bad))

    print(list(csv.DictReader([])))
    print(list(csv.DictReader(["", "a,b"])))
    with open("dict.csv", "w") as f:
        f.write('名字\tnum\n"小 王"\t3\n')
    with open("dict.csv") as f:
        rows = list(csv.DictReader(f, dialect="excel-tab"))
    print(rows)
    n = rows[0]["num"]
    if n is not None:
        print(int(n) * 2)


read(["a,b"], "a")
parse()
