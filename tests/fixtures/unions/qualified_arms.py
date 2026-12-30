from typing import Union
import partitions as catalog

Pair = Union["catalog.Alpha", "catalog.Beta"]


def read(q: Pair) -> None:
    if isinstance(q, catalog.Alpha):
        print(q.n)
    else:
        print(q.m)


read(catalog.Alpha(7))
