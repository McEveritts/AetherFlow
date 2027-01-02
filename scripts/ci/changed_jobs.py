#!/usr/bin/env python3
"""Choose the jobs of .gitea/workflows/ci.yml that run. Its `changes` job runs this.

Every `*_PATHS` variable in that file is a pattern of changed paths, and the jobs it stands for run when its
output here is `true`:

- A pull request runs the jobs whose pattern matches a changed path.
- A push to `nightly` runs only the website job. The release on GitHub repeats the other checks.
- Every other run, such as a push to `master` or one started by hand, runs all of them.
"""

import os
import re
import subprocess

ON_NIGHTLY_PUSH = {"WEBSITE_PATHS"}


def changed_paths(base: str) -> list[str]:
    """What this branch changed since it left the base branch. A renamed file counts with both names."""
    command = ["git", "diff", "--name-only", "--no-renames", "-z", f"origin/{base}...HEAD"]
    output = subprocess.run(command, check=True, capture_output=True).stdout
    return [path for path in output.decode("utf-8", "surrogateescape").split("\0") if path]


def selected(event: str, branch: str, patterns: dict[str, str], changed: list[str]) -> set[str]:
    if event == "push" and branch == "nightly":
        return ON_NIGHTLY_PUSH
    if event != "pull_request" or not changed:
        return set(patterns)
    return {name for name, pattern in patterns.items() if any(re.search(pattern, path) for path in changed)}


def main() -> None:
    event = os.environ["GITHUB_EVENT_NAME"]
    patterns = {name: value for name, value in os.environ.items() if name.endswith("_PATHS")}
    changed = changed_paths(os.environ["GITHUB_BASE_REF"]) if event == "pull_request" else []
    chosen = selected(event, os.environ["GITHUB_REF_NAME"], patterns, changed)
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        for name in sorted(patterns):
            line = f"{name}={str(name in chosen).lower()}"
            print(line)
            print(line, file=output)


if __name__ == "__main__":
    main()
