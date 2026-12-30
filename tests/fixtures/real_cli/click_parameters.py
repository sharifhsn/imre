"""Exercise Click's installed conversions, including real error paths."""

import sys
import uuid
from click import BadParameter, Choice, IntRange, UNPROCESSED, UUID


def exercise(case: str) -> None:
    if case == "unprocessed":
        items = [1, 2]
        converted = UNPROCESSED.convert(items, None, None)
        print(converted is items, converted)
        return
    try:
        if case == "existing":
            existing = uuid.UUID("ef000000-0000-4000-8000-000000000042")
            print(UUID.convert(existing, None, None) is existing)
            return
        if case == "uuid" or case == "bad-uuid":
            text = "  EF000000-0000-4000-8000-000000000042  " if case == "uuid" else "oops"
            print(UUID.convert(text, None, None))
            return
        if case == "unicode" or case == "missing":
            words = Choice(("Straße", "İ", "ΑΒΓ"), case_sensitive=False)
            print(words.convert("STRASSE" if case == "unicode" else "stras", None, None))
            print(words.convert("i\u0307", None, None))
            return
        closed = case == "closed"
        number = IntRange(1, 9, min_open=not closed, max_open=not closed, clamp=case != "invalid")
        raw = "1" if case == "low" else "5" if case == "inside" else "10"
        print(number.convert(raw, None, None))
    except BadParameter as error:
        print(str(error))


exercise(sys.argv[1])
