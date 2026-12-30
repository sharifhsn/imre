import sys



def annotations(cls):
    if sys.version_info >= (3, 14):
        import annotationlib
        return annotationlib.get_annotations(cls)
    return cls.__dict__.get("__annotations__", {})


def fail(cls, obj):
    raise TypeError


def construct(cls, *args, **kwargs):
    return dict(*args, **kwargs)


class Factory(type):
    def __new__(cls, name, bases, attrs, flag=True):
        if "Model" in globals():
            print("existing")
        attrs["__new__"] = construct
        result = super(Factory, cls).__new__(cls, name, bases, attrs)
        if "__annotations__" in attrs:
            ann = attrs["__annotations__"]
        else:
            ann = annotations(result)
        ann = {k: print(v) for k, v in ann.items()}
        for base in bases:
            ann.update(annotations(base))
        result.__annotations__ = ann
        if not hasattr(result, "__total__"):
            result.__total__ = flag
        return result

    __instancecheck__ = __subclasscheck__ = fail

Model = Factory("Model", (dict,), {})
Model.__module__ = __name__
Model.__doc__ = "data"


class Meta(type):
    def __instancecheck__(cls, instance):
        return isinstance(instance, int)

sentinel = object()


class Number(metaclass=Meta):
    def __new__(cls, x=sentinel):
        return int(x)

for marker in (Number,):
    marker.__doc__ = "{label} integer".format(label=marker.__name__)
del marker


def answer() -> int:
    return 42
