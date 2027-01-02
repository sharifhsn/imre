"""Exercise the public collection and execution path in an isolated directory."""

from pytest import main

print(
    int(main(["-q", "--disable-warnings", "-p", "no:cacheprovider", "test_smoke.py"]))
)
