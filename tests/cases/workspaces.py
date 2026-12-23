# Compare scoped workspaces and path mutations with CPython 3.14+.

#--- nullcontext_dormant_poison
from pathlib import Path
from tempfile import TemporaryDirectory
from contextlib import nullcontext  # error: unsupported sealed standard-library export contextlib.nullcontext
def dormant():
    status: int = True

#--- async_temporary_directory
from pathlib import Path
from tempfile import TemporaryDirectory
async def f() -> None:
    async with TemporaryDirectory():  # error: async with requires a TaskGroup or Semaphore
        pass

#--- manual_enter
from pathlib import Path
from tempfile import TemporaryDirectory
print(TemporaryDirectory().__enter__())  # error: __enter__ has no fixed native implementation for these operands

#--- manual_cleanup
from pathlib import Path
from tempfile import TemporaryDirectory
TemporaryDirectory().cleanup()  # error: cleanup has no fixed native implementation for these operands

#--- bytes_directory
from pathlib import Path
from tempfile import TemporaryDirectory
with TemporaryDirectory(dir=b'.'):  # error: expected str, got bytes
    pass

#--- nullable_prefix
from pathlib import Path
from tempfile import TemporaryDirectory
with TemporaryDirectory(prefix=None):  # error: expected str, got None
    pass

#--- rmdir_argument
from pathlib import Path
from tempfile import TemporaryDirectory
Path('a').rmdir(True)  # error: Path.rmdir requires 0 positional arguments

#--- replace_optional_target
from pathlib import Path
from tempfile import TemporaryDirectory
def move(target: Path | None) -> Path:
    return Path('a').replace(target)  # error: a filesystem path requires str or pathlib.Path, got pathlib.Path | None
