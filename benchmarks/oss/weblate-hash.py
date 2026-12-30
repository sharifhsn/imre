"""Hash catalogs with Weblate's checksum functions or call siphashc directly."""

import sys
from pathlib import Path

from hash import calculate_hash, raw_hash
from siphashc import siphash


def hashes(mode: str, path: Path, passes: int) -> list[int]:
    ids: list[int] = []
    data = path.read_bytes()
    if mode == "bulk":
        for _ in range(passes):
            ids = [siphash(b"Weblate Sip Hash", data)]
        return ids
    if mode == "fresh-bytes":
        for _ in range(passes):
            ids = [siphash(b"Weblate Sip Hash", field) for field in data.split(b"\0")]
        return ids
    if mode == "fresh":
        for _ in range(passes):
            ids = [calculate_hash(text) for text in data.decode().split("\0")]
        return ids

    fields = data.decode().split("\0")
    if mode == "single":
        for _ in range(passes):
            ids = [calculate_hash(text) for text in fields]
    elif mode == "content":
        pairs = [(fields[i], fields[i + 1]) for i in range(0, len(fields), 2)]
        for _ in range(passes):
            ids = [calculate_hash(source, context) for source, context in pairs]
    elif mode == "raw":
        ids = [raw_hash(msgid) for msgid in fields]
    else:
        raise ValueError(mode)
    return ids


mode = sys.argv[1]
if mode == "edges":
    print(raw_hash(), calculate_hash(), raw_hash("ab", "", "c"), raw_hash("abc"))
    print(raw_hash("é\0", "🌍"), siphash("Weblate Sip Hash", "é\0🌍".encode()))
    print(siphash("é" * 8, b"\0"), siphash(b"\0" * 16, ""))
    for key in ["", "a" * 15, "é" * 16]:
        try:
            print(siphash(key, b""))
        except ValueError as error:
            print(str(error))
else:
    ids = hashes(mode, Path(sys.argv[2]), int(sys.argv[3]))
    signed = mode in ("single", "content", "fresh")
    with open("ids", "wb") as output:
        for value in ids:
            output.write(value.to_bytes(8, "little", signed=signed))
