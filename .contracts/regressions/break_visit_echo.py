#!/usr/bin/env python3
"""On a qualify scratch, restore the old issuance check so an echoed value counts as issued.

The contract harness runs this in a copy of the tree. It refuses the main checkout.
"""
import pathlib
import subprocess
import sys

root = pathlib.Path(__file__).resolve().parents[2]
res = subprocess.run(
    ["git", "-C", str(root), "rev-parse", "--git-common-dir"],
    capture_output=True,
    text=True,
)
if res.returncode == 0:
    main = (root / res.stdout.strip()).resolve().parent
    if root == main:
        sys.exit("refusing to break the main checkout")
path = root / "unbrowse-node/crates/learn/src/graph.rs"
text = path.read_text()
old = """fn issued_this_visit(trace: &Trace, value: &str) -> bool {
    handed_before_a_later_send(trace, value, immutable_public_script)
}"""
new = """fn issued_this_visit(trace: &Trace, value: &str) -> bool {
    value.chars().count() >= MIN_ISSUED && trace.exchanges.iter().any(|e| {
        e.response_body.as_deref().is_some_and(|b| b.contains(value)) && !immutable_public_script(e)
    })
}"""
if old not in text:
    sys.exit("control needle missing")
path.write_text(text.replace(old, new, 1))
print("broke issued_this_visit into an any-response check")
