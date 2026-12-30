/* Source compatibility for extensions rebuilt for the Imre runtime. */
#ifndef IMRE_PYTHON_H
#define IMRE_PYTHON_H

#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#define IMRE_EXTERN_C extern "C"
#else
#define IMRE_EXTERN_C
#endif
#ifdef _WIN32
#define PyMODINIT_FUNC IMRE_EXTERN_C __declspec(dllexport) PyObject *
#else
#define PyMODINIT_FUNC IMRE_EXTERN_C __attribute__((visibility("default"))) PyObject *
#endif

typedef struct ImrePyObject PyObject;
typedef intptr_t Py_ssize_t;
typedef PyObject *(*PyCFunction)(PyObject *, PyObject *);
#define _PyCFunction_CAST(func) ((PyCFunction)(void (*)(void))(func))
typedef struct PyMethodDef {
    const char *ml_name;
    PyCFunction ml_meth;
    int ml_flags;
    const char *ml_doc;
} PyMethodDef;

#define METH_VARARGS 0x0001
#define METH_KEYWORDS 0x0002
#define METH_FASTCALL 0x0080
/* Imre runs the extension on the calling thread without an interpreter lock. */
#define Py_BEGIN_ALLOW_THREADS {
#define Py_END_ALLOW_THREADS }
#define PyDoc_STR(text) text
#define PyModuleDef_HEAD_INIT 0
typedef struct PyModuleDef {
    int m_base;
    const char *m_name;
    const char *m_doc;
    Py_ssize_t m_size;
    PyMethodDef *m_methods;
    void *m_slots;
    void *m_traverse;
    void *m_clear;
    void (*m_free)(void *);
} PyModuleDef;

typedef struct {
    void *buf;
    PyObject *obj;
    Py_ssize_t len;
    Py_ssize_t itemsize;
    int readonly;
    int ndim;
    char *format;
    Py_ssize_t *shape;
    Py_ssize_t *strides;
    Py_ssize_t *suboffsets;
    void *internal;
} Py_buffer;

#define PyBUF_SIMPLE 0
#define PyBUF_WRITABLE 0x0001
#define PyBUF_FORMAT 0x0004
#define PyBUF_ND 0x0008
#define PyBUF_STRIDES (0x0010 | PyBUF_ND)
#define PyBUF_C_CONTIGUOUS (0x0020 | PyBUF_STRIDES)

int imre_py_object_get_buffer(PyObject *, Py_buffer *, int);
void imre_py_buffer_release(Py_buffer *);
PyObject *imre_py_module_create_v2(PyModuleDef *);
PyObject *imre_py_none(void);
void imre_py_incref(PyObject *);
void imre_py_decref(PyObject *);
PyObject *imre_py_long_from_unsigned_long(unsigned long);
PyObject *imre_py_long_from_long(long);
PyObject *imre_py_long_from_unsigned_long_long(unsigned long long);
PyObject *imre_py_bytes_from_string_and_size(const char *, Py_ssize_t);
int imre_py_bytes_as_string_and_size(PyObject *, char **, Py_ssize_t *);
const char *imre_py_unicode_as_utf8_and_size(PyObject *, Py_ssize_t *);
PyObject *imre_py_list_get_item(PyObject *, Py_ssize_t);
int imre_py_list_set_item(PyObject *, Py_ssize_t, PyObject *);
int imre_py_list_append(PyObject *, PyObject *);
Py_ssize_t imre_py_list_size(PyObject *);
PyObject *imre_py_call_one_arg(PyObject *, PyObject *);
PyObject *imre_py_exception_class(int);
void imre_py_set_error(PyObject *, const char *);
PyObject *imre_py_err_format(PyObject *, const char *, ...);
/* Borrow the immutable arguments after checking their count. */
PyObject *const *imre_py_parse_items(PyObject *, size_t);
int imre_py_parse_unsigned_long(PyObject *, unsigned long *);
int imre_py_parse_bytes(PyObject *, const char **, Py_ssize_t *);

#define PyObject_GetBuffer imre_py_object_get_buffer
#define PyBuffer_Release imre_py_buffer_release
#define PyModule_Create imre_py_module_create_v2
#define Py_None imre_py_none()
#define Py_INCREF imre_py_incref
#define Py_DECREF imre_py_decref
#define Py_XINCREF imre_py_incref
#define Py_XDECREF imre_py_decref
static inline void imre_py_clear(PyObject **slot) {
    PyObject *old = *slot;
    *slot = NULL;
    Py_XDECREF(old);
}
#define Py_CLEAR(slot) imre_py_clear(&(slot))
#define Py_RETURN_NONE return Py_None
#define PyLong_FromUnsignedLong imre_py_long_from_unsigned_long
#define PyLong_FromLong imre_py_long_from_long
#define PyLong_FromUnsignedLongLong imre_py_long_from_unsigned_long_long
#define PyBytes_FromStringAndSize imre_py_bytes_from_string_and_size
#define PyBytes_AsStringAndSize imre_py_bytes_as_string_and_size
#define PyUnicode_AsUTF8AndSize imre_py_unicode_as_utf8_and_size
#define PyList_GetItem imre_py_list_get_item
#define PyList_SetItem imre_py_list_set_item
#define PyList_Append imre_py_list_append
#define PyList_Size imre_py_list_size
#define PyObject_CallOneArg imre_py_call_one_arg
#define PyExc_BufferError imre_py_exception_class(54)
#define PyExc_RuntimeError imre_py_exception_class(10)
#define PyExc_TypeError imre_py_exception_class(13)
#define PyExc_ValueError imre_py_exception_class(8)
#define PyExc_SystemError imre_py_exception_class(16)
#define PyErr_SetString imre_py_set_error
#define PyErr_Format imre_py_err_format

/* The v2 create symbol guarantees these handle tags.
   A bytes tag with no payload denotes None. */
enum { IMRE_HANDLE_MASK = 7, IMRE_BYTES_TAG = 2, IMRE_BOX_MASK = 15, IMRE_TEXT_TAG = 8 };

static inline int PyBytes_Check(PyObject *obj) {
    uintptr_t bits = (uintptr_t)obj;
    return (bits & IMRE_HANDLE_MASK) == IMRE_BYTES_TAG && bits != IMRE_BYTES_TAG;
}

static inline int PyUnicode_Check(PyObject *obj) {
    return ((uintptr_t)obj & IMRE_BOX_MASK) == IMRE_TEXT_TAG;
}

#define Py_CLEANUP_SUPPORTED 0x20000
typedef int (*imre_converter)(PyObject *, void *);
typedef struct {
    imre_converter convert;
    void *address;
} imre_cleanup;

/* Keep the common constant-format y# and k parsers inline. Only formats
   containing O& need space for rollback records. */
static inline int imre_read_args(PyObject *const *args, const char *p, size_t count,
                                 va_list *outputs, imre_cleanup *cleanup) {
    int ok = 1;
    size_t saved = 0;
    for (size_t i = 0; i < count && ok; ++p, ++i) {
        if (*p == 'O') {
            PyObject *value = args[i];
            if (cleanup && p[1] == '&') {
                ++p;
                imre_converter fn = va_arg(*outputs, imre_converter);
                void *address = va_arg(*outputs, void *);
                ok = fn(value, address);
                if (ok == Py_CLEANUP_SUPPORTED) {
                    cleanup[saved].convert = fn;
                    cleanup[saved++].address = address;
                }
            } else {
                *va_arg(*outputs, PyObject **) = value;
            }
        } else if (*p == 'k') {
            ok = imre_py_parse_unsigned_long(args[i], va_arg(*outputs, unsigned long *));
        } else {
            ++p;
            const char **data = va_arg(*outputs, const char **);
            Py_ssize_t *length = va_arg(*outputs, Py_ssize_t *);
            ok = imre_py_parse_bytes(args[i], data, length);
        }
    }
    if (!ok) {
        for (size_t i = 0; i < saved; ++i)
            cleanup[i].convert(NULL, cleanup[i].address);
    }
    return ok != 0;
}

/* With converters=NULL, stop at the first code that needs rollback
   storage or a format error. The runtime handles both cases. */
static inline size_t imre_arg_count(const char *p, size_t *converters) {
    size_t count = 0;
    for (; *p && *p != ':'; ++p) {
        if (*p == 'y' && p[1] == '#') ++p;
        else if (converters && *p == 'O' && p[1] == '&') {
            ++*converters;
            ++p;
        } else if (*p != 'O' && *p != 'k') return SIZE_MAX;
        ++count;
    }
    return count;
}

int imre_vparse(PyObject *, const char *, va_list *, size_t keyword_count);

static inline int PyArg_ParseTuple(PyObject *args, const char *format, ...) {
    size_t count = imre_arg_count(format, NULL);
    va_list outputs;
    va_start(outputs, format);
    int ok;
    if (count == SIZE_MAX) {
        ok = imre_vparse(args, format, &outputs, SIZE_MAX);
    } else {
        PyObject *const *items = imre_py_parse_items(args, count);
        ok = items && imre_read_args(items, format, count, &outputs, NULL);
    }
    va_end(outputs);
    return ok;
}

#ifdef __cplusplus
typedef const char *const *imre_keyword_list;
#else
typedef char *const *imre_keyword_list;
#endif
int imre_py_parse_keywords(PyObject *, PyObject *, const char *, imre_keyword_list, ...);
#define PyArg_ParseTupleAndKeywords imre_py_parse_keywords

#ifdef __cplusplus
}
#endif
#endif
