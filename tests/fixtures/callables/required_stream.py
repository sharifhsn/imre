import sys
from typing import TextIO


def write(data: TextIO) -> None:
    data.write("via stream\n")
    data.flush()


write(sys.stdout)

del sys.stdout
try:
    write(sys.stdout)
except AttributeError as exc:
    sys.__stdout__.write(str(exc))
sys.stdout = sys.__stdout__
print(" restored")
