def collect(*codes: str, **flags: int) -> None:
    print("/".join(codes), flags["mode"])


def build(*flags: str, **metadata: int) -> None:
    if not flags:
        flags = ("new",)
    metadata.setdefault("mode", 4)
    collect(*flags, **metadata)


build()
build("old", "slow", mode=2)
