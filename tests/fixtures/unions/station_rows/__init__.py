readings = {}
for event in "A 38\nB 20\nC 71\nA 102".splitlines():
    key, value = event.split()
    readings[key] = int(value)
