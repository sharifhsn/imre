"""Retain heterogeneous tables and materialize empty mapping defaults on misses."""

import json
import tomllib
from io import BytesIO
from typing import Any


def load(data: bytes) -> dict[str, Any]:
    with BytesIO(data) as stream:
        return tomllib.load(stream)


def read(text: str) -> dict[str, Any]:
    return tomllib.loads(text)


def constant() -> dict[str, Any]:
    return tomllib.loads("[group]\nactive=true\nitems=['a', 'b']")


def run(key: str) -> None:
    for_table = load(b"[group]\nlevel=3\nactive=true")
    group = for_table.get("group", {})
    print(isinstance(group, dict), "level" in group, group.get("level", 0))
    missing = for_table.get("absent", {})
    print(isinstance(missing, dict), len(missing), "missing" in missing)
    print(read("x=42").get("x", {}))
    print(constant().get(key, {}).get("items", []))
    parsed = json.loads('{"group":null,"value":false,"other":0}')
    print(parsed.get(key, {}), parsed.get("value", {}), parsed.get("other", {}))
    print(parsed.get("absent", {}), parsed.get("absent", []))


run("group")
run("absent")
