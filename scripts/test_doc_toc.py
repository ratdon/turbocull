"""Tests for doc_toc.py: python -m unittest scripts/test_doc_toc.py"""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from doc_toc import END, START, slug, with_toc  # noqa: E402


class SlugTests(unittest.TestCase):
    def test_github_anchor_rules(self):
        seen = {}
        self.assertEqual(slug("Current status (2026-10-26)", seen), "current-status-2026-10-26")
        self.assertEqual(slug("13.5 Rotate `Rot90` & more", seen), "135-rotate-rot90--more")
        self.assertEqual(slug("Read [design](docs/design-doc.md)", seen), "read-design")
        self.assertEqual(slug("snake_case **bold**", seen), "snake_case-bold")

    def test_repeated_headings_are_numbered(self):
        seen = {}
        self.assertEqual([slug("Notes", seen) for _ in range(3)], ["notes", "notes-1", "notes-2"])


class TocTests(unittest.TestCase):
    TEXT = "# Title\n\nIntro.\n\n## One\n\n```\n## not a heading\n```\n\n### Two\n\n## One\n"

    def test_list_goes_after_the_title_in_a_details_block_and_skips_code(self):
        result = with_toc(self.TEXT)
        self.assertTrue(result.startswith("# Title\n\n" + START + "\n<details>\n"))
        self.assertIn(
            "- [One](#one)\n  - [Two](#two)\n- [One](#one-1)\n\n</details>\n" + END + "\n\nIntro.",
            result,
        )
        self.assertNotIn("not-a-heading", result)

    def test_rebuilding_is_stable(self):
        once = with_toc(self.TEXT)
        self.assertEqual(with_toc(once), once)

    def test_heading_badge_is_not_part_of_the_label_or_anchor(self):
        heading = "## Downloads&nbsp;[![Latest release](badge.svg)](https://example.com/latest)"
        result = with_toc(f"# Title\n\n{heading}\n\n## Installation\n")
        self.assertIn("- [Downloads](#downloads)\n", result)
        self.assertIn(f"\n{heading}\n", result)

    def test_an_old_toc_block_is_replaced(self):
        old = "# Title\n\nIntro.\n\n<!-- toc -->\n**Contents**\n\n- [One](#one)\n<!-- /toc -->\n\n"
        result = with_toc(old + self.TEXT.split("Intro.\n\n", 1)[1])
        self.assertNotIn("<!-- toc -->", result)
        self.assertEqual(result, with_toc(self.TEXT))

    def test_a_document_without_a_title_gets_the_list_at_the_top(self):
        self.assertTrue(with_toc("## A\n\n## B\n").startswith(START))

    def test_a_document_with_fewer_than_two_sections_is_unchanged(self):
        self.assertEqual(with_toc("# Title\n\nText.\n"), "# Title\n\nText.\n")
        self.assertEqual(with_toc("# Title\n\n## Only\n"), "# Title\n\n## Only\n")


if __name__ == "__main__":
    unittest.main()
