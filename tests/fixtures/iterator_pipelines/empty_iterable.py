"""An omitted iterable keeps its empty tuple and a supplied owner stays live."""

from collections.abc import Iterable


class Filter:
    def count(self, values: Iterable[int] = ()) -> int:
        return sum(i for i in range(6) if i not in values)


f = Filter()
print(f.count(), f.count([1, 3, 3]), f.count((1, 3)), f.count({2, 4}))
