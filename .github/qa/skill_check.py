#!/usr/bin/env python3
"""The skills this repository ships (skills/*/SKILL.md), checked without a model (UNB-235).

A skill is read by an agent that will act on every word of it, so what it names must exist:
- its frontmatter parses as YAML (a plain value holding ': ' makes installers skip the skill), has the folder's `name` and a `description` an agent can choose it by (the description is what makes
  it trigger: 50 to 1024 characters);
- every file it links or names (`[x](references/a.md)`, `scripts/unbrowse-verify`) is there;
- every node tool it names (`unbrowse_do`, ...) is one the node lists now (`--tools`, the tools.json mcp_check.py
  writes from a running node). A renamed or removed tool leaves the skill teaching a call that fails.

    python3 .github/qa/skill_check.py [--skills skills] [--tools <out>/tools.json] --out <folder>

Writes <folder>/skill-check.json and skill-check.md. Exits 1 on any problem.
"""
import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LINK = re.compile(r"\]\(([^)\s#]+)(?:#[^)]*)?\)")
NAMED_FILE = re.compile(r"`((?:scripts|references|assets)/[A-Za-z0-9_./-]+)`")
TOOL = re.compile(r"\bunbrowse_[a-z]+(?:_[a-z]+)*\b")


def frontmatter(text):
    if not text.startswith("---\n"):
        return {}
    body = text[4:]
    end = re.search(r"(?m)^---[ \t]*$", body)
    if end is None:
        return {}
    head = body[:end.start()]
    out = {}
    for line in head.splitlines():
        if ":" in line and not line.startswith(" "):
            key, value = line.split(":", 1)
            out[key.strip()] = value.strip().strip('"')
    return out


def unparseable_values(text):
    """Frontmatter keys whose value a YAML parser refuses: a plain (unquoted) value may not hold ": " or " #", nor
    start with an indicator. Installers parse the frontmatter as YAML and skip the skill on that error (`npx skills
    add` did, for skills/unbrowse, 9 Dec 2026), so quote such a value."""
    if not text.startswith("---\n"):
        return []
    head = text[4 : text.find("\n---", 4)]
    bad = []
    for line in head.splitlines():
        if ":" not in line or line.startswith((" ", "#")):
            continue
        key, value = line.split(":", 1)
        value = value.strip()
        if not value or value[0] in "\"'|>[{":
            continue
        if ": " in value or " #" in value or value.endswith(":") or value[0] in "-?:,]}&*!%@`":
            bad.append(key.strip())
    return bad


def check(skill_dir, tools):
    text = (skill_dir / "SKILL.md").read_text()
    meta = frontmatter(text)
    problems = []
    if meta.get("name") != skill_dir.name:
        problems.append(f"frontmatter name is {meta.get('name')!r}, the folder {skill_dir.name!r}")
    for key in unparseable_values(text):
        problems.append(f"frontmatter {key} is plain YAML holding ': ' or ' #', so installers skip the skill: quote it")
    description = meta.get("description", "")
    if not 50 <= len(description) <= 1024:
        problems.append(f"description is {len(description)} characters: 50 to 1024 lets an agent choose by it")
    for target in sorted(set(LINK.findall(text)) | set(NAMED_FILE.findall(text))):
        if re.match(r"^[a-z]+:", target):
            continue
        # A skill ships as its folder alone (the plugins install a copy of it), so a file it names outside
        # that folder isn't there for the agent who installs it, however well it resolves in this repository.
        named = (skill_dir / target).resolve()
        folder = skill_dir.resolve()
        if named != folder and folder not in named.parents:
            problems.append(f"names {target}, which is outside the skill folder")
        elif not named.exists():
            problems.append(f"names {target}, which isn't there")
    named = sorted(set(TOOL.findall(text)))
    if tools is not None:
        for tool in named:
            if tool not in tools:
                problems.append(f"names {tool}, which the node doesn't list")
    return {"skill": skill_dir.name, "pass": not problems, "problems": problems, "tools_named": named}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--skills", type=Path, default=ROOT / "skills")
    parser.add_argument("--tools", type=Path, help="tools.json from mcp_check.py; without it tool names aren't checked")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args(argv)
    # A tools file named but not there is not the same as none named: the caller asked for the tool names to be
    # checked against a running node, and a missing file (the MCP check never wrote it) must fail, not pass unchecked.
    tools_missing = args.tools is not None and not args.tools.exists()
    tools = {t["name"] for t in json.loads(args.tools.read_text())} if args.tools and not tools_missing else None
    results = [check(d, tools) for d in sorted(p.parent for p in args.skills.glob("*/SKILL.md"))]
    result = {"pass": not tools_missing and bool(results) and all(r["pass"] for r in results), "tools_checked": tools is not None, "skills": results}
    lines = [f"**Skill check: {'pass' if result['pass'] else 'fail'}.** {sum(r['pass'] for r in results)} of {len(results)} skills sound"
             + (f" (tool names not checked: {args.tools} isn't there)" if tools_missing else "" if tools is not None else " (tool names not checked: no tools.json)") + ".", "", "| Skill | Result | Node tools it names |", "| --- | --- | --- |"]  # fmt: skip
    for r in results:
        lines.append(f"| {r['skill']} | {'pass' if r['pass'] else '**fail**: ' + '; '.join(r['problems'])} | {', '.join(r['tools_named']) or 'none'} |")
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / "skill-check.json").write_text(json.dumps(result, indent=2) + "\n")
    (args.out / "skill-check.md").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))
    return 0 if result["pass"] else 1


if __name__ == "__main__":
    sys.exit(main())
