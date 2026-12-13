# A split line can replace the original string within one iteration.
names = ["bravo", "alpha", "bravo"]
alias = names
data = ["delete bravo", "skip", "delete alpha", "delete missing"]
for line in data:
    if line.startswith("delete"):
        line = line.strip().split()
        print(line[0], len(names), end=" ")
        try:
            alias.remove(line[1])
        except ValueError as missing:
            print(str(missing), end=" ")
        print(names)

print(end="!")
