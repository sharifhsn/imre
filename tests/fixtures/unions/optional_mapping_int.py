def access(data: dict[int, str] | None, name: int) -> None:
    try:
        print("has", name in data, name not in data)
        print("value", data[name])
    except TypeError as exc:
        print("absent", exc)
    except KeyError as exc:
        print("missing", exc)


access(None, -1)
access({-1: "é猫"}, -1)
access({-1: "x"}, 0)
