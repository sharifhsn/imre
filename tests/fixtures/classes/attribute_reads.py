"""Name lookup and deletion do not require storage for new names."""


class Book:
    title: str
    author: str


def remove(book: Book, name: str) -> None:
    delattr(book, name)


def read_default(book: Book) -> str:
    print("evaluate default", book.author)
    return "unknown"


def run() -> None:
    book = Book()
    book.title = "kept"
    book.author = "name"
    kept = getattr(book, "title", read_default(book))
    print(hasattr(book, "subtitle"), getattr(book, "subtitle", read_default(book)))
    remove(book, "title")
    print(kept, hasattr(book, "title"), book.author)
    try:
        remove(book, "subtitle")
    except AttributeError as exc:
        print(str(exc))
    book.title = kept
    remove(book, "__dict__")
    print(hasattr(book, "title"), hasattr(book, "author"))
    book.title = "new title"
    print(book.title)


run()
