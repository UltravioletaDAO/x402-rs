"""No alarm counts a metric built from log lines, past the ones still being replaced.

The alarms read metrics the facilitator publishes itself (src/alarm.rs,
alerts-published.tf), counted from what the process did rather than from lines of its
log. A new aws_cloudwatch_log_metric_filter, or an alarm on one, fails here.

LEGACY lists the filters, and the alarms on them, that are still there: those that
alerts-published.tf replaces, which stay until the published alarms have data in
production, and a set that never matched. The change that deletes them empties it.

Offline: the .tf files are read as text.

Run:  python3 -m unittest discover -s tests/scripts -p 'test_ci_*.py'
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
PRODUCTION = REPO / "terraform" / "environments" / "production"

# filter -> the alarm that reads it (None: a metric to read, with no alarm).
LEGACY = {
    # Replaced by alerts-published.tf.
    "discovery_catalog_near_limit": "discovery_catalog_near_limit",
    "dx402_store_fallback": "dx402_store_fallback",
    "erc8004_daily_limit_refusals": "erc8004_daily_limit_refusals",
    "evm_nonce_desync": "evm_nonce_desync",
    "evm_signer_transactions_stuck": "evm_signer_transactions_stuck",
    "gas_ceiling_refusals": "gas_ceiling_refusals",
    "network_startup_probe": "network_startup_probe",
    "receipt_store_failure": None,
    "solana_mint_fee_payer_dry": "solana_mint_fee_payer_dry",
    # Positional patterns (cloudwatch-v2-metrics.tf, cloudwatch-near-metrics.tf) that the
    # log's colour codes keep from ever matching: no datapoint in the 14 days to 2026-12-14.
    # Nothing replaces them; they go with the ones above.
    "caip2_parsing_errors": "caip2_parsing_errors_high",
    "unsupported_version": None,
    "v2_settlement_failure": "v2_settlement_failure_rate",
    "v2_settlement_success": None,
    "v2_verification_failure": None,
    "v2_verification_success": None,
    "x402_v1_requests": None,
    "x402_v2_requests": None,
    "near_rpc_error": "near_rpc_errors",
    "near_settlement_failure": "near_settlement_failure_rate",
    "near_settlement_success": None,
    "near_verification_failure": None,
    "near_verification_success": None,
}

FILTER = re.compile(r'^resource\s+"aws_cloudwatch_log_metric_filter"\s+"(?P<name>[A-Za-z0-9_-]+)"\s*\{', re.M)
ALARM = re.compile(r'^resource\s+"aws_cloudwatch_metric_alarm"\s+"(?P<name>[A-Za-z0-9_-]+)"\s*\{', re.M)
TRANSFORMATION = re.compile(
    r'metric_transformation\s*\{[^}]*?\bname\s*=\s*"(?P<metric>[^"]+)"[^}]*?\bnamespace\s*=\s*"(?P<namespace>[^"]+)"',
    re.S,
)
LITERAL = re.compile(r'\b(?P<key>namespace|metric_name)\s*=\s*"(?P<value>[^"]+)"')


def read(path: Path) -> str:
    return path.read_text(encoding="utf-8").replace("\r\n", "\n")


def blocks(text: str, start: re.Pattern):
    """(name, body) for each top-level block opened by `start`, up to its closing brace at column 0."""
    for m in start.finditer(text):
        end = text.find("\n}\n", m.end())
        yield m.group("name"), text[m.end(): end if end != -1 else len(text)]


def terraform(files: dict[str, str] | None = None) -> dict[str, str]:
    if files is not None:
        return files
    return {tf.name: read(tf) for tf in sorted(PRODUCTION.glob("*.tf"))}


def filters(files: dict[str, str]) -> dict[str, set[tuple[str, str]]]:
    """Each log metric filter, with the (namespace, metric) pairs it writes."""
    found = {}
    for text in files.values():
        for name, body in blocks(text, FILTER):
            found[name] = {(m.group("namespace"), m.group("metric")) for m in TRANSFORMATION.finditer(body)}
    return found


def alarms_on_filters(files: dict[str, str]) -> dict[str, set[str]]:
    """Each alarm that reads a log filter's metric, by reference or by its literal names."""
    known = filters(files)
    written = {pair: name for name, pairs in known.items() for pair in pairs}
    found: dict[str, set[str]] = {}
    for text in files.values():
        for name, body in blocks(text, ALARM):
            hits = set(re.findall(r"aws_cloudwatch_log_metric_filter\.([A-Za-z0-9_-]+)", body))
            literals = [(m.group("key"), m.group("value")) for m in LITERAL.finditer(body)]
            namespaces = {v for k, v in literals if k == "namespace"}
            metrics = {v for k, v in literals if k == "metric_name"}
            hits |= {written[(ns, metric)] for ns in namespaces for metric in metrics if (ns, metric) in written}
            if hits:
                found[name] = hits
    return found


class AlarmsReadPublishedMetrics(unittest.TestCase):
    def test_no_new_log_filter(self):
        for name in sorted(filters(terraform())):
            with self.subTest(filter=name):
                self.assertIn(
                    name,
                    LEGACY,
                    "a new aws_cloudwatch_log_metric_filter: alarms read metrics the facilitator "
                    "publishes. Raise an alarm::Alarm and give it an entry in alerts-published.tf.",
                )

    def test_no_alarm_reads_a_log_filter_but_the_legacy_ones(self):
        allowed = {alarm for alarm in LEGACY.values() if alarm}
        for alarm, read_filters in sorted(alarms_on_filters(terraform()).items()):
            with self.subTest(alarm=alarm):
                self.assertIn(alarm, allowed, f"{alarm} reads the log filter(s) {sorted(read_filters)}")
                self.assertTrue(read_filters <= set(LEGACY), sorted(read_filters))

    def test_every_published_alarm_reads_the_alarms_namespace(self):
        text = read(PRODUCTION / "alerts-published.tf")
        self.assertIn('alarm_metrics_namespace = "Facilitator/Alarms"', text)
        found = list(blocks(text, ALARM))
        self.assertEqual({name for name, _ in found}, {"published", "alarm_heartbeat_missing"})
        for name, body in found:
            with self.subTest(alarm=name):
                self.assertRegex(body, r"\n\s*namespace\s*=\s*local\.alarm_metrics_namespace\n")
                self.assertNotIn("log_metric_filter", body)

    def test_the_heartbeat_alarm_fires_on_silence(self):
        body = dict(blocks(read(PRODUCTION / "alerts-published.tf"), ALARM))["alarm_heartbeat_missing"]
        self.assertRegex(body, r'treat_missing_data\s*=\s*"breaching"')
        self.assertRegex(body, r'comparison_operator\s*=\s*"LessThanThreshold"')
        self.assertRegex(body, r'dimensions\s*=\s*\{\s*Alarm\s*=\s*"heartbeat"\s*\}')

    def test_the_deploy_applies_the_published_alarms_and_the_policy(self):
        ci = read(REPO / ".github" / "workflows" / "ci.yaml")
        for target in (
            "aws_cloudwatch_metric_alarm.published",
            "aws_cloudwatch_metric_alarm.alarm_heartbeat_missing",
            "aws_iam_role_policy.alarm_metrics_publish",
        ):
            with self.subTest(target=target):
                self.assertRegex(ci, rf"-target={re.escape(target)}( \\)?\n")

    def test_the_checks_see_what_they_look_for(self):
        """The parser itself: a new filter, an alarm on it by reference, and one by its names."""
        files = {
            "x.tf": (
                'resource "aws_cloudwatch_log_metric_filter" "new_one" {\n'
                '  pattern = "anything"\n'
                "  metric_transformation {\n"
                '    name      = "NewOne"\n'
                '    namespace = "Facilitator/Other"\n'
                '    value     = "1"\n'
                "  }\n"
                "}\n"
                'resource "aws_cloudwatch_metric_alarm" "by_reference" {\n'
                "  namespace   = aws_cloudwatch_log_metric_filter.new_one.metric_transformation[0].namespace\n"
                "}\n"
                'resource "aws_cloudwatch_metric_alarm" "by_name" {\n'
                '  namespace   = "Facilitator/Other"\n'
                '  metric_name = "NewOne"\n'
                "}\n"
                'resource "aws_cloudwatch_metric_alarm" "elsewhere" {\n'
                '  namespace   = "Facilitator/Alarms"\n'
                '  metric_name = "Events"\n'
                "}\n"
            )
        }
        self.assertEqual(filters(files), {"new_one": {("Facilitator/Other", "NewOne")}})
        self.assertEqual(alarms_on_filters(files), {"by_reference": {"new_one"}, "by_name": {"new_one"}})


if __name__ == "__main__":
    unittest.main()
