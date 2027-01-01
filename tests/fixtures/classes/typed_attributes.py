"""Reflected scalar writes share fixed fields across aliases and call sites."""


class Labels:
    title: str
    subtitle: str

    def __init__(self, values: dict[str, str]):
        for key, value in values.items():
            setattr(self, key, value)


def write(labels: Labels, key: str, value: str) -> None:
    setattr(labels, key, value)


def remove(labels: Labels, key: str) -> None:
    delattr(labels, key)


def change(labels: Labels) -> str:
    write(labels, "other", "new")
    return "default"


class Flags:
    visible: bool

    def update(self, key: str, state: bool) -> None:
        setattr(self, key, state)


class Metrics:
    angle: float


def adjust(metrics: Metrics, name: str, value: float) -> None:
    alias = metrics
    setattr(alias, name, value)


class Packets:
    header: bytes

    def __init__(self, data: dict[str, bytes]):
        for name in data:
            setattr(self, name, data[name])


def run() -> None:
    labels = Labels({"title": "🪶" * 7, "other": "original"})
    other = Labels({"subtitle": ""})
    print(labels.title, hasattr(labels, "subtitle"), other.subtitle)
    print(getattr(labels, "other", change(labels)))
    print(getattr(other, "other", "absent"), hasattr(other, "other"))
    kept = getattr(labels, "other")
    write(labels, "title", labels.title)
    write(labels, "other", labels.title)
    write(labels, "subtitle", kept)
    print(kept, getattr(labels, "other"), labels.subtitle)
    delattr(labels, "other")
    del labels.title
    print(hasattr(labels, "title"), hasattr(labels, "other"))
    write(labels, "title", "again")
    try:
        print(getattr(labels, "other"))
    except AttributeError as exc:
        print(str(exc))
    print(labels.title)
    remove(labels, "title")
    print(hasattr(labels, "title"))
    write(labels, "extra", "gone")
    remove(labels, "__dict__")
    print(hasattr(labels, "subtitle"), hasattr(labels, "extra"))
    write(labels, "title", "ok")
    print(labels.title)
    for key in ("__weakref__", "__class__", "absent"):
        try:
            remove(labels, key)
        except AttributeError as exc:
            print(str(exc))
        except TypeError as exc:
            print(str(exc))

    flags = Flags()
    flags.update("visible", False)
    flags.update("closed", False)
    print(flags.visible, getattr(flags, "closed", True))
    print(getattr(flags, "closed", None) is None)
    flags.update("closed", True)
    print(getattr(flags, "closed"))
    delattr(flags, "closed")
    print(getattr(flags, "closed", None) is None)

    metrics = Metrics()
    adjust(metrics, "angle", -0.0)
    adjust(metrics, "epoch", 0.0)
    print(metrics.angle, getattr(metrics, "epoch"), getattr(metrics, "epoch", 7.0))
    adjust(metrics, "epoch", -2.5)
    print(getattr(metrics, "epoch", None) is None, getattr(metrics, "epoch"))
    delattr(metrics, "epoch")
    print(getattr(metrics, "epoch", 3.5))

    packets = Packets({"header": b"\x00A", "opaque": b"\x00\xff"})
    saved = getattr(packets, "opaque")
    print(packets.header, getattr(packets, "opaque", b"missing"))
    delattr(packets, "opaque")
    print(hasattr(packets, "opaque"), saved)


run()
