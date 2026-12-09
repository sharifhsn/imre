class Version:
    def __init__(self, major: int, minor: int) -> None:
        self.major = major
        self.minor = minor

    def __repr__(self) -> str:
        return f"{self.major}.{self.minor}"

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Version):
            return NotImplemented
        return self.major == other.major and self.minor == other.minor

    def __lt__(self, other: "Version") -> bool:
        return (self.major, self.minor) < (other.major, other.minor)

    def __gt__(self, other: "Version") -> bool:
        return (self.major, self.minor) > (other.major, other.minor)


def main() -> None:
    versions = [Version(1, 10), Version(1, 2), Version(0, 9), Version(2, 0), Version(1, 2)]
    print(sorted(versions))
    print(sorted(versions, reverse=True))
    print(versions)
    versions.sort()
    print(versions)
    low = Version(0, 1)
    high = Version(3, 0)
    print(f"{min(versions)} {max(versions)}")
    print(f"{min(low, high)} {max(low, high)} {max(high, low)}")
    print(min(low, high) is low, max(low, high) is high)


main()
