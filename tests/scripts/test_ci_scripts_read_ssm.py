"""The facilitator's scripts read and write its secrets in SSM, not in Secrets Manager.

Since decision 266 the task reads every secret from SSM Parameter Store, and Secrets Manager is
being emptied (the owner's order, 2026-12-15). A script that still calls Secrets Manager for a
facilitator secret breaks the day that secret is deleted, or keeps writing a value nobody reads.
scripts/facilitator_params.py is the one place that maps `facilitator-<name>[/field]` to
`/facilitator/<name>[/field]`.

EXEMPT lists the files that still call Secrets Manager, each with why, and the facilitator
secret names each may mention: none, for a file that reads another project's secret or one that
no longer exists, so it cannot quietly start reading a live one.

Offline: the files are read as text; the CLI path of facilitator_params runs against a stub `aws`.

Run:  python3 -m unittest discover -s tests/scripts -p 'test_ci_*.py'
"""

from __future__ import annotations

import importlib.util
import os
import re
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCANNED = ["scripts", "tests", ".claude/skills", "lambda"]
SCANNED_FILES = sorted((REPO / "terraform" / "environments" / "production").glob("*.sh"))
SUFFIXES = {".py", ".sh", ".mjs", ".js", ".ts"}

# A call to Secrets Manager: a boto3 client, the CLI, or the CLI as a subprocess argument list.
SM_CALL = re.compile(
    r"""client\(\s*['"]secretsmanager['"]"""
    r"""|\baws\s+secretsmanager\b"""
    r"""|['"]aws['"]\s*,\s*['"]secretsmanager['"]"""
    r"""|['"]secretsmanager['"]\s*,\s*['"](?:get|put|create|update|describe|delete|list)-"""
)
FACILITATOR_NAME = re.compile(r"facilitator-[a-z0-9][a-z0-9-]*[a-z0-9]")

# The facilitator's secrets still in Secrets Manager (2026-12-15), the copies of which the task
# reads from SSM. A file that is exempt for reading something else may name none of them.
LIVE = {
    "facilitator-algorand-mnemonic-mainnet",
    "facilitator-algorand-mnemonic-testnet",
    "facilitator-dx402-admin-token",
    "facilitator-dx402-pinata",
    "facilitator-dx402-signing-key",
    "facilitator-erc8004-admin-token",
    "facilitator-evm-mainnet-private-key",
    "facilitator-evm-private-key",
    "facilitator-evm-testnet-private-key",
    "facilitator-hedera-mainnet-keypair",
    "facilitator-hedera-testnet-keypair",
    "facilitator-near-mainnet-keypair",
    "facilitator-near-testnet-keypair",
    "facilitator-receipt-signing-key",
    "facilitator-rpc-mainnet",
    "facilitator-rpc-testnet",
    "facilitator-solana-keypair",
    "facilitator-solana-mainnet-keypair",
    "facilitator-solana-testnet-keypair",
    "facilitator-stack-key-digest-describe-net",
    "facilitator-stack-key-digest-emporium",
    "facilitator-stack-key-digest-execution-market",
    "facilitator-stack-key-digest-karmakadabra",
    "facilitator-stack-key-digest-meshrelay",
    "facilitator-stellar-keypair-mainnet",
    "facilitator-stellar-keypair-testnet",
    "facilitator-sui-keypair-mainnet",
    "facilitator-sui-keypair-testnet",
    "facilitator-testnet-evm-private-key",
    "facilitator-testnet-solana-keypair",
}

ANY_LIVE = None  # the file may read live facilitator secrets until the change named in its reason
EXEMPT: dict[str, tuple[str, object]] = {
    "scripts/verificar_ssm_igual.py": (
        "compares each secret with its SSM copy; retired with the Terraform cut", ANY_LIVE),
    "lambda/balances/handler.py": (
        "the balances Lambda reads facilitator-rpc-mainnet until it is moved to SSM",
        {"facilitator-rpc-mainnet"}),
    ".claude/skills/rpc-health/scripts/swap_secret_rpc.py": (
        "keeps the RPC bundle the balances Lambda reads in step, until the Lambda reads SSM",
        {"facilitator-rpc-mainnet", "facilitator-rpc-testnet"}),
    "scripts/check_version.py": (
        "reads facilitator-test-buyer, which exists in no region", set()),
    "tests/integration/test_complete_flow.py": (
        "reads facilitator-test-buyer and -seller, which exist in no region", set()),
    "tests/integration/test_glue_payment.py": ("reads facilitator-test-buyer, which exists in no region", set()),
    "tests/integration/test_payment_stress.py": ("reads facilitator-test-buyer, which exists in no region", set()),
    "tests/integration/test_quick_payment.py": ("reads facilitator-test-buyer, which exists in no region", set()),
    "tests/integration/test_x402_integration.py": ("reads facilitator-test-buyer, which exists in no region", set()),
    "tests/escrow/debug_authorize.py": ("reads lighthouse-buyer-tester, another project's secret", set()),
    "tests/escrow/debug_erc3009.py": ("reads lighthouse-buyer-tester, another project's secret", set()),
    "tests/escrow/deploy_operator.py": ("reads lighthouse-buyer-tester, another project's secret", set()),
    "tests/escrow/test_direct_authorize.py": ("reads lighthouse-buyer-tester, another project's secret", set()),
    "tests/escrow/test_escrow_scheme.py": ("reads lighthouse-buyer-tester, another project's secret", set()),
    "tests/escrow/test_escrow_with_correct_nonce.py": ("reads lighthouse-buyer-tester, another project's secret", set()),
    "tests/escrow/test_with_tokencollector_domain.py": ("reads lighthouse-buyer-tester, another project's secret", set()),
    "scripts/setup_secrets.py": (
        "writes the karmacadabra-facilitator-* secrets of the extraction, which exist no more", set()),
    "scripts/create_testnet_secret.py": (
        "copies karmacadabra-facilitator-testnet, which exists no more", set()),
    "scripts/split_secrets.py": (
        "splits the karmacadabra-era combined secret, which exists no more", set()),
}


def files():
    this = Path(__file__).resolve()
    for top in SCANNED:
        for path in sorted((REPO / top).rglob("*")):
            if (path.is_file() and path.suffix in SUFFIXES and "node_modules" not in path.parts
                    and path.resolve() != this):
                yield path
    yield from SCANNED_FILES


def rel(path: Path) -> str:
    return path.relative_to(REPO).as_posix()


def load_params():
    spec = importlib.util.spec_from_file_location("facilitator_params", REPO / "scripts" / "facilitator_params.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class ScriptsReadSsm(unittest.TestCase):
    def test_no_script_calls_secrets_manager_outside_the_exempt_list(self):
        callers = {rel(p) for p in files() if SM_CALL.search(p.read_text(encoding="utf-8", errors="replace"))}
        for name in sorted(callers - set(EXEMPT)):
            with self.subTest(file=name):
                self.fail(f"{name} calls Secrets Manager: read the SSM copy (scripts/facilitator_params.py)")

    def test_every_exempt_file_still_needs_it(self):
        callers = {rel(p) for p in files() if SM_CALL.search(p.read_text(encoding="utf-8", errors="replace"))}
        for name in sorted(set(EXEMPT) - callers):
            with self.subTest(file=name):
                self.fail(f"{name} no longer calls Secrets Manager: take it out of EXEMPT")

    def test_an_exempt_file_names_no_live_secret_it_is_not_allowed(self):
        for name, (reason, allowed) in sorted(EXEMPT.items()):
            if allowed is ANY_LIVE:
                continue
            with self.subTest(file=name):
                mentioned = set(FACILITATOR_NAME.findall((REPO / name).read_text(encoding="utf-8")))
                self.assertEqual((mentioned & LIVE) - allowed, set(), reason)

    def test_the_pattern_sees_every_way_of_calling(self):
        for text in (
            'boto3.client("secretsmanager", region_name="us-east-2")',
            "client = boto3.client('secretsmanager')",
            "aws secretsmanager get-secret-value --secret-id x",
            '["aws", "secretsmanager", "get-secret-value"]',
            'aws("secretsmanager", "update-secret", "--secret-id", s)',
        ):
            with self.subTest(text=text):
                self.assertRegex(text, SM_CALL)
        for text in ('"aws_secretsmanager_secret" "x"', "aws_vpc_endpoint.secretsmanager", 'client("ssm")'):
            with self.subTest(text=text):
                self.assertNotRegex(text, SM_CALL)


class FacilitatorParams(unittest.TestCase):
    def setUp(self):
        self.params = load_params()

    def test_names(self):
        name = self.params.parameter_name
        self.assertEqual(name("facilitator-rpc-mainnet"), "/facilitator/rpc-mainnet")
        self.assertEqual(name("facilitator-rpc-mainnet", "polygon"), "/facilitator/rpc-mainnet/polygon")
        self.assertEqual(name("facilitator-evm-mainnet-private-key", "private_key"),
                         "/facilitator/evm-mainnet-private-key/private_key")
        for bad in ("rpc-mainnet", "facilitator-", "facilitator-a/b", "lighthouse-buyer-tester"):
            with self.subTest(secret=bad):
                with self.assertRaises(ValueError):
                    name(bad)
        with self.assertRaises(ValueError):
            name("facilitator-rpc-mainnet", "a/b")

    def _stub_aws(self, directory: Path) -> Path:
        """An `aws` that records its argv, and the file a --value file:// names, then answers."""
        log = directory / "calls"
        stub = directory / "aws"
        stub.write_text(
            "#!/usr/bin/env python3\n"
            "import json, sys\n"
            f"log = open({str(log)!r}, 'a')\n"
            "args = sys.argv[1:]\n"
            "seen = None\n"
            "for a in args:\n"
            "    if a.startswith('file://'):\n"
            "        seen = open(a[7:]).read()\n"
            "log.write(json.dumps({'argv': args, 'file': seen}) + '\\n')\n"
            "if args[:2] == ['ssm', 'get-parameter']:\n"
            "    print('the-value')\n"
            "elif args[:2] == ['ssm', 'put-parameter']:\n"
            "    print('7')\n",
            encoding="utf-8",
        )
        stub.chmod(stub.stat().st_mode | stat.S_IEXEC)
        return log

    def test_the_cli_path_never_puts_the_value_in_argv(self):
        import json
        with tempfile.TemporaryDirectory() as tmp:
            log = self._stub_aws(Path(tmp))
            env_path = os.environ["PATH"]
            os.environ["PATH"] = f"{tmp}{os.pathsep}{env_path}"
            saved = self.params._boto3
            self.params._boto3 = lambda: None
            try:
                self.assertEqual(self.params.read("facilitator-rpc-mainnet", "base"), "the-value")
                self.assertEqual(self.params.write("facilitator-dx402-signing-key", "0xs3cr3t", "private_key"), 7)
            finally:
                os.environ["PATH"] = env_path
                self.params._boto3 = saved
            calls = [json.loads(line) for line in log.read_text().splitlines()]
            self.assertEqual(calls[0]["argv"][:4], ["ssm", "get-parameter", "--name", "/facilitator/rpc-mainnet/base"])
            self.assertIn("--with-decryption", calls[0]["argv"])
            put = calls[1]
            self.assertEqual(put["argv"][:4], ["ssm", "put-parameter", "--name", "/facilitator/dx402-signing-key/private_key"])
            self.assertNotIn("0xs3cr3t", " ".join(put["argv"]))
            self.assertEqual(put["file"], "0xs3cr3t", "the value goes through the file")
            for flag in ("--type", "SecureString", "--key-id", "alias/facilitator-bazaar-admin-token", "--overwrite"):
                self.assertIn(flag, put["argv"])
            value_file = next(a for a in put["argv"] if a.startswith("file://"))[7:]
            self.assertFalse(os.path.exists(value_file), "the value file is removed")

    def test_the_boto3_path(self):
        calls = []

        class Client:
            def get_parameter(self, **kw):
                calls.append(("get", kw))
                return {"Parameter": {"Value": '{"a": 1}'}}

            def put_parameter(self, **kw):
                calls.append(("put", kw))
                return {"Version": 3}

        class Boto3:
            @staticmethod
            def client(service, region_name=None):
                assert service == "ssm" and region_name == "us-east-2"
                return Client()

        saved = self.params._boto3
        self.params._boto3 = lambda: Boto3
        try:
            self.assertEqual(self.params.read_json("facilitator-rpc-testnet"), {"a": 1})
            self.assertEqual(self.params.write("facilitator-evm-private-key", "v", "private_key"), 3)
        finally:
            self.params._boto3 = saved
        self.assertEqual(calls[0], ("get", {"Name": "/facilitator/rpc-testnet", "WithDecryption": True}))
        self.assertEqual(calls[1][1], {"Name": "/facilitator/evm-private-key/private_key", "Value": "v",
                                       "Type": "SecureString", "KeyId": "alias/facilitator-bazaar-admin-token",
                                       "Overwrite": True})


if __name__ == "__main__":
    unittest.main()
