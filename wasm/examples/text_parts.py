"""Optional runtime parts on WebAssembly: each use below links its part."""

import unicodedata


def main() -> None:
    text = "café Ångström"
    print(text.encode("ascii", "namereplace"))
    print("日本語".encode("shift_jis"))
    print("繁體".encode("big5"))
    decomposed = unicodedata.normalize("NFD", text)
    print(len(text), len(decomposed), unicodedata.normalize("NFC", decomposed) == text)
    print("bücher.example".encode("idna"))


main()
