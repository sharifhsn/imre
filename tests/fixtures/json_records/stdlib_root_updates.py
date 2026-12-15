import json


def merge(source: str, changes: str) -> None:
    target = json.loads(source)
    updates = json.loads(changes)
    for key in ("second", "π", "last", "second"):
        value = updates.get(key)
        if value is not None:
            target[key] = value
    with open("merged.json", "w", encoding="utf-8") as out:
        json.dump(target, out, indent=2, ensure_ascii=False)


def show() -> None:
    with open("merged.json", "r", encoding="utf-8") as stream:
        print(stream.read())


merge(
    '{"first":1,"second":0,"keep":-0.0,"d":4,"e":5,"f":6,"g":7,"h":8,"first":42}',
    '{"second":"bad","second":{"b":0,"a":[false,null],"b":"✓"},"π":false,"last":0}',
)
show()
merge('{"last":[],"π":true}', '{"π":null,"second":[]}')
show()
# Non-objects are valid JSON. An omitted update must not trigger a type error.
merge('[true]', '{"last":null}')
show()
for source in ("[]", "null", "true", "12", "1.5", '"s"'):
    try:
        merge(source, '{"π":[]}')
    except TypeError as error:
        print(str(error))
try:
    merge("null", "[]")
except AttributeError as error:
    print(str(error))
# None of these failures should open the output or truncate the previous result.
show()


def key_name() -> str:
    print("evaluate key")
    return "value"


def assign(source: str, changes: str) -> str:
    target = json.loads(source)
    updates = json.loads(changes)
    target[key_name()] = updates["replacement"]
    print(json.dumps(target))
    # Replace an appended key with a subtree from a temporary document.
    target["value"] = json.loads('[{"large":18446744073709551617}]')[0]
    return json.dumps(target)


print(assign('{"prefix":0}', '{"replacement":null}'))
try:
    assign("[]", "{}")
except KeyError as error:
    # The RHS fails before either the key or the invalid target is evaluated.
    print(str(error))
try:
    assign("null", '{"replacement":true}')
except TypeError as error:
    print(str(error))
