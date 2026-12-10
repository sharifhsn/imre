from __future__ import annotations

from json import dumps
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Sequence
    from typing import TypedDict

    Names = list[str]

    class Result(TypedDict):
        """Keys of a detection result."""

        encoding: str | None
        language: str
        confidence: float | None

    class Options(TypedDict, total=False):
        strict: bool
        limit: int


def detect(data: bytes, known: Sequence[str]) -> Result:
    encoding = known[0] if data and len(known) > 0 else None
    confidence = 1.0 - len(data) / 10 if data else None
    return {
        "encoding": encoding,
        "language": "en" if data else "",
        "confidence": confidence,
    }


def options(limit: int) -> Options:
    return {"strict": limit > 2, "limit": limit}


def keys(result: Result) -> Names:
    return [key for key in result]


def describe(result: Result) -> str:
    encoding: str | None = result["encoding"]
    confidence: float | None = result["confidence"]
    known = "unknown" if confidence is None else f"{confidence:.1f}"
    return f"{encoding or '-'} {known} {result['language'] == 'en'}"


first = detect(b"abc", ["utf_8", "ascii"])
empty = detect(b"", [])
print(describe(first), describe(empty), len(first))
print(keys(first), dumps(first), dumps(empty))
print(dumps(options(3)), dumps(options(1)), keys(detect(b"x", [])) == keys(empty))
