#!/usr/bin/env python3
"""Compare the live /supported with what no release may drop, and warn.

The build is already held to it: networks_json::tests::
no_release_drops_a_supported_key_without_a_retirement fails when the code
stops announcing a key of tests/fixtures/supported-baseline.json that
tests/fixtures/supported-retired.json does not retire. That test reads the
build, through a fixture of the task's environment. This reads what
production answers after the rollout, which a change the build does not see
(the image, how the container starts) could still alter.

One GitHub `::warning::` per baseline key the live /supported no longer
announces and no retirement covers. It never fails: the exit code is 0 even
when /supported cannot be read, which is a warning of its own.

Keys are spelled as the baseline spells them: `<scheme> <network>` and
`<scheme> <network> <token>`, the network by its CAIP-2 id
(config/network_capabilities.json maps each v1 name to it), the token by its
symbol.

Usage:
  python3 scripts/supported_vs_baseline.py --url https://facilitator.ultravioletadao.xyz/supported
  python3 scripts/supported_vs_baseline.py --file supported.json
"""
from __future__ import annotations

import argparse
import json
import sys
import time
import urllib.request
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Set

REPO = Path(__file__).resolve().parents[1]
BASELINE = "tests/fixtures/supported-baseline.json"
RETIRED = "tests/fixtures/supported-retired.json"
MANIFEST = "config/network_capabilities.json"


def caip2_of(repo: Path) -> Dict[str, str]:
    """Every network name this repo knows, v1 or CAIP-2, to its CAIP-2 id."""
    manifest = json.loads((repo / MANIFEST).read_text(encoding="utf-8"))
    names: Dict[str, str] = {}
    for row in manifest["networks"]:
        names[row["id"]] = row["caip2"]
        names[row["caip2"]] = row["caip2"]
    return names


def live_keys(body: dict, names: Dict[str, str]) -> Set[str]:
    """The keys a /supported body announces, spelled as the baseline spells them."""
    keys: Set[str] = set()
    for kind in body.get("kinds", []):
        scheme = kind.get("scheme")
        raw = kind.get("network")
        if not isinstance(scheme, str) or not isinstance(raw, str):
            continue
        network = names.get(raw, raw)
        keys.add(f"{scheme} {network}")
        for token in ((kind.get("extra") or {}).get("tokens") or []):
            symbol = token.get("token") if isinstance(token, dict) else None
            if isinstance(symbol, str):
                keys.add(f"{scheme} {network} {symbol}")
    return keys


def covered(key: str, retired: Iterable[dict]) -> bool:
    """Whether a retirement covers `key`: its network, and its scheme or "*"."""
    parts = key.split(" ")
    if len(parts) < 2:
        return False
    scheme, network = parts[0], parts[1]
    return any(r.get("network") == network and r.get("scheme") in ("*", scheme) for r in retired)


def dropped(body: dict, repo: Path = REPO) -> List[str]:
    """Baseline keys the body no longer announces, minus what is retired."""
    baseline = json.loads((repo / BASELINE).read_text(encoding="utf-8"))["keys"]
    retired = json.loads((repo / RETIRED).read_text(encoding="utf-8"))["retired"]
    live = live_keys(body, caip2_of(repo))
    return sorted(k for k in baseline if k not in live and not covered(k, retired))


def fetch(url: str, attempts: int = 3, timeout: float = 20.0) -> dict:
    last: Optional[Exception] = None
    for attempt in range(attempts):
        try:
            with urllib.request.urlopen(url, timeout=timeout) as response:
                return json.loads(response.read().decode("utf-8"))
        except Exception as error:  # noqa: BLE001 - any failure is reported, never raised
            last = error
            if attempt + 1 < attempts:
                time.sleep(3)
    raise RuntimeError(f"{url}: {last}")


def main(argv: Optional[List[str]] = None, repo: Path = REPO) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--url", help="the /supported to read")
    source.add_argument("--file", help="a /supported body saved to a file")
    args = parser.parse_args(argv)
    try:
        if args.url:
            body = fetch(args.url)
        else:
            body = json.loads(Path(args.file).read_text(encoding="utf-8"))
    except Exception as error:  # noqa: BLE001
        print(f"::warning title=/supported not compared::could not read it ({error})")
        return 0
    try:
        missing = dropped(body, repo)
    except Exception as error:  # noqa: BLE001 - a body of another shape is reported, never raised
        print(
            "::warning title=/supported not compared::it is not the shape this check reads "
            f"({type(error).__name__}: {error})"
        )
        return 0
    for key in missing:
        print(
            f"::warning title=/supported dropped a key::{key} is in {BASELINE} and the live "
            f"/supported no longer announces it; no entry of {RETIRED} retires it"
        )
    if missing:
        print(f"[WARN] the live /supported no longer announces {len(missing)} baseline key(s)")
    else:
        print("[OK] the live /supported announces every baseline key that is not retired")
    return 0


if __name__ == "__main__":
    sys.exit(main())
