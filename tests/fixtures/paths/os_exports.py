"""Target-dependent module attributes must respect aliasing and shadowing."""
import os as system


def same() -> bool:
    if hasattr(system, "geteuid"):
        return system.geteuid() == getattr(system, "geteuid")()
    return False


def shadow(hasattr) -> bool:
    return hasattr("test", "geteuid")


def different(obj: str, attr: str) -> bool:
    return obj == attr


print(same(), hasattr(system, "getuid"), getattr(system, "getuid")() == system.getuid())
print(shadow(different))
