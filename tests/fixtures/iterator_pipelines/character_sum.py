def count(text: str) -> None:
    print(sum(c in "AABB09\x00" for c in text))
    print(sum(text in "x" for text in text))
    print(sum(c in "acegikmoqsuwy" for c in text))
    print(sum(c in "" for c in text))
    print(sum(c in "é𝄞" for c in text))
    print(sum(c in "AB" for c in text if c != "A"))
    print(sum((c in "A" for c in text), 2))


def words(parts: list[str]) -> int:
    return sum(word in "AB" for word in parts)


print(words(["", "AB", "AA"]))
count("")
for n in range(34):
    count("A" * n + "𝄞Béx0yz\x009")


def scan(path: str) -> None:
    with open(path, encoding="utf-8") as rows:
        prior = rows.readline()
        for i, line in enumerate(rows):
            print(i, sum(c in "A" for c in prior), sum(c in "AB" for c in line))
            prior = line


path = "lines.txt"
with open(path, "w", encoding="utf-8") as out:
    out.write("A\n" + "A" * 24 + "\r\n" + "é" * 10 + "BAB\n\nAB")
scan(path)
