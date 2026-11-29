"""The bench's source digest: one id for the code the 1k bench measures, the same in core and in public (UNB-307).

    python3 -I .github/scripts/source_digest.py [REV]      prints the digest of REV (default HEAD)
    python3 -I .github/scripts/source_digest.py --show [REV]
    ... | python3 -I .github/scripts/source_digest.py --listing -
        the digest from a tree's top-level listing, `path<TAB>tree id` a line, as GitHub's git/trees API gives it:
        promotion-gate.sh reads it so, for a tree the checkout may not hold

gate-bank.yml's top1k verdict is kept as `gate-1k-src-<digest>` as well as `gate-1k-<tree>`. The whole tree can't key
it across repositories: public's tree leaves out what `.github/public-tree-exclude` names and keeps files of its own,
so it never equals core's. What the bench measures is the node, the browser and the SDKs, and those folders are copied
to public byte for byte, so their git tree ids are the same on both sides (the comparison the sync pull requests make).
The digest is the sha256 of those folders' tree ids, one `path<TAB>tree` line each, in SOURCE order; a folder a commit
lacks reads `-`, so a commit without one never matches a commit with it."""
import hashlib
import subprocess
import sys

# What the bench runs: the node (its engine, learner and transport), the browser engine and both SDKs.
SOURCE = ("unbrowse-browser", "unbrowse-node", "unbrowse-sdk")
ABSENT = "-"


def digest(trees):
    """The digest of {folder: git tree id}. Pure: the same ids give the same digest wherever they were read."""
    text = "".join(f"{path}\t{trees.get(path) or ABSENT}\n" for path in SOURCE)
    return hashlib.sha256(text.encode()).hexdigest()


def trees_of(rev="HEAD", cwd=None):
    """{folder: tree id} for SOURCE at rev, read from git (a folder rev lacks is left out)."""
    out = subprocess.run(["git", "ls-tree", "-z", rev, "--", *SOURCE], cwd=cwd, capture_output=True, check=True).stdout
    found = {}
    for entry in out.decode().split("\0"):
        if not entry:
            continue
        meta, path = entry.split("\t", 1)
        mode, kind, oid = meta.split()
        if kind == "tree":
            found[path] = oid
    return found


def of(rev="HEAD", cwd=None):
    return digest(trees_of(rev, cwd))


def from_listing(text):
    """{folder: tree id} from `path<TAB>id` lines (other folders and files ignored)."""
    found = {}
    for line in text.splitlines():
        if "\t" in line:
            path, oid = line.split("\t", 1)
            if path in SOURCE:
                found[path] = oid.strip()
    return found


def main(argv):
    if argv[:1] == ["--listing"]:
        text = sys.stdin.read() if argv[1:2] in (["-"], []) else open(argv[1], encoding="utf-8").read()
        print(digest(from_listing(text)))
        return 0
    show = "--show" in argv
    args = [a for a in argv if a != "--show"]
    rev = args[0] if args else "HEAD"
    trees = trees_of(rev)
    if show:
        for path in SOURCE:
            print(f"{path}\t{trees.get(path) or ABSENT}")
    print(digest(trees))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
