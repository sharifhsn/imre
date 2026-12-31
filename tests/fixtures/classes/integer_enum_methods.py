from enum import IntEnum as Number, auto as choose


class Marker(Number):
    _low = 4
    next_ = choose()
    alt = 5
    _high = 17

    def __repr__(obj) -> str:
        return f"Marker.{obj.name}"

    def near(obj) -> bool:
        return Marker._low < obj < Marker._high

    def label(obj) -> str:
        if obj.near():
            return "near"
        return obj.name.upper()


print(Marker.next_.label(), Marker._low.label(), Marker._high.label())
print(repr(Marker.alt), str(Marker._low), Marker.alt.name)
