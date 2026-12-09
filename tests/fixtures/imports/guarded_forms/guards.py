print("guards begins")
try:
    import present_a
except ModuleNotFoundError:
    present_a = None
try:
    import absent_a
except ModuleNotFoundError:
    absent_a = None
try:
    import absent_b
except Exception:
    absent_b = None
try:
    from present_b import VALUE
except ImportError as e:
    VALUE = 0
try:
    from absent_c import OTHER
except ImportError as error:
    OTHER = -1
try:
    from present_b import VALUE as checked
except (ImportError, AttributeError):
    STATE = "missing"
else:
    STATE = "present " + str(checked)
try:
    from absent_d import dumps
except ImportError:
    from json import dumps
try:
    import absent_e
except ImportError:
    FALLBACK = "fallback"
else:
    FALLBACK = "found"


def dumps_name() -> str:
    return dumps([1, 2])
