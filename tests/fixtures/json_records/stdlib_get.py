import json
from typing import Any


def number(row: dict[str, Any], key: str) -> int | None:
    return row.get(key, 17)


def field(fail: bool) -> str:
    print("key")
    if fail:
        raise ValueError("bad key")
    return "k"


def fallback() -> int:
    print("default")
    return 3


doc = json.loads(r'{"é\u0000𝄞": 1, "": 2, "k": 9, "\u006b": 0, "null": null}')
for name in ["é\0𝄞", "", "k", "null", "missing"]:
    print(number(doc, name), doc.get(name) is None)

items = json.loads('{"objects": [{"x": 1}]}')
for name in ["objects", "absent"]:
    print(json.dumps(items.get(name, [])))

for row in json.loads('[null, {}, {"k": 1}]'):
    for fail in [True, False]:
        try:
            print(row.get(field(fail), fallback()))
        except AttributeError as error:
            print(error)
        except ValueError as error:
            print(error)


def old_key(name: str) -> None:
    key = name + "!"
    print(json.loads('{"old!": "hit"}').get(key, (key := "new")), key)


old_key("old")
old_key("missing")
