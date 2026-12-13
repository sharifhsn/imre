def right(source: list[str]) -> list[str]:
    source.append("after")
    return source


original = ["before"]
joined = original + right(original)
original[0] = "changed"
print(joined)
print(original)

empty: list[str] = []
many = ["α", "tail"] * 3000
both = many + many
fresh = empty + both + empty
both[6000] = "mutated"
print(len(fresh), fresh[6000], fresh[-1], many[0])
