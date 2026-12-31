"""Exercise the installed packaging dependency used by Black."""

import copy
import sys

from packaging.specifiers import InvalidSpecifier, Specifier, SpecifierSet


def exercise(case: str) -> None:
    original = Specifier(">=1.2.0", prereleases=False)
    try:
        if case == "same":
            print(copy.replace(original) is original)
            print(copy.replace(original, version="1.2.0") is original)
        elif case == "version":
            changed = copy.replace(original, version="2!1.3rc1")
            print(changed, changed.operator, changed.version, changed.prereleases)
        elif case == "operator":
            print(copy.replace(original, operator="~=", version="3.8"))
        elif case == "reset":
            preview = Specifier(">=2.0a1", prereleases=False)
            reset = copy.replace(preview, prereleases=None)
            print(preview.prereleases, reset.prereleases, reset is preview)
        elif case == "wildcard":
            print(copy.replace(original, operator="==", version="3.13.*"))
        elif case == "invalid":
            print(copy.replace(original, version="3.*"))
        elif case == "keyword":
            print(copy.replace(original, revision="2"))
        elif case == "hash":
            peer = Specifier(">=1.2", prereleases=True)
            print(original == peer, hash(original), hash(peer), hash(original))
        elif case == "reflected":
            print(original == ">=1.2", ">=1.2" == original, original == "broken")
        elif case == "set":
            bounds = SpecifierSet(">=1,!=1.4,<2")
            other = copy.replace(bounds, specifiers=">=2,<3")
            print(bounds, other, bounds.contains("1.4"), other.contains("2.1"))
        elif case == "cache":
            left = SpecifierSet("<3,>=1,>=1")
            right = SpecifierSet(">=1,<3")
            print(left == right, hash(left), hash(left), hash(right))
        elif case == "filter":
            print(list(original.filter(["1.1", "1.2", "1.8a1", "2.3"])))
        elif case == "arbitrary":
            raw = Specifier("===nightly")
            print(raw, raw.contains("nightly"), raw.contains("stable"))
        else:
            raise ValueError(case)
    except InvalidSpecifier as exc:
        print("InvalidSpecifier", str(exc))
    except TypeError as exc:
        print("TypeError", str(exc))
    print(original, original.prereleases)


exercise(sys.argv[1])
