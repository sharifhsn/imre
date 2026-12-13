import urllib.parse
from urllib.parse import parse_qs

print(urllib.parse.parse_qs("a=1&a=2")["a"])


def observed(arg: str) -> str:
    print(arg)
    return arg


def main() -> None:
    result = parse_qs("a=1&b=rain+or+shine&%61=2&blank=&a=3&a=4&a=5&=x")
    print(result)
    result["a"].append("six")
    print(result["a"], result["b"])
    try:
        print(result["missing"])
    except KeyError:
        print("missing" in result)
    print(parse_qs("a=;;b;;a=3", keep_blank_values=True, separator=";;"))
    print(parse_qs(b"x=%FF&x=+&y=abc"))
    print(parse_qs(errors=observed("replace"), qs=observed("x=%FF&x=1")))
    print(parse_qs(""))
    print(parse_qs(None))
    try:
        print(parse_qs("a=1&b", strict_parsing=True))
    except ValueError as error:
        print(str(error))
    try:
        print(parse_qs("a=1&a=2", max_num_fields=1))
    except ValueError as error:
        print(str(error))


main()
