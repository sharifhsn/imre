import csv
import io


def rows():
    stream = io.StringIO()
    writer = csv.writer(stream)
    print(writer.writerow(["a,b", 'x"y', "été", ""]))
    print(writer.writerow([""]))
    print(writer.writerow([]))
    records = [["a", "b"], ["x\r", "z\n"]]
    writer.writerows(records)
    print(repr(stream.getvalue()))
    stream.close()
    try:
        writer.writerow(["oops"])
    except ValueError as exc:
        print(exc)


def custom(marker: str):
    with open("tokens.txt", "w", encoding="utf-8") as output:
        writer = csv.writer(output, delimiter=";", quotechar="'", lineterminator=marker)
        print(writer.writerow(["α", "it's", "a;b", "x!y", "a,b"]))
    with open("tokens.txt", "r", encoding="utf-8") as source:
        print(repr(source.read()))
    try:
        csv.writer(io.StringIO(), delimiter=";", quotechar=";")
    except ValueError as exc:
        print(exc)


rows()
custom("!\n")
