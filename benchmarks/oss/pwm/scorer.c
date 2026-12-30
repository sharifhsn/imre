/* Also expose Biopython's file-local scorer to the Rust reference. */
#include "_pwm.c"

typedef void (*scorer)(const char *, Py_ssize_t, double *, Py_ssize_t, float *);
scorer const biopython_score = calculate;
