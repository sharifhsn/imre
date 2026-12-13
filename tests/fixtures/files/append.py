from pathlib import Path

p = Path("append.txt")
with open(p, "a") as first:
    first.write("one")
with open(p, "at", newline="\n", encoding="utf-8") as a:
    with open(p, "ta") as b:
        b.write("é\r\n")
    print("two", file=a)
print(p.read_bytes())
