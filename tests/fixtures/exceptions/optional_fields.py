class Note(ValueError):
    line: int | None = None
    column: None | int = None
    detail: str | None = None
    hint: str | None = None

    def __init__(
        self,
        message: str,
        line: int | None = None,
        column: int | None = None,
        detail: str | None = None,
        hint: str | None = None,
    ) -> None:
        super().__init__(message, line, column, detail, hint)
        self.line = line
        self.column = column
        self.detail = detail
        self.hint = hint

    def __str__(self) -> str:
        return str(self.args[0])


def report(problem: Note) -> None:
    try:
        raise problem
    except Note as caught:
        print(caught is problem)
        print(str(caught), repr(caught.args))
        print(caught.line, caught.column, caught.detail, caught.hint)
        caught.detail = "updated"
        print(caught.detail, repr(caught.args[3]))


def exercise() -> None:
    print(Note.line is None, Note.detail is None)
    report(Note("missing"))
    report(Note("☃", 5, column=0, detail="", hint="here"))
    print(Note.column is None, Note.hint is None)


exercise()
