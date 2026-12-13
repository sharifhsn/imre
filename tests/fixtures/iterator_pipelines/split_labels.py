def label(value: str) -> tuple[str, list[str]]:
    parts = value.split("-")
    return parts[-1], parts[:-1]


first, prefix = label("名-β-value")
prefix[0] = "changed"
for i in range(600):
    last, previous = label(str(i) + "-x")
    assert previous[0] == str(i)
    assert last == "x"
print(first, ':'.join(prefix))
for source in ('名-β-value', 'no_separator', '--', 'λ' * 80 + '-end'):
    end, start = label(source)
    print(end, ':'.join(start))
