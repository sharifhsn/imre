class Meter:
    def __init__(self, region: str):
        self.region = region


class Reading(Meter):
    peak: float
    note: str | None


def measure(reading: Reading) -> bool:
    try:
        print(getattr(reading, "peak"))
    except AttributeError:
        print(reading.region, "pending")
    setattr(reading, "peak", 0.0)
    reading.note = None
    print(hasattr(reading, "note"), reading.note is None)
    del reading.note
    print(hasattr(reading, "note"))
    return getattr(reading, "peak", -1.0) == 0.0


print(measure(Reading("east")))
