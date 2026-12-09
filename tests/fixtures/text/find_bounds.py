"""str.find with a start and an end bound: negative and None bounds, bounds past
the end, an empty needle, and non-ASCII text, as CPython counts them."""


def find(s: str, sub: str, start: int, end: int) -> int:
    return s.find(sub, start, end)


def find_open(s: str, sub: str, start: int | None, end: int | None) -> int:
    return s.find(sub, start, end)


print(find("abcabc", "c", 3, 6), find("abcabc", "c", 0, 2), find("abc", "a", 1, 3))
print(find("abcabc", "bc", -3, -1), find("abcabc", "bc", -3, 6), find("abcdef", "e", -2, 3))
print(find("abc", "", 3, 3), find("abc", "", 4, 9), find("abc", "", 2, 1), find("abc", "c", 0, 99))
print(find("héllo wörld", "ö", 2, 9), find("héllo wörld", "ö", 2, 8), find("日本語日本", "本", 2, 5))
print(find_open("abcabc", "a", None, 3), find_open("abcabc", "a", 1, None), find_open("abc", "b", None, None))
text = "x" * 40 + "needle" + "y" * 40
print(text.find("needle", 10, 46), text.find("needle", 10, 45), text.find("needle", 41))
