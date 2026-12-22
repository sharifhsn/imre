"""Run with python scripts/test_suggest_extension_stub.py. Requires Clang."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("suggest_extension_stub.py")
BITCOUNT = SCRIPT.parents[1] / "tests/fixtures/scikit_build/native.c"


class StubTest(unittest.TestCase):
    def suggest(self, source):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "wrapper.c"
            path.write_text(source)
            return subprocess.run(
                [sys.executable, SCRIPT, path], text=True, capture_output=True
            )

    def test_bytes(self):
        result = self.suggest(BITCOUNT.read_text())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "def popcount(arg0: bytes, /) -> int: ...\n")

    def test_no_partial_output(self):
        source = BITCOUNT.read_text().replace(
            "{NULL, NULL, 0, NULL}", '{"unknown", popcount, 42, NULL}, {NULL, NULL, 0, NULL}'
        )
        result = self.suggest(source)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Cannot infer unknown", result.stderr)
        self.assertEqual(result.stdout, "")

    def test_fastcall(self):
        source = """
#include <Python.h>
int PyBytes_Check(PyObject *);
int PyUnicode_Check(PyObject *);
PyObject *imre_py_err_format(PyObject *, const char *, ...);
static int convert(PyObject *x) {
    if (PyUnicode_Check(x)) return 1;
    if (PyBytes_Check(x)) return 1;
    imre_py_err_format(NULL, "expected text");
    return 0;
}
static PyObject *count(PyObject *self, PyObject *const *args, Py_ssize_t n) {
    PyObject *text;
    if (n != 1) return NULL;
    text = args[0];
    if (!convert(text)) return NULL;
    return PyLong_FromUnsignedLong(1);
}
static PyMethodDef methods[] = {
    {"count", (PyCFunction)count, 0x80, NULL}, {NULL, NULL, 0, NULL}
};
"""
        result = self.suggest(source)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "def count(text: str | bytes, /) -> int: ...\n")
        result = self.suggest(source.replace("n != 1", "n < 1"))
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")


if __name__ == "__main__":
    unittest.main()
