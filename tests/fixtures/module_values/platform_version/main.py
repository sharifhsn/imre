import platform
import sys

from version_display import matches_runtime

print(matches_runtime())
print(platform.python_implementation().lower() == sys.implementation.name)
version = platform.python_version_tuple()
print(".".join(version) == platform.python_version())
print(".".join(version[:2]) == f"{sys.version_info.major}.{sys.version_info.minor}")
print(platform.system(), platform.release(), platform.version(), platform.machine())
print(platform.libc_ver())
print(platform.mac_ver())
