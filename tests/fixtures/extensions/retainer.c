#define PY_SSIZE_T_CLEAN
#include <Python.h>
#include <stdint.h>

static PyObject *retained_list;
static PyObject *retained_callback;
static PyObject *retained_args;
static PyObject *input;
static const char *span;
static Py_ssize_t size;
static Py_buffer grid;

static void clear_retained(void *module) {
    (void)module;
    PyBuffer_Release(&grid);
    Py_CLEAR(retained_list);
    Py_CLEAR(retained_callback);
    Py_CLEAR(retained_args);
    Py_CLEAR(input);
}

static PyObject *remember(PyObject *self, PyObject *args) {
    PyObject *items, *callback;
    if (!PyArg_ParseTuple(args, "OO:remember", &items, &callback))
        return NULL;
    Py_INCREF(items);
    Py_INCREF(callback);
    clear_retained(NULL);
    retained_list = items;
    retained_callback = callback;
    Py_RETURN_NONE;
}

static PyObject *same(PyObject *self, PyObject *args) {
    PyObject *candidate;
    if (!PyArg_ParseTuple(args, "O:same", &candidate))
        return NULL;
    return PyLong_FromUnsignedLong(candidate == retained_list);
}

static PyObject *first(PyObject *self, PyObject *args) {
    if (!PyArg_ParseTuple(args, ":first"))
        return NULL;
    if (retained_list == NULL) {
        PyErr_SetString(PyExc_RuntimeError, "no retained list");
        return NULL;
    }
    PyObject *value = PyList_GetItem(retained_list, 0);
    if (value == NULL)
        return NULL;
    Py_INCREF(value);
    return value;
}

static PyObject *replace_and_call(PyObject *self, PyObject *args) {
    PyObject *value;
    if (!PyArg_ParseTuple(args, "O:replace_and_call", &value))
        return NULL;
    if (retained_list == NULL) {
        PyErr_SetString(PyExc_RuntimeError, "no retained list");
        return NULL;
    }
    Py_INCREF(value);  /* PyList_SetItem steals this reference, including on failure. */
    if (PyList_SetItem(retained_list, 0, value) < 0)
        return NULL;
    /* The callback may re-enter the extension and release or replace itself. */
    PyObject *callback = retained_callback;
    Py_INCREF(callback);
    PyObject *result = PyObject_CallOneArg(callback, value);
    Py_DECREF(callback);
    return result;
}

static PyObject *store_bytes(PyObject *self, PyObject *args) {
    PyObject *value;
    if (!PyArg_ParseTuple(args, "O:store_bytes", &value))
        return NULL;
    if (retained_list == NULL) {
        PyErr_SetString(PyExc_RuntimeError, "no retained list");
        return NULL;
    }
    Py_INCREF(value);
    if (PyList_SetItem(retained_list, 0, value) < 0)
        return NULL;
    Py_RETURN_NONE;
}

static PyObject *release(PyObject *self, PyObject *args) {
    if (!PyArg_ParseTuple(args, ":release"))
        return NULL;
    clear_retained(NULL);
    Py_RETURN_NONE;
}

/* Exercise a copied C buffer, a slice without a terminator and size errors. */
static PyObject *buffer_bytes(PyObject *self, PyObject *args) {
    const char *data;
    Py_ssize_t length;
    unsigned long mode;
    if (!PyArg_ParseTuple(args, "y#k:buffer_bytes", &data, &length, &mode)) return NULL;
    if (mode == 1) return PyBytes_FromStringAndSize(NULL, length);
    if (mode == 2) return PyBytes_FromStringAndSize(NULL, -1);
    if (mode == 3) return PyBytes_FromStringAndSize(NULL, INTPTR_MAX);
    if (mode == 4) {
        char local[] = {'x', 0, (char)0xff};
        PyObject *owned = PyBytes_FromStringAndSize(local + 1, 2);
        ((volatile char *)local)[1] = 'y';
        return owned;
    }
    if (mode == 6) {
        PyObject *value;
        if (!PyArg_ParseTuple(args, "Ok", &value, &mode)) return NULL;
        if (PyBytes_AsStringAndSize(value, NULL, &length) < 0) return NULL;
    }
    if (mode == 5) {
        PyObject *result = PyBytes_FromStringAndSize(NULL, length);
        char *write;
        Py_ssize_t size;
        if (!result) return NULL;
        if (PyBytes_AsStringAndSize(result, &write, &size) < 0) {
            Py_DECREF(result);
            return NULL;
        }
        for (Py_ssize_t i = 0; i < size; ++i) write[i] = data[size - 1 - i];
        return result;
    }
    if (mode == 7)
        return PyErr_Format(PyExc_ValueError, "%s%s", "\xc3", "\xa9");
    return PyBytes_FromStringAndSize(data, length);
}

/* A false declaration in the installed stub must fail at the native boundary. */
static PyObject *echo(PyObject *self, PyObject *args) {
    PyObject *value;
    if (!PyArg_ParseTuple(args, "O", &value))
        return NULL;
    Py_INCREF(value);
    return value;
}

static PyObject *pin_args(PyObject *self, PyObject *args) {
    Py_INCREF(args);
    Py_CLEAR(retained_args);
    retained_args = args;
    Py_RETURN_NONE;
}

static PyObject *pinned_value(PyObject *self, PyObject *args) {
    PyObject *value;
    if (retained_args == NULL || !PyArg_ParseTuple(retained_args, "O", &value))
        return NULL;
    Py_INCREF(value);
    return value;
}

static PyObject *pin(PyObject *self, PyObject *const *args, Py_ssize_t nargs) {
    if (nargs != 2)
        return PyErr_Format(PyExc_TypeError, "pin received %zd arguments", nargs);
    Py_ssize_t n;
    const char *data;
    if (PyUnicode_Check(args[0])) {
        if (!(data = PyUnicode_AsUTF8AndSize(args[0], &n))) return NULL;
    } else if (PyBytes_Check(args[0])) {
        char *out;
        if (PyBytes_AsStringAndSize(args[0], &out, &n) < 0) return NULL;
        data = out;
    } else {
        return PyErr_Format(PyExc_TypeError, "expected str or bytes");
    }
    Py_INCREF(args[0]);
    Py_CLEAR(input);
    input = args[0];
    span = data;
    size = n;

    PyObject *maximum = PyLong_FromUnsignedLongLong(UINT64_MAX);
    if (!maximum) return NULL;
    PyObject *result = PyObject_CallOneArg(args[1], maximum);
    Py_DECREF(maximum);
    if (!result) return NULL;
    Py_DECREF(result);

    /* The callback may have released or replaced our globals. Our two borrowed
       operands and the entire original C span must still be live. */
    if (data[n] != 0)
        return PyErr_Format(PyExc_SystemError, "missing terminator after %zd bytes", n);
    Py_INCREF(args[0]);
    return args[0];
}

static PyObject *read_span(PyObject *self, PyObject *args) {
    if (!PyArg_ParseTuple(args, "")) return NULL;
    if (!input) return PyErr_Format(PyExc_RuntimeError, "no input");
    return PyBytes_FromStringAndSize(span, size + 1);
}

static PyObject *describe(PyObject *self, PyObject *args) {
    if (!PyArg_ParseTuple(args, "")) return NULL;
    PyObject *obj = input ? input : Py_None;
    const char *text;
    if (PyBytes_Check(obj)) {
        char *out;
        if (PyBytes_AsStringAndSize(obj, &out, NULL) < 0) return NULL;
        text = out;
    } else {
        text = PyUnicode_AsUTF8AndSize(obj, NULL);
        if (!text) return NULL;
    }
    return PyErr_Format(PyExc_ValueError, "%zd bytes (%s) %%", size, text);
}

/* Observe a borrowed buffer's address without extending its lifetime. */
static PyObject *buffer_address(PyObject *self, PyObject *args) {
    PyObject *value;
    char *buffer;
    Py_ssize_t length;
    if (!PyArg_ParseTuple(args, "O", &value)) return NULL;
    if (PyBytes_AsStringAndSize(value, &buffer, &length) < 0) return NULL;
    return PyLong_FromUnsignedLongLong((uintptr_t)buffer);
}

/* The producing frame can drop both base and matrix after this call. */
static PyObject *pin_grid(PyObject *self, PyObject *args, PyObject *kwargs) {
    PyObject *base, *matrix;
    static char *names[] = {"base", "matrix", NULL};
    if (!PyArg_ParseTupleAndKeywords(args, kwargs, "OO", names, &base, &matrix)) return NULL;
    PyBuffer_Release(&grid);
    int flags = PyBUF_WRITABLE | PyBUF_FORMAT | PyBUF_C_CONTIGUOUS;
    if (PyObject_GetBuffer(matrix, &grid, flags) < 0) return NULL;
    Py_buffer flat;
    if (PyObject_GetBuffer(base, &flat, PyBUF_SIMPLE) < 0) {
        PyBuffer_Release(&grid);
        return NULL;
    }
    int ok = grid.buf == flat.buf && grid.len == flat.len
        && !flat.shape && !flat.strides && !flat.format && !grid.readonly
        && grid.ndim == 2 && grid.format[0] == 'd' && grid.itemsize == sizeof(double);
    PyBuffer_Release(&flat);
    if (!ok) {
        PyBuffer_Release(&grid);
        return PyErr_Format(PyExc_ValueError, "expected a double matrix sharing base");
    }
    Py_INCREF(base);
    return base;
}

static PyObject *holds_grid(PyObject *self, PyObject *args) {
    PyObject *value;
    if (!PyArg_ParseTuple(args, "O", &value)) return NULL;
    return PyLong_FromLong(value == grid.obj);
}

static PyObject *write_cell(PyObject *self, PyObject *args) {
    unsigned long row, col, value;
    if (!PyArg_ParseTuple(args, "kkk", &row, &col, &value)) return NULL;
    if (!grid.obj || row >= (unsigned long)grid.shape[0] || col >= (unsigned long)grid.shape[1])
        return PyErr_Format(PyExc_ValueError, "cell outside grid");
    char *address = (char *)grid.buf + row * grid.strides[0] + col * grid.strides[1];
    *(double *)address = value;
    Py_INCREF(grid.obj);
    return grid.obj;
}

typedef struct {
    Py_buffer view;
    int digit;
    int *released;
} Probe;

static int writable(PyObject *obj, void *address) {
    Probe *probe = address;
    if (!obj) {
        *probe->released = *probe->released * 10 + probe->digit;
        PyBuffer_Release(&probe->view);
        return 0;
    }
    if (PyObject_GetBuffer(obj, &probe->view, PyBUF_WRITABLE) < 0) return 0;
    return Py_CLEANUP_SUPPORTED;
}

static int visit_length(PyObject *callback, void *address) {
    Py_buffer *view = address;
    PyObject *length = PyLong_FromUnsignedLongLong(view->len);
    if (!length) return 0;
    PyObject *result = PyObject_CallOneArg(callback, length);
    Py_DECREF(length);
    if (!result) return 0;
    Py_DECREF(result);
    return 1;
}

static PyObject *test_rollback(PyObject *self, PyObject *args) {
    int released = 0;
    Probe a = {.digit = 1, .released = &released};
    Probe b = {.digit = 2, .released = &released};
    Probe c = {.digit = 3, .released = &released};
    int ok = PyArg_ParseTuple(args, "O&O&O&O&",
        writable, &a, visit_length, &a.view, writable, &b, writable, &c);
    /* The last argument is read-only. Expect exactly two cleanups in order. */
    if (!ok && released == 12 && !a.view.obj && !b.view.obj && !c.view.obj) return NULL;
    PyBuffer_Release(&a.view);
    PyBuffer_Release(&b.view);
    PyBuffer_Release(&c.view);
    return PyErr_Format(PyExc_SystemError, "converter cleanup order was %d", released);
}

static PyMethodDef methods[] = {
    {"pin_grid", _PyCFunction_CAST(pin_grid), METH_VARARGS | METH_KEYWORDS, NULL},
    {"holds_grid", holds_grid, METH_VARARGS, NULL},
    {"write_cell", write_cell, METH_VARARGS, NULL},
    {"test_rollback", test_rollback, METH_VARARGS, NULL},
    {"buffer_address", buffer_address, METH_VARARGS, NULL},
    {"pin", _PyCFunction_CAST(pin), METH_FASTCALL, NULL},
    {"read_span", read_span, METH_VARARGS, NULL},
    {"describe", describe, METH_VARARGS, NULL},
    {"remember", remember, METH_VARARGS, NULL},
    {"same", same, METH_VARARGS, NULL},
    {"first", first, METH_VARARGS, NULL},
    {"replace_and_call", replace_and_call, METH_VARARGS, NULL},
    {"store_bytes", store_bytes, METH_VARARGS, NULL},
    {"buffer_bytes", buffer_bytes, METH_VARARGS, NULL},
    {"wrong_return", echo, METH_VARARGS, NULL},
    {"byte_view", echo, METH_VARARGS, NULL},
    {"wrong_format", echo, METH_VARARGS, NULL},
    {"pin_args", pin_args, METH_VARARGS, NULL},
    {"pinned_value", pinned_value, METH_VARARGS, NULL},
    {"release", release, METH_VARARGS, NULL},
    {NULL, NULL, 0, NULL}
};

static struct PyModuleDef module = {
    PyModuleDef_HEAD_INIT, "retainer", NULL, -1, methods, NULL, NULL, NULL, clear_retained
};

PyMODINIT_FUNC PyInit_retainer(void) {
    return PyModule_Create(&module);
}
