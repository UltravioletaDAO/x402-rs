"""scripts/supported_vs_baseline.py, and the deploy step that runs it.

After the rollout, the deploy job compares the live /supported with
tests/fixtures/supported-baseline.json minus tests/fixtures/supported-retired.json
and warns, without failing, about every key it no longer announces.
"""
from __future__ import annotations

import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "scripts"))

import ci_paths_selftest  # noqa: E402
import supported_vs_baseline as svb  # noqa: E402

BASELINE = json.loads((REPO / svb.BASELINE).read_text(encoding="utf-8"))["keys"]

STEP = "Compare the live /supported with the baseline"
HEALTH = "Verify deployment health"
DISCOVERY = "Deploy discovery bucket versioning"


def body_announcing(keys):
    """A /supported body that announces exactly `keys`, by CAIP-2 id."""
    kinds = {}
    for key in keys:
        scheme, network, *token = key.split(" ")
        kind = kinds.setdefault((scheme, network), {"scheme": scheme, "network": network, "extra": {"tokens": []}})
        if token:
            kind["extra"]["tokens"].append({"token": token[0]})
    return {"kinds": list(kinds.values())}


def run(argv):
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        code = svb.main(argv)
    return code, out.getvalue()


class TheComparison(unittest.TestCase):
    def test_every_baseline_key_announced_warns_nothing(self):
        self.assertEqual(svb.dropped(body_announcing(BASELINE)), [])

    def test_a_dropped_key_is_named(self):
        keys = [k for k in BASELINE if k != "exact eip155:4663 usdg"]
        self.assertEqual(svb.dropped(body_announcing(keys)), ["exact eip155:4663 usdg"])

    def test_a_retired_key_is_not_named(self):
        # escrow and commerce on Ethereum Sepolia are in the baseline and retired.
        keys = [k for k in BASELINE if "eip155:11155111" not in k]
        self.assertEqual(svb.dropped(body_announcing(keys)), [])

    def test_a_v1_name_counts_as_its_caip2_id(self):
        body = {"kinds": [{"scheme": "exact", "network": "base", "extra": {"tokens": [{"token": "usdc"}]}}]}
        keys = svb.live_keys(body, svb.caip2_of(REPO))
        self.assertIn("exact eip155:8453", keys)
        self.assertIn("exact eip155:8453 usdc", keys)

    def test_a_drop_is_a_warning_and_never_a_failure(self):
        keys = [k for k in BASELINE if not k.startswith("exact hedera:mainnet")]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "supported.json"
            path.write_text(json.dumps(body_announcing(keys)), encoding="utf-8")
            code, out = run(["--file", str(path)])
        self.assertEqual(code, 0)
        self.assertIn("::warning title=/supported dropped a key::exact hedera:mainnet is in", out)
        self.assertIn("[WARN]", out)

    def test_a_supported_of_another_shape_is_a_warning_and_never_a_failure(self):
        for shape in ("[]", "null", '{"kinds": null}', '{"kinds": [null]}'):
            with self.subTest(shape=shape), tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "supported.json"
                path.write_text(shape, encoding="utf-8")
                code, out = run(["--file", str(path)])
                self.assertEqual(code, 0, out)
                self.assertIn("::warning title=/supported not compared::", out)

    def test_an_unreadable_supported_is_a_warning_and_never_a_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, out = run(["--file", str(Path(tmp) / "no-such-supported.json")])
        self.assertEqual(code, 0)
        self.assertIn("::warning title=/supported not compared::", out)


class TheDeployStep(unittest.TestCase):
    def setUp(self):
        self.steps = ci_paths_selftest.load_workflows()["ci.yaml"]["jobs"]["deploy"]["steps"]
        self.names = [str(s.get("name", "")) for s in self.steps]

    def step(self, prefix):
        found = [s for s in self.steps if str(s.get("name", "")).startswith(prefix)]
        self.assertEqual(len(found), 1, f"one deploy step named {prefix!r}...: {self.names}")
        return found[0]

    def test_it_runs_after_the_health_check_and_before_the_last_step(self):
        index = lambda prefix: next(i for i, n in enumerate(self.names) if n.startswith(prefix))
        self.assertLess(index(HEALTH), index(STEP))
        self.assertLess(index(STEP), index(DISCOVERY))

    def test_it_runs_whenever_the_health_check_does(self):
        self.assertEqual(self.step(STEP).get("if"), self.step(HEALTH).get("if"))

    def test_it_reads_the_production_supported(self):
        run_line = str(self.step(STEP).get("run", ""))
        self.assertIn("python3 scripts/supported_vs_baseline.py", run_line)
        self.assertIn("--url https://facilitator.ultravioletadao.xyz/supported", run_line)

    def test_it_warns_without_continue_on_error(self):
        # The script exits 0 itself; continue-on-error would also hide a crash of the step.
        self.assertNotIn("continue-on-error", self.step(STEP))


if __name__ == "__main__":
    unittest.main()
