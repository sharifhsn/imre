"""Exercise filenames containing lone surrogates separately from scalar text."""

import os
import sys

from click.utils import format_filename


if sys.argv[1] == "escaped":
    print(format_filename(os.fsdecode(b"/a/\x80\xff.dat")))
elif sys.argv[1] == "escaped-valid":
    print(format_filename("\udcc3\udca9"))
else:
    raise RuntimeError("unknown escaped filename case")
