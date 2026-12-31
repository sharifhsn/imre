from dataclasses import dataclass, field


@dataclass
class Samples:
    data: dict[str, tuple[float, int]] = field(default_factory=dict)

    def add(self, name: str, value: float, count: int) -> None:
        self.data[name] = (value, count)


def report(s: Samples | None) -> None:
    if s is not None:
        print(s.data["first"][0], s.data["first"][1])


record = Samples()
record.add("first", 2.75, 3)
report(record)
report(None)
