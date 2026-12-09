class version_info:
    def __init__(self, major: int, minor: int) -> None:
        self.major = major
        self.minor = minor

    @property
    def text(self) -> str:
        return f"{self.major}.{self.minor}"


__version_info__ = version_info(3, 3)
__version__ = __version_info__.text
print("vpkg before child", __version__)
from .tools import helper
