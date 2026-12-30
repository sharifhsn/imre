"""Count CPython cyclic Batch and Finding objects outside the timing runs."""

import gc
import runpy
import sys

# With automatic collection disabled all intact back-linked pages must
# still be present after the application frame is gone.
gc.disable()
program = sys.argv.pop(1)
scope = runpy.run_path(program, run_name="__main__")


def count():
    batch = scope["Batch"]
    finding = scope["Finding"]
    return sum(type(o) is batch or type(o) is finding for o in gc.get_objects())


before = count()
gc.collect()
after = count()
print("CPGC", before, after)
