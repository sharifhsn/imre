"""A module-level import of a module that cannot be found, guarded by a handler
for ImportError, binds the handler's fallback."""

try:
    import absent_dependency
except ImportError:
    absent_dependency = None

try:
    from absent_package.inner import helper

    HAVE_HELPER = True
except ImportError:
    helper = None
    HAVE_HELPER = False

print(absent_dependency is None, helper is None, HAVE_HELPER)
