from dataclasses import dataclass


@dataclass(eq=False)
class Result:
    name: str


def includes(item: Result, others: list[Result]) -> bool:
    return item in others


item = Result("ok")
print(includes(item,[Result("ok")]), includes(item,[item]), includes(item, []))
