"""The balances Lambda reads its premium RPCs from SSM, the parameters the task reads too.

/facilitator/rpc-mainnet/<network> (decision 266), in one GetParametersByPath per container;
Secrets Manager is being emptied. A read that fails is not cached, so the next call asks again,
and only the error code is printed, never a value.

Offline: boto3 is replaced by a recorder.

Run:  python3 -m unittest discover -s tests/scripts -p 'test_*balances.py'
"""

from __future__ import annotations

import importlib.util
import io
import types
import unittest
from contextlib import redirect_stdout
from pathlib import Path

from botocore.exceptions import ClientError, EndpointConnectionError

HANDLER = Path(__file__).resolve().parents[2] / "lambda" / "balances" / "handler.py"


def load():
    spec = importlib.util.spec_from_file_location("balances_handler_ssm", HANDLER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class Recorder:
    """A boto3 stand-in: an SSM client whose paginator yields `pages`, or raises `error`."""

    def __init__(self, pages=None, error=None):
        self.pages, self.error, self.calls, self.services = pages or [], error, [], []

    def client(self, service, **_):
        self.services.append(service)
        recorder = self

        class Paginator:
            def paginate(self, **kw):
                recorder.calls.append(kw)
                if recorder.error:
                    raise recorder.error
                return iter(recorder.pages)

        class Client:
            def get_paginator(self, operation):
                assert operation == "get_parameters_by_path", operation
                return Paginator()

        return Client()


PAGES = [
    {"Parameters": [
        {"Name": "/facilitator/rpc-mainnet/base", "Value": "https://base.example/KEY-1"},
        {"Name": "/facilitator/rpc-mainnet/robinhood", "Value": "https://rh.example/KEY-2"},
    ]},
    {"Parameters": [{"Name": "/facilitator/rpc-mainnet/celo", "Value": "https://celo.example/KEY-3"}]},
]


class LambdaReadsRpcsFromSsm(unittest.TestCase):
    def setUp(self):
        self.handler = load()

    def test_every_page_by_path_once_per_container(self):
        boto3 = Recorder(PAGES)
        self.handler.boto3 = boto3
        self.assertEqual(self.handler.get_private_rpc("base"), "https://base.example/KEY-1")
        self.assertEqual(self.handler.get_private_rpc("celo"), "https://celo.example/KEY-3")
        self.assertEqual(self.handler.get_private_rpc("robinhood"), "https://rh.example/KEY-2")
        self.assertIsNone(self.handler.get_private_rpc("bsc"))
        self.assertEqual(boto3.services, ["ssm"])
        self.assertEqual(boto3.calls, [{"Path": "/facilitator/rpc-mainnet/", "Recursive": False,
                                        "WithDecryption": True}])

    def test_a_failed_read_is_not_kept_and_prints_no_value(self):
        denied = ClientError({"Error": {"Code": "AccessDeniedException", "Message": "https://x/KEY"}},
                             "GetParametersByPath")
        boto3 = Recorder(error=denied)
        self.handler.boto3 = boto3
        out = io.StringIO()
        with redirect_stdout(out):
            self.assertIsNone(self.handler.get_private_rpc("base"))
        self.assertIn("AccessDeniedException", out.getvalue())
        self.assertNotIn("KEY", out.getvalue())
        boto3.error = None
        boto3.pages = PAGES
        self.assertEqual(self.handler.get_private_rpc("base"), "https://base.example/KEY-1",
                         "the next call reads again")
        self.assertEqual(len(boto3.calls), 2)

    def test_an_unreachable_endpoint_falls_back_too(self):
        self.handler.boto3 = Recorder(error=EndpointConnectionError(endpoint_url="https://ssm.example"))
        with redirect_stdout(io.StringIO()):
            self.assertEqual(self.handler.load_private_rpcs(), {})

    def test_the_lambda_names_no_secrets_manager_secret(self):
        text = HANDLER.read_text(encoding="utf-8")
        self.assertNotIn("secretsmanager", text.lower())
        self.assertNotIn("facilitator-rpc-", text)


if __name__ == "__main__":
    unittest.main()
