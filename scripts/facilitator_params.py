"""The facilitator's secrets, read from and written to SSM Parameter Store.

Since decision 266 the task reads every secret from SSM, and Secrets Manager is being emptied:
nothing in scripts/ reads it any more (tests/scripts/test_ci_scripts_read_ssm.py). A secret once
named `facilitator-<name>` lives as the SecureString `/facilitator/<name>`, and each field of a
JSON secret also as `/facilitator/<name>/<field>`, encrypted with alias/facilitator-bazaar-admin-token.

A value never leaves the calling process: nothing here prints it, logs it or puts it in argv.
boto3 when it is installed; otherwise the AWS CLI, which takes a value to write from a file
only this user can read -- in /dev/shm where there is one (Linux), else the temp directory --
removed right after.

    from facilitator_params import read, read_json, write
    key = read("facilitator-evm-mainnet-private-key", "private_key")
    base_rpc = read("facilitator-rpc-mainnet", "base")

Read the field the task reads. The whole-JSON copy beside the fields (`/facilitator/<name>`)
was copied once and nothing keeps it current: /facilitator/rpc-mainnet already differs from
the per-network parameters.
"""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
from typing import Optional

REGION = "us-east-2"
KMS_KEY = "alias/facilitator-bazaar-admin-token"
PREFIX = "facilitator-"


def parameter_name(secret: str, field: Optional[str] = None) -> str:
    """`facilitator-rpc-mainnet`, `polygon` -> `/facilitator/rpc-mainnet/polygon`."""
    if not secret.startswith(PREFIX) or len(secret) == len(PREFIX) or "/" in secret:
        raise ValueError(f"not a facilitator secret name: {secret!r}")
    if field is not None and (not field or "/" in field):
        raise ValueError(f"not a field name: {field!r}")
    name = "/facilitator/" + secret[len(PREFIX):]
    return f"{name}/{field}" if field else name


def _boto3():
    try:
        import boto3
    except ImportError:
        return None
    return boto3


def _aws(*args: str) -> str:
    out = subprocess.run(["aws", *args], capture_output=True, text=True, timeout=60)
    if out.returncode != 0:
        # The CLI's error names the parameter and the reason, never the value.
        raise RuntimeError(out.stderr.strip()[:300] or f"aws {args[0]} {args[1]} failed")
    return out.stdout


def read(secret: str, field: Optional[str] = None, region: str = REGION) -> str:
    """The value of `facilitator-<name>` (or of one of its fields), decrypted."""
    name = parameter_name(secret, field)
    boto3 = _boto3()
    if boto3 is not None:
        client = boto3.client("ssm", region_name=region)
        return client.get_parameter(Name=name, WithDecryption=True)["Parameter"]["Value"]
    value = _aws("ssm", "get-parameter", "--name", name, "--with-decryption",
                 "--region", region, "--query", "Parameter.Value", "--output", "text")
    return value[:-1] if value.endswith("\n") else value


def read_json(secret: str, region: str = REGION) -> dict:
    """A JSON secret, whole."""
    return json.loads(read(secret, region=region))


def write(secret: str, value: str, field: Optional[str] = None, region: str = REGION) -> int:
    """Puts the value as a SecureString on the facilitator's key, overwriting. Returns the version."""
    name = parameter_name(secret, field)
    boto3 = _boto3()
    if boto3 is not None:
        client = boto3.client("ssm", region_name=region)
        return client.put_parameter(Name=name, Value=value, Type="SecureString", KeyId=KMS_KEY,
                                    Overwrite=True)["Version"]
    shm = "/dev/shm" if os.path.isdir("/dev/shm") else None
    fd, path = tempfile.mkstemp(dir=shm, prefix="param-")
    try:
        os.fchmod(fd, 0o600)
        with os.fdopen(fd, "w") as handle:
            handle.write(value)
        version = _aws("ssm", "put-parameter", "--name", name, "--type", "SecureString",
                       "--key-id", KMS_KEY, "--overwrite", "--value", f"file://{path}",
                       "--region", region, "--query", "Version", "--output", "text")
        return int(version.strip())
    finally:
        os.unlink(path)
