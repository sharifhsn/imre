#define _GNU_SOURCE 1
#include <stdio.h>
#include <stdlib.h>
#include "../include/Python.h"

int imre_py_c_string_is_utf8(const char *);
PyObject *imre_py_err_no_memory(void);

/* Python decodes each %s separately. Joining invalid UTF-8 fragments with
   printf and decoding once could silently produce a different character. */
static int supported(const char *p, va_list *args) {
    for (; *p; ++p) {
        if ((unsigned char)*p > 127) return 0;
        if (*p != '%') continue;
        ++p;
        if (*p == '%') continue;
        if (*p == 'd') {
            (void)va_arg(*args, int);
            continue;
        }
        if (*p == 'c') {
            int code = va_arg(*args, int);
            if (code < 1 || code > 127) return 0;
            continue;
        }
        if (*p == 's' && imre_py_c_string_is_utf8(va_arg(*args, const char *))) continue;
        if (*p != 'z' || p[1] != 'd') return 0;
        ++p;
        (void)va_arg(*args, Py_ssize_t);
    }
    return 1;
}

PyObject *PyErr_Format(PyObject *exception, const char *format, ...) {
    va_list args;
    va_start(args, format);
    int ok = supported(format, &args);
    va_end(args);
    if (!ok) {
        PyErr_SetString(PyExc_SystemError,
            "Imre PyErr_Format requires an ASCII format with %s (UTF-8), %c (non-NUL ASCII), %d, %zd or %%");
        return NULL;
    }
    char *message;
    va_start(args, format);
    int result = vasprintf(&message, format, args);
    va_end(args);
    if (result < 0) return imre_py_err_no_memory();
    PyErr_SetString(exception, message);
    free(message);
    return NULL;
}
