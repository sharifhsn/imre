"""Class tests inspect JSON nodes without converting the document."""

import json


def show(text: str) -> None:
    row = json.loads(text)
    print(isinstance(row, dict), isinstance(row, list))
    item = row.get("data", {})
    print(isinstance(item, dict), isinstance(item, list), isinstance(item, str))
    print(isinstance(item, bool), isinstance(item, int), isinstance(item, float))
    print(isinstance(item, (list, dict)), isinstance(item, (str, int)))


def run() -> None:
    for source in (
        "{}",
        '{"data": null}',
        '{"data": true}',
        '{"data": false}',
        '{"data": 0}',
        '{"data": -1.5}',
        '{"data": "x"}',
        '{"data": {"nested": [1]}}',
        '{"data": [0, 2, 3]}',
    ):
        show(source)


run()
