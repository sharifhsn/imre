import journal

journal.ENTRIES.append("flaky")
print("flaky: attempt", len(journal.ENTRIES))
if len(journal.ENTRIES) < 2:
    raise RuntimeError("not ready")
VALUE = 42
