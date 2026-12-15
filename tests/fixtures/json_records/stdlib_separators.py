import json

sep = (" ; ", " => ")
print(json.dumps({"z": {"big": 1, "a": 5}, "a": {}}, sort_keys=True, separators=sep))
print(json.dumps({10: "ten", -2: "minus", 2: "two"}, sort_keys=True, separators=["|", ":"]))
print(json.dumps(json.loads('{"z":[1,2],"a":2,"z":3}'), sort_keys=True, separators="⋅:"))
print(json.dumps([1, 2], separators=("", "")))
print(json.dumps([1, 2], indent=1, separators=(" ;", " : ")))
print(json.dumps({"x": 1, "y": 2}, separators={"|": 0, "=": 0}))
sep_list = [1, 2]
try:
    json.dumps({"x": 1}, separators=sep_list)
except TypeError as exc:
    print(str(exc))
try:
    json.dumps([1, 2], separators=[";", False])
except TypeError as exc:
    print(str(exc))
try:
    json.dumps([1, 2], separators=b",:")
except TypeError as exc:
    print(str(exc))
try:
    json.dumps(None, separators=[])
except ValueError as exc:
    print(str(exc))
try:
    json.dumps(None, separators={"!"})
except ValueError as exc:
    print(str(exc))
for bad in [(b",", ":"), (b";", "=")]:
    try:
        json.dumps({1: 2, 3: 4}, separators=bad)
    except TypeError as exc:
        print(str(exc))
with open("sorted.json", "w") as sink:
    json.dump(json.loads('{"z":true,"a":{"b":1,"a":2}}'), sink, indent=2,
              sort_keys=True, separators=(",", ":"))
with open("sorted.json") as source:
    print(source.read())

# Escaped duplicates replace values at the first key's position, even
# when the object is large enough to need a key index.
wide = json.loads(r'{"z":NaN,"b":2,"c":3,"d":4,"e":5,"f":6,"a":1,"\u007a":{"y":0,"x":1,"y":8},"b":9}')
print(json.dumps(wide, allow_nan=False))
print(json.dumps(wide, allow_nan=False, sort_keys=True))
partial = json.loads(r'{"z":0,"b":2,"c":3,"d":4,"e":5,"f":6,"a":1,"b":9,"\u0063":NaN}')
with open("partial.json", "w") as sink:
    try:
        json.dump(partial, sink, allow_nan=False, sort_keys=True)
    except ValueError:
        print("ValueError")
with open("partial.json") as source:
    print(repr(source.read()))
try:
    json.dump(partial, sink, allow_nan=False)
except ValueError as exc:
    print(str(exc))

indents: list[int | None] = [None, 2]
for doc in ["[]", "[1]", "[1,2]", "[1,NaN]", '{"x":1}', '{"x":[1,2]}']:
    for indentation in indents:
        with open("partial.json", "w") as sink:
            try:
                json.dump(json.loads(doc), sink, separators=(False, ":"), indent=indentation,
                          allow_nan=False)
            except TypeError:
                print("TypeError")
            except ValueError:
                print("ValueError")
        with open("partial.json") as source:
            print(repr(source.read()))

with open("partial.json", "w") as sink:
    try:
        json.dump({"x": 1}, sink, separators=(",", False))
    except TypeError:
        print("TypeError")
with open("partial.json") as source:
    print(repr(source.read()))

print(json.dumps("é", separators=(False, ":"), indent=1 << 80))
print(json.dumps(json.loads('"é"'), separators=(False, ":"), ensure_ascii=False))
try:
    json.dumps("x", separators=(False,))
except ValueError:
    print("ValueError")
try:
    json.dumps([], separators=(False, ":"), indent=1 << 80)
except OverflowError:
    print("OverflowError")
