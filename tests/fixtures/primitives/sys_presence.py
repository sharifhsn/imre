import sys as host


def mobile() -> bool:
    if not hasattr(host, "getandroidapilevel") and hasattr(host, "platform"):
        return False
    return True


print(mobile(), hasattr(host, "getandroidapilevel"))
print(hasattr(host, "getwindowsversion"), hasattr(host, "winver"), hasattr(host, "dllhandle"))
print(hasattr(host, "_emscripten_info"), hasattr(host, "frozen"))
print(hasattr(host, "implementation"), hasattr(host, "version_info"), hasattr(host, "maxsize"))
