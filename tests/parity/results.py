"""Versioned parity results shared by transcript and process-based suites."""

from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import sys
import tempfile


STATUSES = ("matched", "known", "unexpected", "infrastructure")


def judge(label, actual, expected, known=None, strict=False):
    """Print how a check ended, and return its status. `known` is a documented difference."""
    if actual == expected:
        print(f"PASS {label}" + (" (known difference resolved)" if known and not strict else ""))
        return "matched"
    if known and actual == known and not strict:
        print(f"KNOWN {label}: {actual!r}")
        return "known"
    print(f"FAIL {label}: expected {expected!r}, got {actual!r}")
    return "unexpected"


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


def transcript_digest(directory, case, snippet):
    path = directory / case / f"{snippet}.txt"
    try:
        return sha256(path.read_bytes()).hexdigest()
    except FileNotFoundError:
        return None


def transcript_rows(path, expected_dir, actual_dir):
    for line in Path(path).read_text(encoding="utf-8").splitlines():
        case_id, outcome, topology = line.split("\t")
        case, snippet = case_id.rsplit(":", 1)
        yield {
            "id": case_id,
            "outcome": outcome,
            "topology": topology,
            "expected_sha256": transcript_digest(expected_dir, case, snippet),
            "actual_sha256": transcript_digest(actual_dir, case, snippet),
        }


if __name__ == "__main__":
    destination, rows, expected_dir, actual_dir = sys.argv[1:]
    write_results(destination, "transcripts", transcript_rows(rows, Path(expected_dir), Path(actual_dir)))
