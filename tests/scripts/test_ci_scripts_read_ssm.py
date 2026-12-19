"""The facilitator's scripts read and write its secrets in SSM, not in Secrets Manager.

Since decision 266 the task reads every secret from SSM Parameter Store, and Secrets Manager is
being emptied (the owner's order, 2026-12-15). A script that still calls Secrets Manager for a
facilitator secret breaks the day that secret is deleted, or keeps writing a value nobody reads.
scripts/facilitator_params.py is the one place that maps `facilitator-<name>[/field]` to
`/facilitator/<name>[/field]`.

EXEMPT lists the files that still mention Secrets Manager, each with why, and the facilitator-*
names each may write: never a live one and never one built from parts, for a file that reads
another project's secret or one that no longer exists, so it cannot quietly start reading a live
one.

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
# Every tracked file that is code: by suffix, or a script without one (a shebang), or a build
# file. Not prose (.md), data (.json), Terraform (.tf, .hcl) or the workflows (.yml): Terraform's
# Secrets Manager references are the last cut of the move, held by the plan and the drift gate,
# and no workflow reads a secret.
SUFFIXES = {".py", ".sh", ".bash", ".zsh", ".mjs", ".cjs", ".js", ".ts", ".tsx", ".rs", ".toml",
            ".ps1", ".psm1", ".bat", ".cmd", ".rb", ".go"}
BUILD_FILES = {"Dockerfile", "justfile", "Makefile"}

# Any mention of the service in code, not only the call shapes seen so far: every SDK and the
# CLI spell it so (secretsmanager, SecretsManager, aws_sdk_secretsmanager,
# @aws-sdk/client-secrets-manager), and AWS Tools for PowerShell names its cmdlets
# Verb-SEC<Noun> (Get-SECSecretValue). A mention is enough to be listed: EXEMPT says why.
PS_VERBS = ("add|cancel|clear|copy|find|get|invoke|move|new|put|read|register|remove|reset|"
            "restore|rotate|set|start|stop|test|unregister|update|write")
SM_TOKEN = re.compile(rf"(?i:secrets-?manager|\b(?:{PS_VERBS})-sec[a-z]+\b)")
NAME_RUN = re.compile(r"facilitator-[a-z0-9-]*")
# After a name, the start of something that builds one: a format field, a variable, a concat.
BUILDS = re.compile(r"""[{$%]|['"]?\s*(?:\+|\.\s*(?:format|replace|join|sub|strip|lower|upper)\b|\bf['"])""")

# The facilitator's secrets still in Secrets Manager (2026-12-15), the copies of which the task
# reads from SSM.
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

# A file that compares every live secret with its copy until the change its reason names.
ANY_LIVE = None


class Live(frozenset):
    """Names a file reads in Secrets Manager on purpose, live ones included, until the change its
    reason names: those and no other, each written out whole."""

TEST_BUYER = "reads facilitator-test-buyer, which exists in no region"
LIGHTHOUSE = "reads lighthouse-buyer-tester, another project's secret"
KARMACADABRA = "handles the karmacadabra-facilitator-* secrets of the extraction, which exist no more"
# File -> (why it may mention Secrets Manager, the facilitator-* names it may write). Every
# facilitator-* name in a file with a set is one of those, written out whole, none built from
# parts; a plain set holds no live name (another project's secret, or one that exists no more),
# a Live set may.
EXEMPT: dict[str, tuple[str, object]] = {
    "scripts/verificar_ssm_igual.py": (
        "compares each secret with its SSM copy; retired with the Terraform cut", ANY_LIVE),
    "tests/scripts/test_verificar_ssm_igual.py": ("the test of the above", ANY_LIVE),
    "lambda/balances/handler.py": (
        "the balances Lambda reads facilitator-rpc-mainnet until it is moved to SSM",
        Live({"facilitator-rpc-mainnet"})),
    ".claude/skills/rpc-health/scripts/swap_secret_rpc.py": (
        "keeps the RPC bundle the balances Lambda reads in step, until the Lambda reads SSM",
        Live({"facilitator-rpc-mainnet", "facilitator-rpc-testnet", "facilitator-bazaar-admin-token"})),
    "Cargo.toml": ("aws-sdk-secretsmanager, for src/ip_allowlist.rs until it reads SSM", set()),
    "src/ip_allowlist.rs": ("reads uvd/allowlist/home from Secrets Manager until it reads SSM", set()),
    "src/main.rs": ("starts the IP allowlist above", set()),
    "tests/scripts/test_ci_bazaar_token.py": (
        "asserts no Terraform secret holds the bazaar token; calls nothing",
        {"facilitator-bazaar-admin-token", "facilitator-bazaar-admin-token-old"}),
    "tests/scripts/test_ci_cost_defaults.py": ("names the Secrets Manager VPC endpoint; calls nothing", set()),
    "scripts/check_version.py": (TEST_BUYER, {"facilitator-test-buyer"}),
    "tests/integration/test_complete_flow.py": (
        "reads facilitator-test-buyer and -seller, which exist in no region",
        {"facilitator-test-buyer", "facilitator-test-seller"}),
    "tests/integration/test_glue_payment.py": (TEST_BUYER, {"facilitator-test-buyer"}),
    "tests/integration/test_payment_stress.py": (TEST_BUYER, {"facilitator-test-buyer"}),
    "tests/integration/test_quick_payment.py": (TEST_BUYER, {"facilitator-test-buyer"}),
    "tests/integration/test_x402_integration.py": (TEST_BUYER, {"facilitator-test-buyer"}),
    "tests/escrow/debug_authorize.py": (LIGHTHOUSE, set()),
    "tests/escrow/debug_erc3009.py": (LIGHTHOUSE, set()),
    "tests/escrow/deploy_operator.py": (LIGHTHOUSE, set()),
    "tests/escrow/test_direct_authorize.py": (LIGHTHOUSE, set()),
    "tests/escrow/test_escrow_scheme.py": (LIGHTHOUSE, set()),
    "tests/escrow/test_escrow_with_correct_nonce.py": (LIGHTHOUSE, set()),
    "tests/escrow/test_with_tokencollector_domain.py": (LIGHTHOUSE, set()),
    "scripts/setup_secrets.py": (KARMACADABRA, {"facilitator-mainnet", "facilitator-testnet"}),
    "scripts/split_secrets.py": (KARMACADABRA, {"facilitator-mainnet", "facilitator-testnet"}),
    "scripts/create_testnet_secret.py": (
        KARMACADABRA, {"facilitator-evm-private-key-testnet", "facilitator-mainnet", "facilitator-testnet"}),
}


def tracked() -> list[Path]:
    try:
        out = subprocess.run(["git", "ls-files", "-z"], cwd=REPO, capture_output=True, check=True)
        return [REPO / p for p in out.stdout.decode().split("\0") if p]
    except (OSError, subprocess.CalledProcessError):
        return [p for p in REPO.rglob("*") if ".git" not in p.parts and "target" not in p.parts]


def is_code(path: Path) -> bool:
    if path.suffix in SUFFIXES or path.name in BUILD_FILES:
        return True
    if path.suffix:
        return False
    try:
        with open(path, "rb") as handle:
            return handle.read(2) == b"#!"
    except OSError:
        return False


def files():
    this = Path(__file__).resolve()
    for path in tracked():
        if path.is_file() and "node_modules" not in path.parts and path.resolve() != this and is_code(path):
            yield path


def rel(path: Path) -> str:
    return path.relative_to(REPO).as_posix()


def mentions_sm() -> set[str]:
    return {rel(p) for p in files() if SM_TOKEN.search(p.read_text(encoding="utf-8", errors="replace"))}


def unlisted_names(text: str, allowed: set) -> list[str]:
    """Each facilitator-* name in the text that is not written out whole as one of `allowed`."""
    found = []
    for m in NAME_RUN.finditer(text):
        name, after = m.group(0), text[m.end():m.end() + 12]
        if name not in allowed or BUILDS.match(after):
            found.append(text[max(0, m.start() - 10):m.end() + 12])
    return found


def load_params():
    spec = importlib.util.spec_from_file_location("facilitator_params", REPO / "scripts" / "facilitator_params.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class ScriptsReadSsm(unittest.TestCase):
    def test_nothing_mentions_secrets_manager_outside_the_exempt_list(self):
        for name in sorted(mentions_sm() - set(EXEMPT)):
            with self.subTest(file=name):
                self.fail(f"{name} mentions Secrets Manager: read the SSM copy (scripts/facilitator_params.py)")

    def test_every_exempt_file_still_needs_it(self):
        for name in sorted(set(EXEMPT) - mentions_sm()):
            with self.subTest(file=name):
                self.fail(f"{name} no longer mentions Secrets Manager: take it out of EXEMPT")

    def test_an_exempt_file_names_only_what_it_lists(self):
        for name, (reason, allowed) in sorted(EXEMPT.items()):
            if allowed is ANY_LIVE:
                continue
            with self.subTest(file=name):
                if not isinstance(allowed, Live):
                    self.assertEqual(allowed & LIVE, set(), f"{name} may not list a live secret")
                text = (REPO / name).read_text(encoding="utf-8", errors="replace")
                self.assertEqual(unlisted_names(text, set(allowed)), [], reason)

    def test_only_the_comparison_reads_any_live_secret(self):
        self.assertEqual({n for n, (_, allowed) in EXEMPT.items() if allowed is ANY_LIVE},
                         {"scripts/verificar_ssm_igual.py", "tests/scripts/test_verificar_ssm_igual.py"})

    def test_every_evasion_is_seen(self):
        for text in (
            'boto3.client("secretsmanager", region_name="us-east-2")',
            "aws --region us-east-2 secretsmanager get-secret-value --secret-id x",
            "aws \\\n  secretsmanager get-secret-value --secret-id x",
            "boto3.client(service_name='secretsmanager')",
            "SERVICE = 'secretsmanager'\nboto3.Session().client(SERVICE)",
            "import { SecretsManagerClient } from '@aws-sdk/client-secrets-manager'",
            "const sm = new AWS.SecretsManager()",
            "aws secretsmanager batch-get-secret-value --secret-id-list a b",
            '["aws", "secretsmanager", "get-secret-value"]',
            "let client = aws_sdk_secretsmanager::Client::new(&config);",
            "$value = (Get-SECSecretValue -SecretId x).SecretString",
            "$value = (get-secsecretvalue -SecretId x).SecretString",
        ):
            with self.subTest(text=text):
                self.assertRegex(text, SM_TOKEN)
        self.assertIn(".ps1", SUFFIXES)
        with tempfile.TemporaryDirectory() as tmp:
            script = Path(tmp) / "rotate"
            script.write_text("#!/bin/sh\naws secretsmanager get-secret-value --secret-id x\n")
            self.assertTrue(is_code(script), "a script without a suffix is scanned by its shebang")
        self.assertTrue(any(p.parts[len(REPO.parts)] == "paybox-plugin" for p in files()),
                        "every tracked code directory is scanned, not a fixed list")
        for text in ('client("ssm")', "aws ssm get-parameter --name x", "per-second", "X-SECONDS"):
            with self.subTest(text=text):
                self.assertNotRegex(text, SM_TOKEN)

    def test_a_built_or_unlisted_name_is_seen(self):
        allowed = {"facilitator-test-buyer"}
        self.assertEqual(unlisted_names("SecretId='facilitator-test-buyer')", allowed), [])
        for text in (
            'SecretId=f"facilitator-{env}-private-key"',
            'SecretId="facilitator-evm-" + env + "-private-key"',
            "SecretId='facilitator-test-buyer'.replace('buyer', 'seller')" + ' or "facilitator-rpc-mainnet"',
            'name = "facilitator-%s" % which',
            'name="facilitator-${NET}"',
            "'facilitator-test-buyer' + suffix",
            "'facilitator-test-buyer'.replace('test-buyer', 'evm-private-key')",
            'PREFIX = "facilitator-"',
        ):
            with self.subTest(text=text):
                self.assertNotEqual(unlisted_names(text, allowed), [])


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


class ValidateSecretsReadsWhatTheTaskReads(unittest.TestCase):
    """validate_secrets.sh checks the wallet parameters the task definition names (secrets.tf),
    field for field: a check of the whole-JSON copy beside a field says Valid about a key the
    task no longer reads once only the field is rotated."""

    PRODUCTION = REPO / "terraform" / "environments" / "production"
    WALLETS = ("evm-", "solana-", "near-", "stellar-", "sui-", "algorand-")

    def task_reads(self) -> set[str]:
        text = (self.PRODUCTION / "secrets.tf").read_text(encoding="utf-8")
        found = set(re.findall(r'valueFrom\s*=\s*"\$\{local\.facilitator_parameter_arn_prefix\}(/[^"]+)"', text))
        return {path for path in found if path[1:].startswith(self.WALLETS)}

    def script_reads(self) -> set[str]:
        text = (self.PRODUCTION / "validate_secrets.sh").read_text(encoding="utf-8")
        arrays = {m.group(1): re.findall(r'"(facilitator-[a-z0-9-]+)"', m.group(2))
                  for m in re.finditer(r"declare -a (\w+)=\((.*?)\)", text, re.S)}
        reads = set()
        for m in re.finditer(r'for secret_name in "\$\{(\w+)\[@\]\}"; do(.*?)\ndone', text, re.S):
            fields = re.findall(r'read_param "\$secret_name"(?: (\w+))?\)', m.group(2))
            for secret in arrays[m.group(1)]:
                for field in fields:
                    reads.add("/" + secret[len("facilitator-"):] + (f"/{field}" if field else ""))
        return reads

    def test_the_same_parameters(self):
        task = self.task_reads()
        self.assertGreaterEqual(len(task), 16)
        self.assertEqual(self.script_reads(), task)

    # Assembled, so no line of this file is an account-bearing ARN or a secret name with its
    # suffix (.github/workflows/no-account-id.yml), as in test_verificar_ssm_igual.py.
    ACCOUNT = "1111" + "22223333"
    ARN = "arn:aws:ssm:us-east-2:" + ACCOUNT + ":parameter"
    OUTSIDE = "facilitator-x" + "-" + "AbCd" + "Ef" + ":token::"

    def wallet_values(self) -> dict[str, str]:
        values = {}
        for name in (f"/facilitator{p}" for p in self.task_reads()):
            last = name.rsplit("/", 1)[-1]
            values[name] = ("uvd-facilitator.near" if last == "account_id"
                            else " ".join(["word"] * 25) if "algorand" in name
                            else "SB" + "A" * 54 if "stellar" in name else "set")
        return values

    def run_script(self, values: dict[str, str], task_secrets: list[str] | None, existing: set[str]):
        """validate_secrets.sh against a stub `aws`: `values` are the parameters it may read,
        `task_secrets` the valueFroms of the registered task definition (None: the call fails),
        `existing` the names describe-parameters finds. Returns the run, the names read with
        get-parameter, and every call made."""
        import json
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            log, calls = tmp / "asked", tmp / "calls"
            stub = tmp / "aws"
            stub.write_text(
                "#!/usr/bin/env python3\n"
                "import json, sys\n"
                f"values = json.loads({json.dumps(json.dumps(values))})\n"
                f"task_secrets = json.loads({json.dumps(json.dumps(task_secrets))})\n"
                f"existing = set(json.loads({json.dumps(json.dumps(sorted(existing)))}))\n"
                "args = sys.argv[1:]\n"
                f"log = open({str(log)!r}, 'a')\n"
                f"open({str(calls)!r}, 'a').write(json.dumps(args) + '\\n')\n"
                "if args[:2] == ['ssm', 'get-parameter']:\n"
                "    name = args[args.index('--name') + 1]\n"
                "    log.write(name + '\\n')\n"
                "    if name not in values:\n"
                "        sys.exit(254)\n"
                "    print(values[name])\n"
                "elif args[:2] == ['ssm', 'get-parameters-by-path']:\n"
                "    path = args[args.index('--path') + 1]\n"
                "    print(json.dumps([{'k': path + 'base', 'v': 'https://rpc.example/x'}]))\n"
                "elif args[:2] == ['ecs', 'describe-task-definition']:\n"
                "    if task_secrets is None:\n"
                "        sys.exit(254)\n"
                "    print(json.dumps(task_secrets))\n"
                "elif args[:2] == ['ssm', 'describe-parameters']:\n"
                "    spec = args[args.index('--parameter-filters') + 1]\n"
                "    asked = spec.split('Values=', 1)[1].split(',')\n"
                "    print('\\t'.join(n for n in asked if n in existing))\n",
                encoding="utf-8",
            )
            stub.chmod(stub.stat().st_mode | stat.S_IEXEC)
            env = dict(os.environ, PATH=f"{tmp}{os.pathsep}{os.environ['PATH']}")
            run = subprocess.run(["bash", str(self.PRODUCTION / "validate_secrets.sh")], capture_output=True,
                                 text=True, env=env, timeout=120)
            asked = set(log.read_text().split()) if log.exists() else set()
            made = [json.loads(line) for line in calls.read_text().splitlines()]
        return run, asked, made

    def test_the_script_asks_ssm_for_those_parameters(self):
        """The script itself, against a stub `aws`: the names it asks SSM for, not the ones a
        reading of its text predicts."""
        values = self.wallet_values()
        run, asked, _ = self.run_script(values, [self.ARN + n for n in sorted(values)], set(values))
        self.assertEqual(run.returncode, 0, run.stdout[-2000:] + run.stderr[-2000:])
        self.assertEqual(asked, set(values), "it asks for exactly the wallet parameters the task reads")

    def test_every_parameter_the_task_definition_names_has_to_exist(self):
        """Terraform reads no secret at plan time any more (decision 375): the script is what finds
        a parameter the task definition names and SSM does not hold, before a task fails to start.
        More than ten of them, so the describe-parameters calls go in batches; their values are
        never read."""
        values = self.wallet_values()
        extra = [f"/facilitator/extra-{i}/token" for i in range(14)]
        missing = extra[11]
        names = sorted(values) + extra
        run, asked, made = self.run_script(values, [self.ARN + n for n in names], set(names) - {missing})
        self.assertNotEqual(run.returncode, 0)
        self.assertIn(f"{missing}: named by the task definition", run.stderr)
        self.assertEqual(run.stderr.count("not found in SSM"), 1, run.stderr[-2000:])
        self.assertFalse(asked & set(extra), "a parameter's value is read only for the wallets it checks")
        batches = [c for c in made if c[:2] == ["ssm", "describe-parameters"]]
        self.assertGreaterEqual(len(batches), 2)
        for c in batches:
            spec = c[c.index("--parameter-filters") + 1]
            self.assertLessEqual(len(spec.split("Values=", 1)[1].split(",")), 10)

    def test_a_secret_outside_ssm_fails(self):
        """A task-definition secret that is a Secrets Manager ARN reads an original that is
        deleted: the script names it and fails."""
        values = self.wallet_values()
        outside = "arn:aws:secretsmanager:us-east-2:" + self.ACCOUNT + ":secret:" + self.OUTSIDE
        run, _, _ = self.run_script(values, [self.ARN + n for n in sorted(values)] + [outside], set(values))
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("reads a secret outside SSM: " + self.OUTSIDE, run.stderr)

    def test_a_name_is_found_only_whole(self):
        """A parameter is there only if SSM answers its exact name: one that is the start of another
        (/facilitator/x/token and /facilitator/x/token-old) is still missing."""
        values = self.wallet_values()
        short, longer = "/facilitator/x/token", "/facilitator/x/token-old"
        names = sorted(values) + [short, longer]
        run, _, _ = self.run_script(values, [self.ARN + n for n in names], set(values) | {longer})
        self.assertNotEqual(run.returncode, 0)
        self.assertIn(f"{short}: named by the task definition", run.stderr)

    def test_an_unreadable_task_definition_fails(self):
        """Without the task definition the check has nothing to check: that is a failure, never a
        warning the run walks past."""
        values = self.wallet_values()
        run, _, _ = self.run_script(values, None, set(values))
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("Could not read the secrets of the task definition", run.stderr)


class SwapScriptKeepsUrlsOutOfArgv(unittest.TestCase):
    """The rpc-health swap writes the parameter and the Secrets Manager bundle, both holding URLs
    with API keys: neither value may appear in any aws argv, where `ps` shows it."""

    SCRIPT = REPO / ".claude" / "skills" / "rpc-health" / "scripts" / "swap_secret_rpc.py"
    KEYED = "https://keyed.example/SECRET-API-KEY-1"
    NEW = "https://new.example/SECRET-API-KEY-2"

    def test_no_url_reaches_argv(self):
        import json
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            state = tmp / "state.json"
            state.write_text(json.dumps({
                "param": self.KEYED,
                "bundle": {"celo": self.KEYED, "base": "https://other.example/SECRET-API-KEY-3"},
            }))
            log = tmp / "calls"
            stub = tmp / "aws"
            stub.write_text(
                "#!/usr/bin/env python3\n"
                "import json, sys\n"
                f"state_path, log_path = {str(state)!r}, {str(log)!r}\n"
                "st = json.load(open(state_path))\n"
                "args = sys.argv[1:]\n"
                "def from_file(flag):\n"
                "    v = args[args.index(flag) + 1]\n"
                "    return open(v[7:]).read() if v.startswith('file://') else v\n"
                "open(log_path, 'a').write(json.dumps(args) + '\\n')\n"
                "if args[:2] == ['ssm', 'get-parameter']:\n"
                "    print(st['param'])\n"
                "elif args[:2] == ['ssm', 'put-parameter']:\n"
                "    st['param'] = from_file('--value')\n"
                "elif args[:2] == ['secretsmanager', 'get-secret-value']:\n"
                "    print(json.dumps(st['bundle']))\n"
                "elif args[:2] == ['secretsmanager', 'update-secret']:\n"
                "    st['bundle'] = json.loads(from_file('--secret-string'))\n"
                "json.dump(st, open(state_path, 'w'))\n",
                encoding="utf-8",
            )
            stub.chmod(stub.stat().st_mode | stat.S_IEXEC)
            env = dict(os.environ, PATH=f"{tmp}{os.pathsep}{os.environ['PATH']}", TMPDIR=str(tmp))
            shm = Path("/dev/shm")
            before = set(shm.glob("rpc-*")) if shm.is_dir() else set()
            # The URL with its key on stdin, so it is in no argv, this script's own included.
            run = subprocess.run([sys.executable, str(self.SCRIPT), "--key", "celo"], input=self.NEW + "\n",
                                 capture_output=True, text=True, env=env, timeout=60)
            after = set(shm.glob("rpc-*")) if shm.is_dir() else set()
            self.assertEqual(after - before, set(), "the swap leaves no value file in /dev/shm")
            self.assertEqual(list(tmp.glob("rpc-*")), [], "nor in the temp directory")
            self.assertEqual(run.returncode, 0, run.stderr)
            final = json.loads(state.read_text())
            self.assertEqual(final["param"], self.NEW)
            self.assertEqual(final["bundle"]["celo"], self.NEW)
            self.assertEqual(final["bundle"]["base"], "https://other.example/SECRET-API-KEY-3")
            argv = log.read_text()
            self.assertIn("update-secret", argv)
            self.assertIn("put-parameter", argv)
            self.assertNotIn("SECRET-API-KEY", argv, "a URL with its key reached argv")
            self.assertNotIn("SECRET-API-KEY", run.stdout + run.stderr, "a URL with its key was printed")


if __name__ == "__main__":
    unittest.main()
