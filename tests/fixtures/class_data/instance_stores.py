"""Stores to class data through an instance, outside the class's methods, including string class data."""


class P:
    scheme = "x"
    seen = 0


class Q(P):
    scheme = "http"


class R(P):
    pass


class Annotated:
    label: str = "plain"
    count: int = 1

    def rename(self, label: str) -> None:
        self.label = label


def rebind(target: P, scheme: str) -> None:
    target.scheme = scheme


def main() -> None:
    b = Q()
    P.seen = P.seen + 2
    b.scheme = "https"
    print(b.scheme, Q.scheme, P.seen, b.seen)
    r = R()
    r.scheme = "ftp"
    print(r.scheme, R.scheme, P.scheme, r.seen)
    p = P()
    print(p.scheme, p.seen)
    rebind(p, "ws")
    print(p.scheme, P.scheme, Q().scheme)
    P.scheme = "y"
    print(p.scheme, R().scheme, r.scheme, Q.scheme)
    a = Annotated()
    other = Annotated()
    a.label = "set"
    other.rename("renamed")
    print(a.label, other.label, Annotated.label, Annotated().label)
    a.count += 4
    print(a.count, other.count, Annotated.count)
    other.count += 2
    p.scheme += "!"
    r.scheme += "?"
    print(other.count, p.scheme, r.scheme, P.scheme, R().scheme)


main()
b = P()
b.scheme = "module"
print(b.scheme, P.scheme)
