import json


def read(text: str, name: str) -> None:
    row = json.loads(text)
    print(name in row, name not in row)
    if name in row:
        print(row[name], row[row["field"]])
    try:
        print(row["items"][row["index"]])
    except IndexError as exc:
        print(exc, row["index"], len(row["items"]))
    except TypeError as exc:
        print(exc)


read('{"x":1,"x":2,"field":"x","index":-1,"items":[{}, {"id":3}]}', "x")
read('{"index":8,"items":[0]}', "missing")
read('{"index":true,"items":[1,2]}', "x")
read('{"index":2.5,"items":[1,2]}', "x")
read('{"index":"3","items":[1,2]}', "x")

for text in ['null', '"détail"', '["a",1,"é"]', '{"é":false}']:
    item = json.loads(text)
    try:
        print("é" in item, "a" not in item)
    except TypeError as exc:
        print(exc)
    print(str(item))

table = json.loads('{"a":"b"}')
key = "absent"
try:
    print(table[key])
except KeyError as exc:
    print(exc)
for raw in ['1', 'true', 'null', '3.5', '[]', '{}']:
    try:
        print(table[json.loads(raw)])
    except KeyError as exc:
        print("missing", exc)
    except TypeError as exc:
        print(exc)

for field in json.loads('["0xFE", "-abc", "not hex", 2, true, null, ["π"], {"a": 0}]'):
    print(f"field={field}")
    try:
        print(int(field, base=16))
    except ValueError as exc:
        print(exc)
    except TypeError as exc:
        print(exc)

try:
    print(int(table["missing"], base=16))
except KeyError as exc:
    print(exc)
