"""sync-skills.py: what counts as a section of the root skill when a platform copy is cut from it."""
import importlib.util
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location("sync_skills", ROOT / "integrations" / "sync-skills.py")
sync_skills = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sync_skills)

SOURCE = """---
name: unbrowse
description: a skill
---
Intro, with an example of a section heading:

```md
## CLI
example only, not a section
```

## Connect (once)

the root way in

## CLI

shell stuff

## Rest

keep me
"""


class SyncSkills(unittest.TestCase):
    def test_a_heading_in_a_code_fence_is_example_text_not_a_section_to_drop(self):
        copy = sync_skills.copy_for(SOURCE, "", "## Connect (once)\n\nthe platform way in\n", ("## CLI",))
        self.assertIn("## CLI\nexample only, not a section", copy)
        self.assertNotIn("shell stuff", copy)
        self.assertIn("the platform way in", copy)
        self.assertIn("## Rest", copy)

    def test_an_argument_that_is_not_check_is_refused_not_read_as_write(self):
        # A mistyped --chek must not rewrite the copies and exit green:
        # the check that was asked for would never name the stale copy.
        for argv in (["--chek"], ["--check", "extra"], ["write"]):
            with self.assertRaises(SystemExit, msg=argv):
                sync_skills.main(argv)


if __name__ == "__main__":
    unittest.main()
