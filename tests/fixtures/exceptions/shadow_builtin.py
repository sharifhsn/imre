class Tagged(Exception):
    pass


class ValueError(Tagged):
    pass


class Detail(ValueError):
    pass


try:
    print(int("wrong"))
except ValueError:
    print("misrouted")
except Exception as exc:
    print("builtin", str(exc))
