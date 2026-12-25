#!/usr/bin/env python3
"""What the 50-wall sweep says: one row a site, a pass count, and the walls that held.

    python3 walls_report.py /tmp/wallsweep/*.jsonl [--md out.md] [--json out.json]

`sweep.py` writes a line a site: the wall, the first ask (the walk through it) and the second (the same route for
another value). Two counts, kept apart because they prove different things:

  reached  the first ask answered with data: the wall was got past and the site's answer came back
  past     the second ask answered with data and no browser: the route spends browserless, the bank's own notion

A site with no second ask answered `reached` only. The `why` an ask said is kept, so a wall that held says why.
"""
import json
import sys
from pathlib import Path


def rows(paths):
    out = {}
    # Later rows win: a site re-asked after a fix is its newest reading, not whichever file sorts first.
    for path in sorted(paths, key=lambda p: Path(p).stat().st_mtime):
        for line in Path(path).read_text().splitlines():
            if line.strip():
                row = json.loads(line)
                out[row["site"]] = row
    return out


def main(argv):
    md = json_out = None
    paths = []
    it = iter(argv)
    for arg in it:
        if arg == "--md":
            md = Path(next(it))
        elif arg == "--json":
            json_out = Path(next(it))
        else:
            paths.append(arg)
    found = rows(paths)
    table = []
    for site, row in sorted(found.items()):
        first, second = row["first"], row.get("second") or {}
        reached = bool(first.get("ok"))
        table.append({
            "site": site, "wall": row["wall"], "reached": reached, "past": bool(row.get("past")),
            "first_how": first.get("how"), "first_browser": first.get("browser"), "first_ms": first.get("ms"),
            "second_browser": second.get("browser"), "second_ms": second.get("ms"),
            "route": first.get("route") or second.get("route"), "why": first.get("why") or second.get("why") or "",
            "sample": first.get("sample") or second.get("sample") or "", "seconds": row.get("seconds"),
        })
    counts = {"sites": len(table), "reached": sum(r["reached"] for r in table), "past": sum(r["past"] for r in table)}
    lines = [
        f"**50 walls: {counts['reached']} reached, {counts['past']} past browserless, of {counts['sites']} asked.**", "",
        "| site | wall | first ask | second ask | reached | browserless | s |",
        "|---|---|---|---|---|---|---|",
    ]
    for r in sorted(table, key=lambda r: (not r["reached"], not r["past"], r["site"])):
        one = "—"
        if r["first_how"]:
            one = f"{r['first_how']} {'browser' if r['first_browser'] else 'plain'}"
            one += f" {r['first_ms']}ms" if r["first_ms"] else ""
        two = "—"
        if r["second_browser"] is not None:
            two = ("browser" if r["second_browser"] else "plain") + (f" {r['second_ms']}ms" if r["second_ms"] else "")
        lines.append(f"| {r['site']} | {r['wall']} | {one} | {two} | {'yes' if r['reached'] else 'no'} | {'yes' if r['past'] else 'no'} | {r['seconds'] or ''} |")
    text = "\n".join(lines) + "\n"
    if md:
        md.write_text(text)
    if json_out:
        json_out.write_text(json.dumps({"counts": counts, "sites": table}, indent=1, ensure_ascii=False))
    print(text)
    return 0 if counts["sites"] == 50 else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
