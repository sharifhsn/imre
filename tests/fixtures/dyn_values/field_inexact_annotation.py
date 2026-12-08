class Session:
    def __init__(self) -> None:
        self.verify: bool | str = True
        self.closed = False

    def describe(self) -> str:
        verify: object = self.verify
        if isinstance(verify, str):
            return "bundle " + verify
        if verify:
            return "verify"
        return "insecure"


session = Session()
print(session.describe())
session.verify = False
print(session.describe())
session.verify = "ca.pem"
print(session.describe(), session.verify, session.closed)
print(session.verify == "ca.pem", session.verify is True)
