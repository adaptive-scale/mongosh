"""Decode structured parity reports and transcripts from older revisions."""

import json
import re


SUMMARY = re.compile(
    r"^parity: (\d+)/(\d+) snippets match the reference mongosh, "
    r"(\d+) known differences, (\d+) unexpected$",
    re.MULTILINE,
)
CASE_ID = re.compile(r"(?:[\w-]+/)?[\w.-]+:[1-9]\d*")


class RunError(Exception):
    pass


def parse_summary(status, output):
    summaries = SUMMARY.findall(output)
    if len(summaries) != 1:
        raise RunError("Parity suite did not produce one valid summary.")
    matched, total, known, unexpected = map(int, summaries[0])
    if not total or matched + known + unexpected != total or status != int(unexpected > 0):
        raise RunError("Parity suite reported inconsistent counts or exit status.")
    failures = re.findall(r"^differing: (.+)$", output, re.MULTILINE)
    cases = failures[0].split() if len(failures) == 1 else []
    if len(failures) > 1 or len(cases) != unexpected or any(
        not CASE_ID.fullmatch(case) for case in cases
    ):
        raise RunError("Parity suite reported inconsistent unexpected case IDs.")
    return {
        "status": "measured", "matched": matched, "total": total,
        "known": known, "unexpected": unexpected, "cases": cases,
    }


def read_parity_results(status, path, output):
    if not path.exists():
        return parse_summary(status, output)
    try:
        report = json.loads(path.read_text(encoding="utf-8"))
        if report["schema"] != 1 or report["suite"] != "transcripts":
            raise ValueError("unrecognized report schema")
        counts = dict.fromkeys(("matched", "known", "unexpected"), 0)
        cases, seen = [], set()
        for case in report["cases"]:
            case_id, outcome = case["id"], case["outcome"]
            if not CASE_ID.fullmatch(case_id) or case_id in seen or outcome not in counts:
                raise ValueError("invalid or incomplete case outcome")
            counts[outcome] += 1
            if outcome == "unexpected":
                cases.append(case_id)
            seen.add(case_id)
        if (
            not seen or len(seen) != report["total"] or report["infrastructure"] != 0
            or any(report[key] != count for key, count in counts.items())
            or status != int(bool(cases))
        ):
            raise ValueError("inconsistent results, counts or exit status")
    except (OSError, KeyError, TypeError, ValueError) as error:
        raise RunError(f"Invalid parity report: {error}") from error
    return {"status": "measured", "total": len(seen), "cases": cases, **counts}
