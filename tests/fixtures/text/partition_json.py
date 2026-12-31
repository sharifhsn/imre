import json


def run(source: str) -> None:
    item = json.loads(source)
    try:
        print(repr(item.rpartition("x")))
    except AttributeError as exc:
        print("invalid", exc)


run('"x1x"')
run("23")
run("[]")
