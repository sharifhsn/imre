import sys as host


def mobile() -> bool:
    if not hasattr(host, "getandroidapilevel") and hasattr(host, "platform"):
        return False
    return True


print(mobile(), hasattr(host, "getandroidapilevel"))
print(hasattr(host, "getwindowsversion"), hasattr(host, "winver"), hasattr(host, "dllhandle"))
print(hasattr(host, "_emscripten_info"), hasattr(host, "frozen"))
print(hasattr(host, "implementation"), hasattr(host, "version_info"), hasattr(host, "maxsize"))


def fallback() -> tuple[int]:
    print("called")
    return (0,)


print(getattr(host, "pypy_version_info", fallback()) < (7, 3, 22))
print(hasattr(host, "pypy_translation_info"))
print(getattr(host, "frozen", True), getattr(host, "frozen", False))
