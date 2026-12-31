INITIAL = 255
DEFAULT = INITIAL

import sys as runtime

if runtime.version_info[0] == 3:
    convert = lambda value: value
else:
    convert = ord

if 3 != runtime.version_info[0]:
    OCTET = chr(DEFAULT)
else:
    OCTET = DEFAULT


def read() -> int:
    print("read")
    return OCTET


def result() -> int:
    return convert(read())
