"""Aggregate the configured CSV columns and save the totals to SQLite."""

import csv
import os
import sqlite3
import tomllib


def main() -> None:
    with open("schema.toml", "rb") as source:
        fields: dict[str, str] = tomllib.load(source)["columns"]
    region_column = fields["region"]
    units_column = fields["units"]
    totals: dict[str, int] = {}
    with open("sales.csv", newline="") as data:
        for row in csv.DictReader(data):
            region = row[region_column]
            units = row[units_column]
            if region is not None and units is not None:
                totals[region] = totals.get(region, 0) + int(units)

    db = sqlite3.connect("sales.db")
    db.execute("create table sales (region text, units integer)")
    db.executemany("insert into sales values (?, ?)", list(totals.items()))
    db.commit()
    db.execute("/* pending */ delete from sales")
    db.close()
    db = sqlite3.connect("sales.db")
    print(db.execute("select count(*), sum(units) from sales").fetchone())
    db.close()

    os.unlink("sales.db")


with open("schema.toml", "w") as schema:
    schema.write('[columns]\nregion="state"\nunits="sold"\n')
with open("sales.csv", "w") as source:
    source.write('state,sold\n"north,east",12\nsouth,7\n"north,east",4\nunknown\n')
main()
