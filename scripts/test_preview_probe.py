from pathlib import Path
import unittest

import preview_probe
from preview_probe import compare, page_dir, plain_cases, summarize


def block(start, x=0, y=0, width=100, height=20, tag="p"):
    return {"start": start, "end": start + 5, "tag": tag, "x": x, "y": y, "width": width, "height": height}


def page(*blocks, height=1000):
    return {"content_height": height, "blocks": list(blocks)}


class CompareTests(unittest.TestCase):
    def test_identical_layouts_pass(self):
        both = page(block(0), block(10, y=40))
        result = compare(both, both)
        self.assertEqual((result["status"], result["geometry_share"], result["drift"]), ("PASS", 1.0, 0.0))
        self.assertEqual(result["blocks"], 2)

    def test_differences_within_the_tolerances_pass(self):
        chrome = page(block(0), block(10, y=40))
        engine = page(block(0, x=2, width=98), block(10, y=60))
        self.assertEqual(compare(engine, chrome)["status"], "PASS")

    def test_different_block_lists_are_reported_before_geometry(self):
        chrome = page(block(0), block(10))
        result = compare(page(block(0)), chrome)
        self.assertEqual((result["status"], result["missing"], result["extra"]), ("BLOCKS", 1, 0))
        result = compare(page(block(0), block(10, tag="div")), chrome)
        self.assertEqual((result["status"], result["missing"], result["extra"]), ("BLOCKS", 1, 1))

    def test_a_block_chrome_shows_must_not_collapse(self):
        chrome = page(block(0), block(10, y=40))
        result = compare(page(block(0), block(10, y=40, height=0)), chrome)
        self.assertEqual((result["status"], result["collapsed"]), ("COLLAPSED", 1))
        self.assertEqual(result["examples"][0]["start"], 10)
        # A block that is empty in Chrome too is not content that disappeared.
        empty = page(block(0), block(10, y=40, height=0))
        self.assertEqual(compare(empty, empty)["status"], "PASS")

    def test_too_many_blocks_off_horizontally_is_a_geometry_failure(self):
        chrome = page(*[block(index * 10, y=index * 30) for index in range(10)])
        one_off = page(*[block(index * 10, x=5 if index == 0 else 0, y=index * 30) for index in range(10)])
        self.assertEqual(compare(one_off, chrome)["status"], "PASS")
        two_off = page(*[block(index * 10, width=110 if index < 2 else 100, y=index * 30)
                         for index in range(10)])
        result = compare(two_off, chrome)
        self.assertEqual((result["status"], result["geometry_share"]), ("GEOMETRY", 0.8))
        self.assertEqual(len(result["examples"]), 2)

    def test_vertical_drift_is_relative_to_the_page_height(self):
        chrome = page(block(0), block(10, y=500), height=1000)
        result = compare(page(block(0), block(10, y=521)), chrome)
        self.assertEqual((result["status"], result["drift"]), ("DRIFT", 0.021))
        self.assertEqual(result["examples"][0]["start"], 10)
        tall = page(block(0), block(10, y=500), height=10000)
        self.assertEqual(compare(page(block(0), block(10, y=521)), tall)["status"], "PASS")


class CorpusTests(unittest.TestCase):
    def test_only_cases_without_attributes_and_resources_are_probed(self):
        manifest = {"cases": [{"id": "a", "source": "a.adoc"},
                              {"id": "b", "source": "b.adoc", "attributes": {"toc": ""}},
                              {"id": "c", "source": "c.adoc", "resources": ["x.png"]},
                              {"id": "d", "source": "d.adoc", "embedded": True}]}
        self.assertEqual([case["id"] for case in plain_cases(manifest)], ["a"])

    def test_the_committed_manifest_has_probed_cases(self):
        import json
        manifest = json.loads(preview_probe.DEFAULT_MANIFEST.read_text(encoding="utf-8"))
        cases = plain_cases(manifest)
        self.assertGreater(len(cases), 100)
        self.assertTrue(all((preview_probe.ROOT / case["source"]).exists() for case in cases))

    def test_pages_of_cases_with_the_same_file_name_do_not_collide(self):
        work, viewport = Path("/w"), {"name": "desktop", "width": 1, "height": 1}
        one = page_dir(work, {"id": "golden-a-font", "source": "a/font.adoc"}, viewport)
        two = page_dir(work, {"id": "golden-b-font", "source": "b/font.adoc"}, viewport)
        self.assertNotEqual(one, two)
        self.assertEqual(one, Path("/w/desktop/golden-a-font"))


class SummaryTests(unittest.TestCase):
    def test_statuses_are_counted_in_severity_order_and_timings_summarized(self):
        ms = lambda layout: {"convert": 1.0, "layout": layout, "paint": 2.0, "repaint": 2.0, "update": 3.0}
        entries = [{"status": "PASS", "ms": ms(10.0)}, {"status": "PASS", "ms": ms(30.0)},
                   {"status": "DRIFT", "ms": ms(20.0)}, {"status": "PANIC", "message": "boom"}]
        summary = summarize(entries)
        self.assertEqual(list(summary["statuses"].items()), [("PANIC", 1), ("DRIFT", 1), ("PASS", 2)])
        self.assertEqual(summary["ms"]["layout"], {"median": 20.0, "p90": 30.0, "max": 30.0})

    def test_a_run_without_engine_results_has_no_timings(self):
        summary = summarize([{"status": "TIMEOUT", "message": "no result"}])
        self.assertEqual(summary["ms"]["paint"], {"median": None, "p90": None, "max": None})


if __name__ == "__main__":
    unittest.main()
