"""Capture list identities, including an initializer that calls a producer."""


def neighbors(values):
    return [(values[i - 1], values[i]) for i in range(1, len(values))]


VALUES = [[1.5], [2.0], [3.0]]
PAIRS = neighbors(VALUES)


def advance(step, rows=VALUES, pairs=PAIRS):
    for a, b in pairs:
        b[0] += a[0] * step
    for row in rows:
        row[0] += step


def append(rows=VALUES):
    rows.append([12.0])


advance(0.5)
append()
alias = VALUES
alias[0][0] = 4.0
advance(2.0)
fresh = [[-1.0], [-2.0]]
advance(3.0, pairs=neighbors(fresh), rows=fresh)
print(len(VALUES), len(fresh))
for row in VALUES:
    print(row[0])
for row in fresh:
    print(row[0])
