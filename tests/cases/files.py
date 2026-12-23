# Compare sealed UTF-8 files, context cleanup, and process arguments with CPython.

#--- csv_explicit_header
import csv
csv.DictReader(['a'], ['name'])  # error: csv.DictReader requires one positional source and an implicit header

#--- csv_custom_restkey
import csv
csv.DictReader(['a'], restkey='other')  # error: csv.DictReader requires the default fieldnames, restkey and restval

#--- csv_row_mutation
import csv
next(csv.DictReader(['a','b']))['a'] = 'x'  # error: csv.DictReader rows are read-only

#--- csv_row_key
import csv
print(next(csv.DictReader(['a','b']))[1])  # error: CSV row keys must be str or None

#--- sqlite_unicode_sql
import sqlite3
db = sqlite3.connect(':memory:')
db.execute('\u00a0select 1')  # error: use ASCII SQL whitespace around statements

#--- sqlite_returning_batch
import sqlite3
db = sqlite3.connect(':memory:')
db.executemany('insert into t values (?) returning n', [(1,), (2,)])  # error: sqlite3.executemany cannot consume RETURNING rows. Use execute instead

#--- sqlite_multiple_statements
import sqlite3
db = sqlite3.connect(':memory:')
db.execute('select 1; select 2')  # error: sqlite3 permits only one trailing semicolon in SQL

#--- sqlite_dynamic_sql
import sqlite3
def run(sql: str):
    db = sqlite3.connect(':memory:')
    db.execute(sql)  # error: sqlite3 requires literal SQL with bound parameters for variable values
run('select 1')

#--- sqlite_cursor_escapes
import sqlite3
db = sqlite3.connect(':memory:')
cursor = db.execute('select 1')  # error: discard the sqlite3 cursor or immediately call execute(...).fetchone() or fetchall()

#--- sqlite_nested_parameter
import sqlite3
db = sqlite3.connect(':memory:')
db.execute('select ?', ([1],))  # error: sqlite3 parameters must be tuples of int, float, bool, str, bytes or None

#--- csv_writer_binary
import csv, io
csv.writer(io.BytesIO())  # error: csv.writer requires a text output stream

#--- csv_writer_numeric
import csv, io
csv.writer(io.StringIO()).writerow([123])  # error: expected str, got int

#--- csv_writer_option
import csv, io
csv.writer(io.StringIO(), doublequote=False)  # error: unsupported csv.writer option

#--- unchecked_memory_stream_cast
from io import BytesIO
from typing import cast
def read(objects: dict[str, object]) -> bytes:
    return cast(BytesIO, objects["stream"]).read()  # error: stream methods on an object value require an isinstance guard for io.BytesIO or io.StringIO

#--- dynamic_mode
mode = "r"
open("input.txt", mode, encoding="utf-8")  # error: open requires a literal string mode. Move open into separate branches with literal modes

#--- append_update
open("input.txt", "a+", encoding="utf-8")  # error: buffered update open has no fixed native implementation for these operands

#--- encoding
open("input.txt", "r", encoding="latin1")  # error: text open requires encoding='utf-8'. Omit the encoding or pass the literal 'utf-8'

#--- escaped_file_target
with open("input.txt", "rt") as f:
    print(f.read())
with open("input.txt", "rb") as f:  # error: expected typing.TextIO, got typing.BinaryIO
    print(f.read())
print(f.closed)

#--- unsupported_newline
open("input.txt", "r", encoding="utf-8", newline="other")  # error: expected newline=None, '' or '\n'

#--- read_size
with open("input.txt", "r", encoding="utf-8") as stream:
    stream.read(1)  # error: read: supported file methods are read(), binary read(size), readline(), text readlines([hint]), write(data), text writelines(lines), flush(), and close()

#--- readline_size
with open("input.txt", "r", encoding="utf-8") as stream:
    stream.readline(2)  # error: readline: supported file methods are read(), binary read(size), readline(), text readlines([hint]), write(data), text writelines(lines), flush(), and close()

#--- binary_readlines
open("input.txt", "rb").readlines()  # error: readlines: supported file methods are read(), binary read(size), readline(), text readlines([hint]), write(data), text writelines(lines), flush(), and close()

#--- binary_writelines
open("output.txt", "wb").writelines([b"x"])  # error: binary writelines has no fixed native implementation for these operands

#--- private_zip_index
from imre._zipimport import open_index  # error: the private zipimport directory opener is not importable
open_index("archive.zip")

#--- zipimport_code
import zipimport
zipimport.zipimporter("archive.zip").get_code("module")  # error: unknown class method

#--- gzip_text_codec
import gzip
gzip.open("input.gz", "rt", encoding="latin1")  # error: encoding must be the literal 'utf-8'

#--- gzip_text_no_encoding
import gzip
gzip.open("input.gz", "rt")  # error: text file I/O requires encoding='utf-8'

#--- gzip_dynamic_mode
import gzip
mode = "rt"
gzip.open("input.gz", mode, encoding="utf-8")  # error: open requires a path and a literal supported text or binary mode

#--- seek
with open("input.txt", "r", encoding="utf-8") as stream:
    stream.seek(0)  # error: seek: supported file methods are read(), binary read(size), readline(), text readlines([hint]), write(data), text writelines(lines), flush(), and close()

#--- text_constructor
from typing import TextIO
TextIO()  # error: a module is not callable

#--- decode_constructor
raise UnicodeDecodeError("not a valid constructor")  # error: this exception category is catch-only

#--- generic_context
with [1] as values:  # error: with requires a supported file, socket, ZIP archive, or directory context
    print(values[0])

#--- tuple_target
with open("input.txt", "r", encoding="utf-8") as (left, right):  # error: with targets must be local names
    pass

#--- io_unknown_member
from io import TextCapture  # error: unsupported sealed standard-library export io.TextCapture
TextCapture()

#--- optional_access
from typing import TextIO
stream: TextIO | None = None
stream.read()  # error: read has no fixed native implementation for these operands

#--- with_uninitialized
if False:
    with open("input.txt", "r", encoding="utf-8") as stream:
        pass
print(stream.closed)  # error: local may be uninitialized on this path
