"""Count crossings with the source and destination nodes in two ID-ordered layers."""

import sys

from fenwick_tree import Fenwick_Tree

edges = []
last = 0
with open(sys.argv[1]) as stream:
    for line in stream:
        source, dest = [int(x) for x in line.strip("\n").split(" ")]
        edges.append((source, dest))
        last = max(last, dest)

# Sorting ties by destination excludes crossings at a shared source.
edges.sort()
freq = [0] * (last + 1)
for edge in edges:
    freq[edge[1]] += 1
tree = Fenwick_Tree(freq)
counts = tree.construct()
crossings = 0
for edge in edges:
    dest = edge[1]
    # Count remaining edges with strictly smaller destinations.
    crossings += tree.get_sum(counts, dest - 1)
    tree.update_bit(counts, dest, -1)
print(crossings)
