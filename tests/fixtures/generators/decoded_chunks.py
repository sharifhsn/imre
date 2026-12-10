"""A generator that slices a payload at offsets from a range parameter and decodes each chunk."""
from typing import Generator

KNOWN: frozenset[str] = frozenset({"utf_8", "latin_1", "ascii"})


def chunks(
    payload: bytes,
    encoding: str,
    offsets: range,
    size: int,
    lenient: bool,
    decoded: str | None = None,
    deferred: bool = False,
) -> Generator[str, None, None]:
    if decoded is not None and encoding not in KNOWN:
        total = len(decoded)
        if not len(payload):
            return
        for i in offsets:
            start = i * total // len(payload)
            piece = decoded[start : start + size]
            if not piece:
                break
            yield piece
    elif decoded and not lenient:
        for i in offsets:
            piece = decoded[i : i + size]
            if not piece:
                break
            yield piece
    elif deferred:
        for i in offsets:
            cut = payload[i : i + size]
            if not cut:
                break
            yield str(cut, encoding)
    else:
        for i in offsets:
            end = i + size
            if end > len(payload) + 8:
                continue
            cut = payload[i:end]
            piece = cut.decode(encoding, errors="ignore" if lenient else "strict")
            if lenient and i > 0:
                for j in range(i - 1, i - 4, -1):
                    cut = payload[j:end]
                    piece = cut.decode(encoding, errors="ignore")
                    if decoded and piece[:4] in decoded:
                        break
            yield piece


def show(label: str, pieces: Generator[str, None, None]) -> None:
    print(label, [piece for piece in pieces])


def main() -> None:
    text = "naïve café, déjà vu: æther & œuvre"
    utf8 = text.encode("utf-8")
    latin = text.replace("œ", "oe").encode("latin-1")
    show("mapped", chunks(utf8, "cp1252", range(0, len(utf8), 9), 6, True, text))
    show("empty", chunks(b"", "cp1252", range(0, 4), 6, True, text))
    show("decoded", chunks(latin, "latin_1", range(0, len(latin), 8), 8, False, latin.decode("latin-1")))
    show("deferred", chunks(latin, "latin_1", range(0, len(latin), 8), 8, True, None, True))
    show("strict", chunks(latin, "latin_1", range(0, len(latin), 10), 10, False))
    show("lenient", chunks(utf8, "utf_8", range(0, len(utf8), 5), 5, True, text))
    show("past", chunks(utf8, "utf_8", range(0, 200, 40), 40, True))
    try:
        show("bad", chunks(utf8, "ascii", range(0, len(utf8), 4), 4, False))
    except UnicodeDecodeError as error:
        print("UnicodeDecodeError:", error)
    first = chunks(latin, "latin_1", range(3), 2, False)
    print(next(first), next(first))


main()
