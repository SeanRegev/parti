"""Smoke test: the bundled Python runs `-m arch_apps_mcp.keeper status` and reports six apps.

Usage: python scripts/smoke_keeper.py [--arch x86_64] <path to the bundled python>
(--arch runs it through `arch -<name>`, to try the Intel Python on an Apple silicon Mac.)
"""
import json
import subprocess
import sys

EXPECTED = 6


def main() -> int:
    args = sys.argv[1:]
    prefix = []
    if args[:1] == ["--arch"]:
        prefix = ["arch", "-" + args[1]]
        args = args[2:]
    python = args[0]
    out = subprocess.run(
        prefix + [python, "-m", "arch_apps_mcp.keeper", "status"],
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
