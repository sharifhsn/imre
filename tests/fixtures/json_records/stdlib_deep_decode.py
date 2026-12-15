import json


# Exercise serialization on both sides of the first string projection.
payload = '["a"\\b]' * 200
encoded = json.dumps({"payload": payload})
document = json.loads(encoded)
print(json.dumps(document) == encoded)
first: str = document["payload"]
second: str = document["payload"]
print(first == payload, first is second)
print(json.dumps(document, ensure_ascii=False) == encoded)

# These inputs previously hit the typed schema parser's 128-container boundary.
for depth in [129, 257]:
    text = ('{"key":[' * depth) + '315' + (']}' * depth)
    root = json.loads(text)
    item = root["key"][0]
    for offset in range(1, depth):
        item = item["key"][0]
    leaf: int = item
    print(leaf)
    print(root == json.loads(text))
    print(root != json.loads(text.replace("315", "316")))
    print(repr(root) == repr(json.loads(text)))
    rows = json.loads("[0," + text + ",2]")
    rows.append(rows[1])
    print(rows == json.loads("[0," + text + ",2," + text + "]"))

for wrappers in [0, 130]:
    repeated = "[" * wrappers + '{"a":0,"a":' * 40 + "1" + "}" * 40 + "]" * wrappers
    visible = "[" * wrappers + '{"a":' * 40 + "1" + "}" * 40 + "]" * wrappers
    print(json.loads(repeated) == json.loads(visible))
    print(json.loads(repeated) != json.loads(visible.replace("1", "2")))

try:
    json.loads("[" * 500_000 + "0" + "]" * 500_000)
except RecursionError:
    print("RecursionError")

try:
    json.loads("[" * 160 + "1e" + "]" * 160)
except json.JSONDecodeError as exc:
    print(exc.pos)
    print(exc.lineno)
    print(exc.colno)
