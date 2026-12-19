"""skill_check.py passes a sound skill and fails each fault it is there to catch."""
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from skill_check import main  # noqa: E402

GOOD = "---\nname: s\ndescription: Use websites through the node; say what you want with unbrowse_do and a url.\n---\n\nSee [the map](references/map.md) and `scripts/run`. Call unbrowse_do.\n"


class SkillCheckTest(unittest.TestCase):
    def run_on(self, text, tools=("unbrowse_do",)):
        tmp = Path(tempfile.mkdtemp())
        skill = tmp / "skills/s"
        (skill / "references").mkdir(parents=True)
        (skill / "scripts").mkdir()
        (skill / "references/map.md").write_text("")
        (tmp / "skills/outside.md").write_text("")
        (skill / "scripts/run").write_text("")
        (skill / "SKILL.md").write_text(text)
        (tmp / "tools.json").write_text(json.dumps([{"name": t} for t in tools]))
        return main(["--skills", str(tmp / "skills"), "--tools", str(tmp / "tools.json"), "--out", str(tmp / "out")])

    def test_a_sound_skill_passes(self):
        self.assertEqual(self.run_on(GOOD), 0)

    def test_a_tools_file_named_but_not_there_fails_instead_of_skipping_the_tool_check(self):
        tmp = Path(tempfile.mkdtemp())
        skill = tmp / "skills/s"
        (skill / "references").mkdir(parents=True)
        (skill / "scripts").mkdir()
        (skill / "references/map.md").write_text("")
        (skill / "scripts/run").write_text("")
        (skill / "SKILL.md").write_text(GOOD)
        self.assertEqual(main(["--skills", str(tmp / "skills"), "--tools", str(tmp / "gone.json"), "--out", str(tmp / "out")]), 1)

    def test_a_tool_the_node_no_longer_lists_fails(self):
        self.assertEqual(self.run_on(GOOD, tools=("unbrowse_walk",)), 1)

    def test_a_frontmatter_with_no_closing_line_fails(self):
        self.assertEqual(self.run_on(GOOD.replace("\n---\n\nSee", "\n\nSee")), 1)

    def test_only_a_delimiter_line_closes_the_frontmatter(self):
        for line in ("---draft", "----", "---: value"):
            with self.subTest(line=line):
                self.assertEqual(self.run_on(GOOD.replace("\n---\n", f"\n{line}\n")), 1)
        self.assertEqual(self.run_on(GOOD.replace("\n---\n", "\n---  \n")), 0)

    def test_a_missing_file_fails(self):
        self.assertEqual(self.run_on(GOOD.replace("references/map.md", "references/gone.md")), 1)

    def test_a_file_outside_the_skill_folder_fails(self):
        # The skill ships as its folder alone: a link that resolves in this repository but leaves the folder
        # names a file the installing agent never gets, so it fails like a missing one.
        self.assertEqual(self.run_on(GOOD.replace("[the map](references/map.md)", "[the map](../outside.md)")), 1)

    def test_a_name_unlike_the_folder_fails(self):
        self.assertEqual(self.run_on(GOOD.replace("name: s", "name: other")), 1)

    def test_a_description_too_short_to_choose_by_fails(self):
        self.assertEqual(self.run_on(GOOD.replace("Use websites through the node; say what you want with unbrowse_do and a url.", "Web.")), 1)

    def test_a_plain_description_yaml_rejects_fails(self):
        # skills/unbrowse/SKILL.md, 9 Dec 2026: `npx skills add unbrowse-ai/unbrowse` skipped the skill with "Nested
        # mappings are not allowed in compact mappings": a plain YAML value may not hold ": ".
        bad = GOOD.replace("say what you want with", "say what you want: with")
        self.assertEqual(self.run_on(bad), 1)

    def test_a_quoted_description_with_a_colon_passes(self):
        good = GOOD.replace("description: Use websites through the node; say what you want with unbrowse_do and a url.",
                            'description: "Use websites through the node: say what you want with unbrowse_do and a url."')
        self.assertEqual(self.run_on(good), 0)


if __name__ == "__main__":
    unittest.main()
