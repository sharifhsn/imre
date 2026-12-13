import heapq
import typing
from typing import Dict, List as Rows


def buckets(labels: Rows[str], priorities: Dict[str, float]) -> Rows[Rows[str]]:
    weights = [priorities[label] for label in labels]
    ordered = sorted(range(len(labels)), key=lambda i: (-weights[i], i))
    heap: Rows[typing.Tuple[float, int]] = [(0.0, 1), (-0.0, 0)]
    heapq.heapify(heap)
    owners = [0] * len(labels)
    for index in ordered:
        weight, bucket = heapq.heappop(heap)
        owners[index] = bucket
        heapq.heappush(heap, (weight + weights[index], bucket))
    groups = [[] for _ in range(2)]
    for label, bucket in zip(labels, owners):
        groups[bucket].append(label)
    return groups


def stable() -> None:
    weights = [0.0, 1.25, -0.0, float("inf"), float("-inf"), 1.25]
    indices = list(range(len(weights)))
    seen: typing.Set[int] = set()
    indices.sort(key=lambda i: (weights[i], "tie"), reverse=True)
    for i in indices:
        seen.add(i)
    print(indices, len(seen))


def late_capture() -> None:
    direction = 1
    print(sorted([1, 3, 2], key=lambda i: i * direction, reverse=(direction := -1) < -3))
    print(sorted(((direction := i) for i in [3, -2, 1]), key=lambda j: j * direction))
    values = [7, 3, 6]
    values.sort(key=lambda i: len(values) * i)
    print(values)


print(buckets(["a", "b", "c", "d", "e"], {"a": 2.0, "b": 3.0, "c": 2.0, "d": 4.0, "e": 0.0}))
stable()
late_capture()
