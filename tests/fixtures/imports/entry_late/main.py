"""The program's entry module keeps the import-order rule: an import after a loop
is refused here, though CPython runs it, while the same statement in an imported
module starts the module where it runs (imports/late). Trunk refuses it in the
entry module on purpose; lifting it there is a separate decision."""

items = [1, 2]
for item in items:
    print(item)
import helper

print(helper.VALUE)
