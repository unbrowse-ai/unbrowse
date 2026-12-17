"""Behaviour coverage: which lines of the node's serving path the behaviour tests run, and nothing else's.

  behaviour_coverage.py --config .github/behaviour.json --lcov behaviour.lcov [--log behaviour.log] [--diff pr.diff]
                        [--root .] [--out behaviour.json] [--md behaviour.md]

Line coverage of the whole test suite says a line ran under some test. It does not say any test checked what an agent
gets back once that line ran: on 17 Nov 2026 #574 changed how a route's second value is served, every changed line was
covered by unit tests, and on 18 Nov the nightly Bank saw nasa.gov, pexels.com, mayoclinic.org and accuweather.com walk
the site again for their second value and keep a new route. So this measures the behaviour suite alone: the tests that
ask the node through the agent's own door (`do_goal`, as `unbrowse_do` does) against a site and assert the reply.

The config names the suite (`tests`, cargo test names, run with --exact) and the serving path (`paths`, globs from the
repository root). The job runs only those tests under llvm-cov and gives this script their lcov. It refuses:
  - a run where no line of the serving path ran, or no report reached it: UNMEASURED is a finding, never a pass;
  - a listed test the log does not show passing (with --log): a test that stopped running is a hole, not a pass;
  - a pull request whose added or changed lines on the serving path are under `changed_floor` percent run by the
    behaviour suite (with --diff), naming each file and line: a change to how an agent is answered comes with a test
    that asks as an agent does.
Lines of a file's in-file unit tests (the `#[cfg(test)]` `mod` ranges themselves) are left out:
production code after a test module is still the serving path. Whole-file numbers are reported, never refused.

Standard library only, as promotion_gate.py is.
"""
import argparse
import fnmatch
import glob
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from promotion_gate import parse_diff, _read_lines, _ranges  # noqa: E402

TEST_MODULE = re.compile(r"^\s*#\[cfg\(test\)\]\s*$")
MOD_LINE = re.compile(r"^\s*(pub(\([^)]*\))?\s+)?mod\s+\w+")
RAW_STRING = re.compile(r'(?<!\w)[bc]?r(#*)"')


def _module_end(text, at):
    """Offset just past a `mod` declaration starting at `at`: past its `;`, or past the brace that
    closes its body. Comments, strings, raw strings and char literals are skipped, so a brace
    inside one of those does not open or close the module."""
    i, depth, seen_brace = at, 0, False
    while i < len(text):
        pair = text[i:i + 2]
        if pair == "//":
            end = text.find(chr(10), i)
            i = len(text) if end < 0 else end
            continue
        if pair == "/*":
            depth_comment, i = 1, i + 2
            while i < len(text) and depth_comment:
                if text[i:i + 2] == "/*":
                    depth_comment, i = depth_comment + 1, i + 2
                elif text[i:i + 2] == "*/":
                    depth_comment, i = depth_comment - 1, i + 2
                else:
                    i += 1
            continue
        raw = RAW_STRING.match(text, i)
        if raw:
            close = '"' + raw.group(1)
            end = text.find(close, raw.end())
            i = len(text) if end < 0 else end + len(close)
            continue
        if text[i] == '"' or pair == 'b"':
            i += 2 if pair == 'b"' else 1
            while i < len(text):
                if text[i] == chr(92):
                    i += 2
                elif text[i] == '"':
                    i += 1
                    break
                else:
                    i += 1
            continue
        if text[i] == "'" or pair == "b'":
            j = i + (2 if pair == "b'" else 1)
            if j < len(text):
                j += 2 if text[j] == chr(92) else 1
            if j < len(text) and text[j] == "'":
                i = j + 1
                continue
        if text[i] == ";" and not seen_brace:
            return i + 1
        if text[i] == "{":
            depth, seen_brace = depth + 1, True
        elif text[i] == "}":
            depth -= 1
            if seen_brace and depth == 0:
                return i + 1
        i += 1
    return len(text)


def test_module_ranges(text):
    """(first, last) line of each in-file `#[cfg(test)]` module, 1-based and inclusive. Only the
    module itself is a test: production code after it is still the serving path, so a file whose
    tests sit in the middle keeps the lines below them."""
    # LCOV numbers source lines by LF. Unicode separators in a Rust string are data.
    lines = text.split("\n")
    offsets, at = [], 0
    for line in lines:
        offsets.append(at)
        at += len(line) + 1
    ranges = []
    for i, line in enumerate(lines):
        if not TEST_MODULE.match(line):
            continue
        j = i + 1
        while j < len(lines) and (not lines[j].strip() or lines[j].lstrip().startswith("#[")):
            j += 1
        if j < len(lines) and MOD_LINE.match(lines[j]):
            end = _module_end(text, offsets[j])
            ranges.append((i + 1, text.count(chr(10), 0, end) + 1))
    return ranges


def relative(name, root):
    name = name.replace("\\", "/")
    root = os.path.abspath(root).replace("\\", "/").rstrip("/") + "/"
    if name.startswith(root):
        return name[len(root):]
    # A path from a CI runner's checkout: keep it from the repository's own top folder on.
    m = re.search(r"/(unbrowse-node/.*)$", name)
    return m.group(1) if m else name.lstrip("./")


def on_path(rel, paths):
    return any(fnmatch.fnmatch(rel, p) for p in paths)


def read_lcov(path, root, paths):
    """{file: {line: ran}} for the serving path's files in one lcov report, in-file test modules left out."""
    out = {}
    for name, hits in _read_lines("lcov", path):
        rel = relative(name, root)
        if not on_path(rel, paths):
            continue
        mine = out.setdefault(rel, {})
        for n, ran in hits.items():
            mine[n] = mine.get(n, False) or ran
    for rel, hits in out.items():
        src = os.path.join(root, rel)
        ranges = test_module_ranges(open(src).read()) if os.path.exists(src) else None
        if ranges:
            for n in [n for n in hits if any(start <= n <= end for start, end in ranges)]:
                del hits[n]
    return out


def passed_tests(log_text):
    return set(re.findall(r"^test (\S+) \.\.\. ok$", log_text, re.M))


def judge(config, hits, root, log_text=None, changed=None):
    """(problems, report): report holds the per-file numbers and, with a diff, the changed lines' numbers."""
    problems, paths, floor = [], config["paths"], float(config.get("changed_floor", 0))
    files = {}
    for pattern in paths:
        if not glob.glob(os.path.join(root, pattern)):
            problems.append(f"the serving path names {pattern}, which no file matches: the config is out of date")
    for rel, lines in sorted(hits.items()):
        total, covered = len(lines), sum(1 for ran in lines.values() if ran)
        files[rel] = {"covered": covered, "total": total}
    covered = sum(f["covered"] for f in files.values())
    total = sum(f["total"] for f in files.values())
    if not total or not covered:
        problems.append(f"UNMEASURED: {covered} of {total} serving-path lines ran under the behaviour suite")
    if log_text is not None:
        ran = passed_tests(log_text)
        for name in config["tests"]:
            if name not in ran:
                problems.append(f"the behaviour test {name} did not pass in this run (failed, renamed or gone)")
    report = {"covered": covered, "total": total, "files": files, "changed": None, "floor": floor}
    if changed is not None:
        new = {"covered": 0, "total": 0, "files": {}}
        for rel, numbers in sorted(changed.items()):
            if not on_path(rel, paths):
                continue
            # A serving-path file the report never mentions was not run by the suite at all, so every
            # line the change adds to it counts as not run; leaving it out would shrink both sides of
            # the floor and let the change through unmeasured.
            ran = hits.get(rel)
            counted = sorted(numbers) if ran is None else sorted(n for n in numbers if n in ran)
            if not counted:
                continue
            missed = counted if ran is None else [n for n in counted if not ran[n]]
            new["files"][rel] = {"covered": len(counted) - len(missed), "total": len(counted), "missed": missed}
            new["covered"] += len(counted) - len(missed)
            new["total"] += len(counted)
        report["changed"] = new
        if new["total"] and 100.0 * new["covered"] / new["total"] < floor:
            where = "; ".join(f"{rel}: {_ranges(f['missed'])}" for rel, f in new["files"].items() if f["missed"])
            problems.append(f"{new['covered']} of {new['total']} serving-path lines this change adds or changes ran under "
                            f"the behaviour suite, under {floor:g}%: not run by any behaviour test: {where}")
    return problems, report


def pct(c, t):
    return f"{100.0 * c / t:.2f}%" if t else "UNMEASURED"


def markdown(report, problems):
    rows = ["| Serving-path file | Lines the behaviour suite ran | |", "|---|---|---|"]
    for rel, f in report["files"].items():
        rows.append(f"| `{rel}` | {f['covered']} / {f['total']} | {pct(f['covered'], f['total'])} |")
    rows.append(f"| **all** | **{report['covered']} / {report['total']}** | **{pct(report['covered'], report['total'])}** |")
    ch = report["changed"]
    if ch is not None:
        rows += ["", f"Lines this change adds or changes on the serving path, run by the behaviour suite: "
                     f"{ch['covered']} / {ch['total']} ({pct(ch['covered'], ch['total'])}; floor {report['floor']:g}%)."]
    rows += [""] + [f"REFUSE {p}" for p in problems]
    rows.append(f"BEHAVIOUR_REFUSED: {len(problems)} rule(s) unmet" if problems else "BEHAVIOUR_OK")
    return "\n".join(rows)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--config", required=True)
    ap.add_argument("--lcov", required=True)
    ap.add_argument("--log")
    ap.add_argument("--diff")
    ap.add_argument("--root", default=".")
    ap.add_argument("--out")
    ap.add_argument("--md")
    a = ap.parse_args(argv)
    config = json.load(open(a.config))
    hits = read_lcov(a.lcov, a.root, config["paths"]) if os.path.exists(a.lcov) else {}
    log_text = open(a.log).read() if a.log and os.path.exists(a.log) else (None if not a.log else "")
    changed = parse_diff(open(a.diff).read()) if a.diff and os.path.exists(a.diff) else None
    problems, report = judge(config, hits, a.root, log_text, changed)
    md = markdown(report, problems)
    print(md)
    if a.md:
        open(a.md, "w").write(md + "\n")
    if a.out:
        json.dump({**report, "problems": problems}, open(a.out, "w"), indent=1, sort_keys=True)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
