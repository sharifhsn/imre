import json
from io import StringIO


def patch(text: str) -> str:
    with StringIO(text) as stream:
        manifest = json.load(stream)
    artifacts: dict[str, dict] = manifest["artifacts"]
    for name in ("a", "missing", "b", "c", "a"):
        artifact = artifacts.get(name)
        if artifact is None:
            continue
        artifact.setdefault("checksums", {})["sha256"] = name
    return json.dumps(manifest)


print(
    patch(
        '{"artifacts":{"a":{"checksums":{"md5":"x","sha256":"old"}},"b":{},"c":null}}'
    )
)


def patch_all(text: str) -> str:
    doc = json.loads(text)
    for key, row in doc["files"].items():
        if row["kind"] != "zip":
            continue
        if "zip" == row["kind"]:
            row.setdefault("hash", {})["sha256"] = key
    return json.dumps(doc)


for text in (
    '{"files":{"one":{"kind":7,"hash":false},"ß":{"kind":"zip"},"x":{"kind":"zip"}}}',
    '{"files":{}}',
    '{"files":null}',
    '{"files":{"x":true}}',
    '{"files":{"x":{}}}',
    '{"files":{"x":{"kind":"zip","hash":null}}}',
    '{"files":{}, "broken":',
):
    try:
        print(patch_all(text))
    except AttributeError:
        print("no items")
    except KeyError as missing:
        print(missing)
    except TypeError:
        print("invalid row or hash")
    except json.JSONDecodeError:
        print("invalid syntax")


def aliases() -> None:
    doc = json.loads('{"part":{},"seed":{"old":0}}')
    doc["part"]["x"] = json.loads("[1]")[0]
    part = doc["part"]
    alias = part.setdefault("shared", doc["seed"])
    alias["old"] = 2
    print(json.dumps(doc))
    part["shared"] = {}
    part["shallow"] = {"copy": alias}
    alias["extra"] = 3
    print(json.dumps(doc))

    # Evaluate the inner insertion before probing the outer key.
    print(json.dumps(part.setdefault("new", {"x": part.setdefault("new", 1)})))
    print(
        part.setdefault("missing") is None, part.setdefault("missing", "unused") is None
    )
    # The unused default would form a cycle if inserted.
    print(json.dumps(part.setdefault("x", doc)))
    try:
        part.setdefault("cycle", doc)
        print(json.dumps(doc))
    except ValueError:
        print("cycle")


aliases()


def trace(label: str) -> str:
    print(label)
    return label


def order(text: str) -> None:
    doc = json.loads(text)
    # Assignment evaluates the RHS first. Attribute lookup precedes arguments.
    doc[trace("row")].setdefault(trace("key"), {"d": trace("default")})[
        trace("field")
    ] = trace("rhs")
    print(json.dumps(doc))


for text in (
    '{"row":{}}',
    '{"row":{"key":{}}}',
    '{"row":{"key":false}}',
    '{"row":[]}',
    "{}",
):
    try:
        order(text)
    except AttributeError:
        print("no setdefault")
    except KeyError as missing:
        print(missing)
    except TypeError:
        print("invalid existing value")


def default_failure(text: str) -> None:
    doc = json.loads(text)
    row = doc["row"]
    for key in ("hit", "miss"):
        try:
            row.setdefault(key, row.get(trace("hit"), doc["absent"]))
        except KeyError as missing:
            print(missing, json.dumps(doc))
    try:
        row["hit"].get(trace("unexpected"), doc["absent"])
    except AttributeError:
        print("no get")


default_failure('{"row":{"hit":0}}')


def live_items() -> None:
    doc = json.loads('{"rows":{"a":1,"b":2}}')
    rows = doc["rows"]
    for key, value in rows.items():
        print(key, json.dumps(value))
        rows["b"] = 3
    try:
        for key, value in rows.items():
            rows.setdefault("last", value)
    except RuntimeError:
        print("size changed")


live_items()


def partial_dump() -> None:
    doc = json.loads('{"row":{"name":"archive","files":["v",3,NaN]}}')
    row = doc["row"]
    row["new"] = "stamp"
    print(
        "new" in row,
        "arch" in row["name"],
        "v" in row["files"],
        "3" not in row["files"],
    )
    output = StringIO()
    try:
        json.dump(doc, output, allow_nan=False)
    except ValueError:
        print(output.getvalue())


partial_dump()


def release_notes(raw: str, expected: str) -> None:
    doc = json.loads('{"notes":"' + raw + '","file":{}}')
    doc["file"]["digest"] = "abc"
    # Dump both before and after the first read of the notes.
    ascii_dump = json.dumps(doc)
    unicode_dump = json.dumps(doc, ensure_ascii=False)
    notes: str = doc["notes"]
    header = '{"notes": '
    end = ', "file": {"digest": "abc"}}'
    assert notes == expected
    assert ascii_dump == header + json.dumps(expected) + end
    assert unicode_dump == header + json.dumps(expected, ensure_ascii=False) + end
    assert json.dumps(doc) == ascii_dump


release_notes(r"Title\r\n\t\"\\\f\b" * 80, 'Title\r\n\t"\\\f\b' * 80)
release_notes(r"\u0052\/é" * 80, "R/é" * 80)
