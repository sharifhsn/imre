print()
empty: set[str] = set()
print(empty)
empty.add("only")
print(empty)

s = "π🍋λ🍋"
print(s.index("🍋"), s.index("🍋", -2))
print(s.index("", len(s)), s.index("", None))
for needle, start in [("missing", 0), ("", 1 << 100), ("λ", 3)]:
    try:
        print(s.index(needle, start))
    except ValueError as e:
        print(e)
