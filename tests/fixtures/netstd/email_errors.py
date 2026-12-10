"""email.errors: the defect and error classes http.client reports."""
import email.errors

defects: list[email.errors.MessageDefect] = []
defects.append(email.errors.StartBoundaryNotFoundDefect())
defects.append(email.errors.InvalidHeaderDefect("Missing header name."))
defects.append(email.errors.NonPrintableDefect("\x01"))
defects.append(email.errors.MalformedHeaderDefect())
for defect in defects:
    print(repr(defect), str(defect), defect.line is None, isinstance(defect, email.errors.HeaderDefect))
kept = [d for d in defects if not isinstance(d, (email.errors.StartBoundaryNotFoundDefect, email.errors.MultipartInvariantViolationDefect))]
print(len(kept))
try:
    raise email.errors.MultipartConversionError("no")
except TypeError as error:
    print("caught", error)
try:
    raise email.errors.InvalidDateDefect("bad date")
except ValueError as error:
    print("caught", error)
