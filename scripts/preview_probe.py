#!/usr/bin/env python3
"""preview-probe: how the desktop preview's engine lays out adoctra's HTML.

The desktop editor shows the embedded HTML with a Rust engine (Blitz) instead
of a browser. For every case the same page — the embedded HTML of the fixture
with each block's first element marked `data-source-start`/`-end`, under
`adoctra.css` — is laid out twice, by `desktop/tools/preview-probe` and by
headless Chrome (scripts/visual/blocks.mjs), and the marked blocks' boxes are
compared at every viewport. Only Blitz receives the desktop preview's
additional layout rules from desktop/assets/blitz.css and DOM adjustments
from desktop/blitz_layout.rs. Chrome reports zero-sized boxes for skipped
content inside closed disclosure widgets.

* PANIC / TIMEOUT / ERROR — the engine did not survive the page (each page
  runs in its own process);
* BLOCKS  — the engines disagree about which blocks exist (never expected:
  the markup is the same);
* COLLAPSED — a block Chrome shows has no height or width in the engine
  (content that disappeared);
* GEOMETRY — fewer than GEOMETRY_SHARE of the blocks have their left edge and
  width within GEOMETRY_TOLERANCE pixels of Chrome's;
* DRIFT — a block's top is further than DRIFT_LIMIT of the page height from
  Chrome's (the scroll positions of editor and preview would disagree);
* PASS otherwise.

This is a measurement for a decision (docs/implementation-plan.adoc,
«Нативный редактор»), not a conformance profile: the report states what the
engine does today and nothing here is an accepted baseline. Rendering depends
on the installed fonts and on Chrome, like visual-v1. Only cases without
attributes and resources are used: the probe parses the fixture alone.
"""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent.parent
CORPUS = ROOT / "compatibility"
DRIVER = ROOT / "scripts" / "visual"
DESKTOP = ROOT / "desktop"
DEFAULT_MANIFEST = CORPUS / "visual" / "cases.json"
DEFAULT_REPORT = CORPUS / "preview" / "report.json"
PROFILE = "preview-probe-v1"
GEOMETRY_TOLERANCE = 2.0
GEOMETRY_SHARE = 0.9
DRIFT_LIMIT = 0.02
TIMEOUT = 120
EXAMPLES = 5
ORDER = ["PANIC", "TIMEOUT", "ERROR", "BLOCKS", "COLLAPSED", "GEOMETRY", "DRIFT", "PASS"]


def plain_cases(manifest):
    """The cases the probe can render: a fixture alone."""
    return [case for case in manifest["cases"] if set(case) == {"id", "source"}]


def key(block):
    return (block["start"], block["end"], block["tag"])


def compare(engine, chrome):
    """The verdict and the numbers of one page at one viewport.

    `engine` and `chrome` are `{"content_height", "blocks"}`; blocks are in
    document order on both sides.
    """
    ours, theirs = engine["blocks"], chrome["blocks"]
    result = {"blocks": len(theirs), "content_height": [engine["content_height"], chrome["content_height"]]}
    if [key(block) for block in ours] != [key(block) for block in theirs]:
        missing = Counter(map(key, theirs)) - Counter(map(key, ours))
        extra = Counter(map(key, ours)) - Counter(map(key, theirs))
        result.update(status="BLOCKS", missing=sum(missing.values()), extra=sum(extra.values()))
        return result
    collapsed, off, drift, worst = [], [], 0.0, None
    height = max(chrome["content_height"], 1.0)
    for mine, theirs_block in zip(ours, theirs):
        visible = theirs_block["width"] > 0 and theirs_block["height"] > 0
        if visible and (mine["width"] <= 0 or mine["height"] <= 0):
            collapsed.append(example(mine, theirs_block))
            continue
        if not visible:
            continue
        if (abs(mine["x"] - theirs_block["x"]) > GEOMETRY_TOLERANCE
                or abs(mine["width"] - theirs_block["width"]) > GEOMETRY_TOLERANCE):
            off.append(example(mine, theirs_block))
        distance = abs(mine["y"] - theirs_block["y"]) / height
        if distance > drift:
            drift, worst = distance, example(mine, theirs_block)
    visible = sum(1 for block in theirs if block["width"] > 0 and block["height"] > 0)
    share = 1.0 if not visible else (visible - len(off) - len(collapsed)) / visible
    result.update(geometry_share=round(share, 4), drift=round(drift, 4))
    if collapsed:
        result.update(status="COLLAPSED", collapsed=len(collapsed), examples=collapsed[:EXAMPLES])
    elif share < GEOMETRY_SHARE:
        result.update(status="GEOMETRY", examples=off[:EXAMPLES])
    elif drift > DRIFT_LIMIT:
        result.update(status="DRIFT", examples=[worst])
    else:
        result["status"] = "PASS"
    return result


def example(mine, theirs):
    box = lambda block: [block["x"], block["y"], block["width"], block["height"]]
    return {"start": mine["start"], "tag": mine["tag"], "engine": box(mine), "chrome": box(theirs)}


def page_dir(work, case, viewport):
    """Where one case's page and screenshot go (file names repeat across cases)."""
    return work / viewport["name"] / case["id"]


def run_engine(probe, source, out, viewport):
    """One page in its own process: `(status, report or message)`."""
    command = [str(probe), str(source), str(out), "--width", str(viewport["width"]),
               "--height", str(viewport["height"])]
    try:
        done = subprocess.run(command, capture_output=True, text=True, timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        return "TIMEOUT", f"no result in {TIMEOUT} s"
    if done.returncode == 0:
        return "OK", json.loads(done.stdout)
    message = done.stderr.strip().splitlines()
    panic = next((line for line in message if "panicked at" in line), None)
    if panic is not None:
        at = message.index(panic)
        return "PANIC", " ".join(message[at:at + 2])[:300]
    return "ERROR", (message[-1] if message else f"exit {done.returncode}")[:300]


def run_chrome(pages, viewports, jobs, chrome):
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as job:
        json.dump({"pages": pages, "viewports": viewports, "jobs": jobs}, job)
    env = dict(os.environ)
    if chrome:
        env["CHROME"] = chrome
    try:
        done = subprocess.run(["node", "blocks.mjs", job.name], cwd=DRIVER, capture_output=True,
                              text=True, env=env, check=False)
    finally:
        os.unlink(job.name)
    if done.returncode != 0:
        raise RuntimeError(f"browser driver failed: {done.stderr.strip()[-400:]}")
    results, browser = {}, None
    for line in done.stdout.splitlines():
        entry = json.loads(line)
        if "browser" in entry:
            browser = entry["browser"]
        else:
            results[(entry["id"], entry["viewport"])] = entry
    return results, browser


def percentile(values, share):
    if not values:
        return None
    ordered = sorted(values)
    return round(ordered[min(len(ordered) - 1, int(share * len(ordered)))], 2)


def summarize(entries):
    """Counts and timings of the whole run."""
    statuses = Counter(entry["status"] for entry in entries)
    timings = {}
    for stage in ["convert", "layout", "paint", "repaint", "update"]:
        values = [entry["ms"][stage] for entry in entries if "ms" in entry]
        timings[stage] = {"median": round(statistics.median(values), 2) if values else None,
                          "p90": percentile(values, 0.9), "max": round(max(values), 2) if values else None}
    return {"statuses": {name: statuses[name] for name in ORDER if statuses[name]}, "ms": timings}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST)
    parser.add_argument("--report", type=Path, default=DEFAULT_REPORT)
    parser.add_argument("--probe", type=Path, default=DESKTOP / "target" / "release" / "preview-probe")
    parser.add_argument("--chrome", default=os.environ.get("CHROME") or shutil.which("google-chrome"))
    parser.add_argument("--filter", default="", help="only cases whose id contains this text")
    parser.add_argument("--limit", type=int, default=0, help="only the first N cases")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--keep", type=Path, help="keep the pages and screenshots in this directory")
    args = parser.parse_args(argv)

    manifest = json.loads(args.manifest.read_text(encoding="utf-8"))
    cases = [case for case in plain_cases(manifest) if args.filter in case["id"]]
    if args.limit:
        cases = cases[:args.limit]
    viewports = manifest["viewports"]
    if not args.probe.exists():
        subprocess.run(["cargo", "build", "--release", "-p", "preview-probe"], cwd=DESKTOP, check=True)
    work = args.keep or Path(tempfile.mkdtemp(prefix="preview-probe-"))
    work.mkdir(parents=True, exist_ok=True)

    tasks = [(case, viewport) for case in cases for viewport in viewports]

    def engine(task):
        case, viewport = task
        return run_engine(args.probe, ROOT / case["source"], page_dir(work, case, viewport), viewport)

    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        engine_results = list(pool.map(engine, tasks))

    # Chrome lays out the very page the engine was given.
    pages = [{"id": case["id"],
              "html": str(page_dir(work, case, viewports[0]) / (Path(case["source"]).stem + ".html"))}
             for case in cases]
    for page, case in zip(pages, cases):
        if not Path(page["html"]).exists():
            subprocess.run([str(args.probe), str(ROOT / case["source"]), str(Path(page["html"]).parent),
                            "--html-only"], capture_output=True, check=False)
    chrome_results, browser = run_chrome([page for page in pages if Path(page["html"]).exists()],
                                         viewports, args.jobs, args.chrome)

    entries = []
    for (case, viewport), (status, payload) in zip(tasks, engine_results):
        entry = {"id": case["id"], "viewport": viewport["name"]}
        chrome = chrome_results.get((case["id"], viewport["name"]))
        if status != "OK":
            entry.update(status=status, message=payload)
        elif chrome is None or "error" in chrome:
            entry.update(status="ERROR", message=(chrome or {}).get("error", "no browser result"))
        else:
            entry.update(compare(payload, chrome))
            entry["ms"] = payload["ms"]
            entry["html_bytes"] = payload["html_bytes"]
            if not payload["update_keeps_layout"]:
                entry["update_changes_layout"] = True
        entries.append(entry)
    if not args.keep:
        shutil.rmtree(work, ignore_errors=True)

    report = {"profile": PROFILE, "engine": "blitz", "browser": browser,
              "tolerances": {"geometry_px": GEOMETRY_TOLERANCE, "geometry_share": GEOMETRY_SHARE,
                             "drift": DRIFT_LIMIT},
              "viewports": viewports, "cases": len(cases), "summary": summarize(entries),
              "results": entries}
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(report, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    print(json.dumps(report["summary"], ensure_ascii=False, indent=1))
    print(f"report: {args.report}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
