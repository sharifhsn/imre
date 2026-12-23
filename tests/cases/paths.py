# Compare sealed POSIX paths, directory consumption, and filesystem effects.

#--- missing_nested_walk_option
from pathlib import Path
def option(required: bool) -> bool:
    return required
Path('a').relative_to(walk_up=option())  # error: missing required argument "required"

#--- missing_nested_constructor_value
from pathlib import Path
def required(x: int) -> int:
    return x
Path(wrong=required())  # error: missing required argument "x"

#--- expanded_segments
from pathlib import Path
Path(*['a', 'b'])  # error: argument unpacking requires a source-defined function or method

#--- wrong_join
from pathlib import Path
Path('a') / 1  # error: a filesystem path requires str or pathlib.Path, got int

#--- with_name_type
from pathlib import Path
Path('a').with_name(Path('b'))  # error: expected str, got pathlib.Path

#--- open_repeated_update
from pathlib import Path
Path('a').open('r++')  # error: unsupported native Path.open mode

#--- open_binary_encoding
from pathlib import Path
Path('a').open('rb', encoding='utf-8')  # error: binary Path.open does not accept an encoding

#--- open_dynamic_mode
from pathlib import Path
mode = 'r'
Path('a').open(mode)  # error: Path.open requires a literal mode

#--- open_other_errors
from pathlib import Path
open('a', errors='surrogateescape')  # error: text open requires errors=None, 'strict' or 'backslashreplace' as a literal

#--- mkdir_descriptor
from pathlib import Path
import os
os.mkdir('new', dir_fd=3)  # error: unexpected keyword argument "dir_fd"

#--- glob_dynamic
from pathlib import Path
import glob, sys
glob.glob(sys.argv[1])  # error: glob.glob requires a literal pathname and fixed boolean flags

#--- glob_no_recursion
from pathlib import Path
import glob
glob.glob('**/*.h')  # error: glob.glob supports a filename pattern after a fixed directory and optional **/ with recursive=True

#--- os_walk_bytes
from pathlib import Path
import os
list(os.walk(b'a'))  # error: a filesystem path requires str or pathlib.Path, got bytes

#--- os_walk_error_handler
from pathlib import Path
import os
list(os.walk('.', onerror=print))  # error: os.walk requires onerror=None

#--- chdir_fd
from pathlib import Path
import os
os.chdir(3)  # error: expected str, bytes or pathlib.Path

#--- open_repeated_mode
from pathlib import Path
Path('a').open('r', mode='w')  # error: unexpected or repeated Path.open argument

#--- incorrect_union_alias
from pathlib import Path
from typing import Union
TextPath = Union[Path, str]
def f(p: TextPath) -> None:
    p = Path(p)
    p = 12  # error: expected str | pathlib.Path, got int
f('a')

#--- wrong_annotation
from pathlib import Path
value: Path = 'a'  # error: expected pathlib.Path, got str

#--- unknown_attribute
from pathlib import Path
print(Path('a').drives)  # error: unsupported native path attribute

#--- windows_sort
from pathlib import Path
from pathlib import PureWindowsPath
sorted([PureWindowsPath('b'), PureWindowsPath('a')])  # error: comparing Python sort keys has no fixed native implementation for these operands

#--- iterdir_arguments
from pathlib import Path
for value in Path('.').iterdir(1):  # error: Path.iterdir takes no arguments
    print(value)

#--- read_argument
from pathlib import Path
Path('a').read_text(1, encoding='utf-8')  # error: expected str, got int

#--- unsupported_method
from pathlib import Path
Path('.').expanduser()  # error: unsupported native Path method

#--- realpath_bytes
from pathlib import Path
import os
os.path.realpath(b'.')  # error: realpath requires a text path

#--- resolve_optional_strict
from pathlib import Path
strict: bool | None = None
Path('.').resolve(strict=strict)  # error: expected bool, got None

#--- absolute_argument
from pathlib import Path
Path('.').is_absolute(True)  # error: Path.is_absolute requires 0 positional arguments

#--- unsupported_import
from pathlib import Path
from pathlib import Win32Path  # error: unsupported sealed standard-library export pathlib.Win32Path
Win32Path('a')
