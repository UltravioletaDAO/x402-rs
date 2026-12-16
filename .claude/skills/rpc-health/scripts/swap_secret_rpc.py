#!/usr/bin/env python3
"""Swap one network's RPC URL where the facilitator reads it, safely.

The facilitator task reads each RPC from its own SSM parameter,
/facilitator/rpc-mainnet/<key> (or rpc-testnet), since decision 266; Secrets Manager is
being emptied. This writes that parameter, from a file in /dev/shm only this user can read
(never the URL in argv), and reads it back.

Until the balances Lambda reads SSM too, it still reads the facilitator-rpc-mainnet bundle in
Secrets Manager: while that secret exists, the same key is updated there, read-modify-write.
`update-secret --secret-string` REPLACES the whole JSON document, and the bundle holds ~13
URLs, several with API keys in them, so the other keys are checked to survive. When the secret
no longer exists, that step says so and is skipped.

No URL is printed whole: only its host, since a premium URL carries its key in the path.
Rollback: the parameter's previous version (`aws ssm get-parameter-history`), and the secret's
AWSPREVIOUS stage while it exists.

Usage (a URL that carries a key comes on stdin, from a file only you can read, so it is not
in this process's argv either):
    swap_secret_rpc.py --key celo < /dev/shm/rpc-url
    swap_secret_rpc.py --key celo --url https://forno.celo.org          # a public URL
    swap_secret_rpc.py --key celo --secret facilitator-rpc-testnet < /dev/shm/rpc-url
"""
import argparse
import json
import os
import subprocess
import sys
import tempfile
from urllib.parse import urlparse

KMS_KEY = "alias/facilitator-bazaar-admin-token"


def aws(*args, check=True):
    out = subprocess.run(["aws", *args], capture_output=True, text=True)
    if check and out.returncode != 0:
        raise RuntimeError(out.stderr.strip()[:300])
    return out


def host(url):
    return urlparse(url or "").hostname or "<none>"


def parameter_for(secret, key):
    return "/facilitator/" + secret.partition("-")[2] + "/" + key


def read_parameter(name, region):
    out = aws("ssm", "get-parameter", "--name", name, "--with-decryption", "--region", region,
              "--query", "Parameter.Value", "--output", "text", check=False)
    if out.returncode != 0:
        return None
    return out.stdout[:-1] if out.stdout.endswith("\n") else out.stdout


def through_a_file(value, *command):
    """Runs `aws *command`, with `{file}` in it replaced by file:// of a mode-600 file holding the
    value: in /dev/shm where there is one (Linux), else the temp directory. Removed right after.
    The value never reaches argv, where `ps` would show it."""
    shm = "/dev/shm" if os.path.isdir("/dev/shm") else None
    fd, path = tempfile.mkstemp(dir=shm, prefix="rpc-")
    try:
        os.fchmod(fd, 0o600)
        with os.fdopen(fd, "w") as handle:
            handle.write(value)
        return aws(*[f"file://{path}" if arg == "{file}" else arg for arg in command])
    finally:
        os.unlink(path)


def write_parameter(name, value, region):
    through_a_file(value, "ssm", "put-parameter", "--name", name, "--type", "SecureString",
                   "--key-id", KMS_KEY, "--overwrite", "--value", "{file}", "--region", region)


def update_bundle(secret, key, url, region):
    """The Secrets Manager bundle the balances Lambda still reads, while it exists."""
    got = aws("secretsmanager", "get-secret-value", "--secret-id", secret, "--region", region,
              "--query", "SecretString", "--output", "text", check=False)
    if got.returncode != 0:
        if "ResourceNotFoundException" in got.stderr or "marked for deletion" in got.stderr:
            print(f"{secret}: not in Secrets Manager any more; nothing to keep in step")
            return 0
        print(f"{secret}: could not be read ({got.stderr.strip()[:200]})", file=sys.stderr)
        return 2
    current = json.loads(got.stdout)
    if current.get(key) == url:
        print(f"{secret}: {key} already set there")
        return 0
    keys_before = sorted(current)
    updated = dict(current)
    updated[key] = url
    # The whole bundle, other keyed URLs included: through a file, never in argv.
    through_a_file(json.dumps(updated), "secretsmanager", "update-secret", "--secret-id", secret,
                   "--region", region, "--secret-string", "{file}")
    after = json.loads(aws("secretsmanager", "get-secret-value", "--secret-id", secret,
                           "--region", region, "--query", "SecretString", "--output", "text").stdout)
    if set(keys_before) - set(after):
        print(f"{secret}: KEYS LOST -- restore from AWSPREVIOUS immediately", file=sys.stderr)
        return 2
    untouched = after.get(key) == url and all(after[k] == current[k] for k in keys_before if k != key)
    print(f"{secret}: {key} -> {host(url)}; other {len(keys_before) - (key in current)} keys untouched: {untouched}")
    return 0 if untouched else 2


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--key", required=True, help="lowercase network key, e.g. celo")
    p.add_argument("--url", help="new RPC URL; omit it to read the URL from stdin")
    p.add_argument("--secret", default="facilitator-rpc-mainnet")
    p.add_argument("--region", default="us-east-2")
    p.add_argument("--dry-run", action="store_true")
    args = p.parse_args()
    if args.url is None:
        args.url = sys.stdin.read().strip()
    if not args.url.startswith("https://"):
        p.error("the new RPC URL must start with https://")

    name = parameter_for(args.secret, args.key)
    before = read_parameter(name, args.region)
    print(f"{name}: {'absent, it will be created' if before is None else 'host ' + host(before)}")
    if args.dry_run:
        print(f"[dry-run] would set {name} to a URL on {host(args.url)}")
        return 0
    if before != args.url:
        write_parameter(name, args.url, args.region)
        if read_parameter(name, args.region) != args.url:
            print("write did not take effect", file=sys.stderr)
            return 2
        print(f"{name}: now host {host(args.url)}. It takes effect on the next ECS task start.")
    else:
        print(f"{name}: already set to the requested URL")
    return update_bundle(args.secret, args.key, args.url, args.region)


if __name__ == "__main__":
    sys.exit(main())
