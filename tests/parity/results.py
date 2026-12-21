"""Versioned parity results shared by transcript and process-based suites."""

from collections import Counter
import json
from pathlib import Path
import sys
import tempfile


STATUSES = ("matched", "known", "unexpected", "infrastructure")


def write_results(destination, suite, cases):
    if not destination:
        return
    cases = list(cases)
    ids = {case["id"] for case in cases}
    counts = Counter(case["outcome"] for case in cases)
    if len(ids) != len(cases) or counts.keys() - set(STATUSES):
        raise ValueError("Invalid parity case results")
    report = {
        "schema": 1,
        "suite": suite,
        "total": len(cases),
        **{status: counts[status] for status in STATUSES},
        "cases": cases,
    }
    destination = Path(destination)
    with tempfile.NamedTemporaryFile(
        mode="w", encoding="utf-8", dir=destination.parent, delete=False,
    ) as stream:
        temporary = Path(stream.name)
        try:
            json.dump(report, stream, indent=2)
            stream.write("\n")
            stream.close()
            temporary.replace(destination)
        finally:
            temporary.unlink(missing_ok=True)


def transcript_rows(path):
    for line in Path(path).read_text(encoding="utf-8").splitlines():
        case, outcome, topology, expected, actual = line.split("\t")
        yield {
            "id": case,
            "outcome": outcome,
            "topology": topology,
            "expected_sha256": expected or None,
            "actual_sha256": actual or None,
        }


if __name__ == "__main__":
    destination, rows = sys.argv[1:]
    write_results(destination, "transcripts", transcript_rows(rows))
