#include <stdlib.h>
#include "../include/Python.h"

PyObject *imre_py_err_no_memory(void);

int imre_vparse(PyObject *args, const char *format, va_list *outputs, size_t keyword_count) {
    size_t converters = 0;
    size_t count = imre_arg_count(format, &converters);
    if (count == SIZE_MAX) {
        PyErr_SetString(PyExc_SystemError, "unsupported PyArg_ParseTuple format");
        return 0;
    }
    if (keyword_count != SIZE_MAX && keyword_count != count) {
        PyErr_SetString(PyExc_SystemError, "keyword count does not match format");
        return 0;
    }
    PyObject *const *items = imre_py_parse_items(args, count);
    if (!items) return 0;

    imre_cleanup local[2];
    imre_cleanup *cleanup = local;
    if (converters > sizeof local / sizeof *local) {
        cleanup = calloc(converters, sizeof *cleanup);
        if (!cleanup) {
            imre_py_err_no_memory();
            return 0;
        }
    }
    int ok = imre_read_args(items, format, count, outputs, cleanup);
    if (cleanup != local) free(cleanup);
    return ok;
}

int PyArg_ParseTupleAndKeywords(PyObject *args, PyObject *kwargs, const char *format,
                                imre_keyword_list names, ...) {
    /* The compiler binds keywords by stub parameter name before calling C. */
    if (kwargs || !names) {
        PyErr_SetString(PyExc_SystemError, "expected bound arguments and a keyword list");
        return 0;
    }
    size_t n = 0;
    while (names[n]) ++n;
    va_list outputs;
    va_start(outputs, names);
    int ok = imre_vparse(args, format, &outputs, n);
    va_end(outputs);
    return ok;
}
