def group(words: list[str]) -> None:
    buckets = dict()
    for word in words:
        key = len(word)
        if key not in buckets:
            buckets[key] = set()
        buckets[key].add(word)
    for key in buckets:
        print(key, sorted(buckets[key]))


names = {}
alias = names
for line in ["two 2", "ten 10", "two 2"]:
    fields = line.split()
    if fields[0] not in names:
        names[fields[0]] = int(fields[1])
print(alias["two"], list(alias))
group(["a", "to", "me", "to"])
group([])
