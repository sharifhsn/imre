import json


def check(path: str) -> None:
    with open(path, encoding="utf-8") as rows:
        first = rows.readline()
        for line in rows:
            print("read")
            try:
                row = json.loads(line)
                print("parsed")
                print(row["k"] == "yes")
            except KeyError:
                print("key")
            except ValueError:
                print("decode")
        print(json.loads(first)["k"] == "yes")
        empty = rows.readline()
        try:
            print(json.loads(empty)["k"] == "yes")
        except ValueError:
            print("empty")
        rows.close()
        try:
            first = rows.readline()
        except ValueError:
            print("closed", json.loads(first)["k"] == "yes")


def mixed(path: str) -> None:
    with open(path, encoding="utf-8") as rows:
        line = rows.readline()
        print(json.loads(line)["k"] == "yes", json.loads(line)["k"] == "no")


path = "records.txt"
with open(path, "w", encoding="utf-8") as out:
    out.write('{"k":"yes"}\r\n{}\n{"k":"yes", "bad":!}\n{"k":"y\\u0065s"}\r')
    out.write('{"ignored":"' + "é" * 10000 + '","k":"no"}')

check(path)
mixed(path)
