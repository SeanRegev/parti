"""Smoke test: the bundled Python runs `-m arch_apps_mcp.keeper status` and reports six apps.

Usage: python scripts/smoke_keeper.py <path to the bundled python>
"""
import json
import subprocess
import sys

EXPECTED = 6


def main() -> int:
    python = sys.argv[1]
    out = subprocess.run(
        [python, "-m", "arch_apps_mcp.keeper", "status"],
        capture_output=True, text=True, timeout=120,
    )
    if out.returncode != 0:
        print(out.stdout, out.stderr, file=sys.stderr)
        return 1
    apps = json.loads(out.stdout)["apps"]
    print(json.dumps(sorted(apps)))
    if len(apps) != EXPECTED:
        print(f"expected {EXPECTED} apps, got {len(apps)}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
