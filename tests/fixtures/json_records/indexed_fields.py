from typing import Any
import json


def read(row: dict[str, Any], consume: bool) -> tuple[str, str | None]:
    path = row["path"]
    tag = row.get("tag")
    print("bound")
    if not consume:
        return "ignored", None
    if path.endswith("!"):
        print("bang")
    return path, tag


for record in [
    '{"path": "π!"}',
    '{"path":"a","path":"z","tag":"x"}',
    "{}",
    '{"path": null, "tag": null}',
    '{"path":42}',
]:
    for consume in [True, False]:
        try:
            print(read(json.loads(record), consume))
        except (KeyError, AttributeError) as err:
            print(err)


def rebind(row: dict[str, Any], other: dict[str, Any]) -> tuple[str, str]:
    original = row["path"]
    row = other
    return original, row["path"]


def alias(row: dict[str, Any]) -> str:
    path = row["path"]
    print(json.dumps(path))
    return path


def scalars(row: dict[str, Any]) -> tuple[bool, int, float, str | None]:
    flag = row["flag"]
    n = row["n"]
    time = row["time"]
    tag = row.get("tag")
    return flag, n, time, tag


print(rebind(json.loads('{"path":"original"}'), json.loads('{"path":"different"}')))
print(alias(json.loads('{"path":"alias"}')))
print(scalars(json.loads('{"flag":false,"n":4611686018427387904,"time":0.0}')))
