"""SQL values keep their storage classes and transactions belong to the connection."""

import sqlite3 as sql
from sqlite3 import DatabaseError, ProgrammingError, connect


def update(db: sql.Connection, name: str) -> None:
    db.execute("create table t (name text unique, n integer)")
    db.executemany("insert into t values (?, ?)", [(name, 3), ("two", 7)])
    db.commit()
    db.execute("update t set n = n + ?", (5,))
    print(db.execute("select sum(n) from t;").fetchone())
    db.rollback()
    rows = db.execute("select name, n from t order by n").fetchall()
    print(rows)
    for row in rows:
        value = row[1]
        if isinstance(value, int):
            print(value + 1)
    try:
        db.execute("insert into t values (?, ?)", (name, 99))
    except sql.IntegrityError:
        print("duplicate")


db = connect(database=":memory:")
update(db, "水")
mixed = db.execute("select ?, ?, ?, ?, ?, ?", ("a\0b", b"a\x00\xff", None, True, 2.5, 2**62)).fetchone()
print(mixed)
if mixed is not None:
    print(mixed[0])
    print(mixed[2])
    number = mixed[4]
    if isinstance(number, float):
        print(number * 2)
print(db.execute("select 1 where 0").fetchall())
print(db.execute("select 1 where 0").fetchone())
try:
    db.execute("select ?", (2**63,))
except OverflowError:
    print("overflow")
try:
    db.execute("select ?")
except DatabaseError:
    print("arity")
try:
    db.execute("select * from missing")
except sql.Error:
    print("missing")
alias = db
db.close()
try:
    alias.execute("select 1")
except ProgrammingError:
    print("closed")
print(mixed)
