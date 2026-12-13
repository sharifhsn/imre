import json
from typing import Any


def details(item: dict[str, Any]) -> tuple[str, str, str | None]:
    filename = item["path"].rsplit("/", maxsplit=1)[-1]
    label = item["label"]
    for suffix in ("-alt", "-test"):
        if label.endswith(suffix):
            label = label[:-len(suffix)]
    return filename, label, item.get("checksum")


record = json.loads(
    '{"version":"3.13+v2","files":['
    '{"path":"a/1","label":"名-test-alt","checksum":null},'
    '{"path":"b/2","label":"y","checksum":"abc"},'
    '{"path":"a/1","label":"z"}]}'
)
print(record["version"].partition("+"))
for item in sorted(record["files"], key=lambda row: row["path"], reverse=True):
    print(details(item))
print(json.dumps(record["files"][::-2]))


def separator() -> str:
    print("evaluated separator")
    return "+"


try:
    json.loads("null").partition(separator())
except AttributeError as error:
    print(error)

root = json.loads('[1,2,3]')
root.append(root[0])
copy = root[::-1]
root.pop()
print(json.dumps(copy), json.dumps(root))
print(json.dumps(json.loads('"ß✨猫"')[::-2]))
for text in ['[1]', '"abc"']:
    try:
        json.loads(text)[::0]
    except ValueError as error:
        print(error)

for text in [
    '[9007199254740993,9007199254740992.0,true,1,1.0,999999999999999999999,-4]',
    '[null]',
    '[]',
    '[4,"55"]',
    '[null,null]',
]:
    try:
        for key in sorted(json.loads(text)):
            print(json.dumps(key))
    except TypeError:
        print("incompatible keys")

try:
    sorted(json.loads('[{"k":4},{"k":null},{}]'), key=lambda row: row["k"])
except KeyError as error:
    print(error)

for text in [
    '{"items":[{"k":"aa"},{"k":"π"},{"k":"aa","n":1}]}',
    '{"items":[{"k":4},{"k":2.5}]}',
    '{"items":[{"k":"x"},{"k":null},{}]}',
    '{"items":null}',
    '{"items":[]}',
]:
    try:
        rows = sorted(json.loads(text)["items"], key=lambda row: row["k"], reverse=True)
        print(json.dumps(rows))
    except KeyError as error:
        print(error)
    except TypeError:
        print("invalid items")
