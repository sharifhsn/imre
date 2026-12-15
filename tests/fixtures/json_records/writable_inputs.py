import json
from io import BytesIO


def from_text(text: str) -> None:
    doc = json.loads(text)
    doc.setdefault("row", {})["x"] = 1
    print(json.dumps(doc))


def from_bytes(data: bytes) -> None:
    doc = json.loads(data)
    doc.setdefault("row", {})["x"] = 2
    print(json.dumps(doc))


for text in ['{"row":{"y":0}}', '\ufeff{}', '{"é": [1,\n]}']:
    try:
        from_text(text)
    except json.JSONDecodeError as error:
        print(error.msg, error.pos, error.lineno, error.colno)

# UTF-8, UTF-16 and UTF-32 byte-order marks are accepted on bytes input.
for data in [
    b"\xef\xbb\xbf{}",
    b"\xff\xfe{\0}\0",
    b"\xfe\xff\0{\0}",
    b"\xff\xfe\0\0{\0\0\0}\0\0\0",
    b"\0\0\xfe\xff\0\0\0{\0\0\0}",
    b"\xef\xbb\xbf{",
    b'{"bad":"\xff"}',
]:
    try:
        from_bytes(data)
    except json.JSONDecodeError as error:
        print(error.msg, error.pos)
    except UnicodeDecodeError as error:
        print(str(error))

with BytesIO(b'prefix\xef\xbb\xbf{"row":{}}') as stream:
    stream.read(6)
    loaded = json.load(stream)
loaded["row"]["x"] = 3
print(json.dumps(loaded))


def update(text: str, enabled: bool) -> None:
    doc = json.loads(text)
    rows: dict[str, dict] = doc["rows"]
    if enabled:
        row = rows.get("first")
        if row is not None:
            row.setdefault("values", {})["x"] = 4
    print(json.dumps(doc))


# No receiver check until the method is used.
update('{"rows": null}', False)
for text in ['{"rows": null}', '{"rows": []}', '{"rows":{"first":{}}}']:
    try:
        update(text, True)
    except AttributeError as error:
        print(str(error))
