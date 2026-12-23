"""Check the transcript result protocol without a database server."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


SUITE = Path(__file__).resolve().parent


class TranscriptResultsTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        for name in ("parity.sh", "results.py"):
            shutil.copyfile(SUITE / name, self.root / name)
        (self.root / "cases").mkdir()
        (self.root / "cases/strict_syntax.js").write_text("candidate\n", encoding="utf-8")
        self.expected = self.root / "expected/strict_syntax/1.txt"
        self.expected.parent.mkdir(parents=True)
        self.expected.write_text("reference\n[exit 0]\n", encoding="utf-8")
        self.binary = self.root / "shell"
        self.binary.write_text("#!/bin/sh\nprintf 'candidate\\n'\n", encoding="utf-8")
        self.binary.chmod(0o755)
        self.report = self.root / "report.json"

    def replay(self):
        result = subprocess.run(
            ["bash", str(self.root / "parity.sh"), "strict_syntax"],
            env=dict(os.environ, MONGO_SH_BIN=str(self.binary), PARITY_RESULTS=str(self.report)),
            capture_output=True,
            text=True,
            timeout=10,
        )
        return result, json.loads(self.report.read_text(encoding="utf-8"))

    def test_only_a_listed_difference_is_known(self):
        differences = self.root / "known-differences.txt"
        differences.write_text("strict_syntax:1  recorded difference\n", encoding="utf-8")
        result, report = self.replay()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(report["known"], 1)

        differences.unlink()
        result, report = self.replay()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(report["unexpected"], 1)
        self.assertEqual(report["known"], 0)

    def test_a_known_difference_keeps_its_exit_status(self):
        differences = self.root / "known-differences.txt"
        self.binary.write_text("#!/bin/sh\nprintf 'candidate\\n'\nexit 97\n", encoding="utf-8")
        for reason, status in (("recorded difference", 1), ("[exit 97] recorded difference", 0)):
            differences.write_text(f"strict_syntax:1  {reason}\n", encoding="utf-8")
            result, report = self.replay()
            self.assertEqual(result.returncode, status, result.stderr)
            self.assertEqual(report["unexpected"], status)

    def test_missing_expected_transcript_is_a_harness_failure(self):
        self.expected.unlink()
        result, report = self.replay()
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertEqual(report["schema"], 1)
        self.assertEqual(report["infrastructure"], 1)
        self.assertIsNone(report["cases"][0]["expected_sha256"])


if __name__ == "__main__":
    unittest.main()
