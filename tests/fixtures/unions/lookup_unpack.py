import state_ids as catalog

try:
    for item in "head STOP\nextra PLAY text\nnever PAUSE".splitlines():
        label, key = item.split()
        print(label, getattr(catalog, key))
except ValueError as exc:
    print(str(exc))
