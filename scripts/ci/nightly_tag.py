#!/usr/bin/env python3
"""Create the next nightly version tag in Gitea.

.gitea/workflows/nightly-tag.yml runs this for every push to `nightly`. The mirror copies the tag
to GitHub, where .github/workflows/release.yml waits for it and then builds and publishes it.
"""
import os
import re
import subprocess
import sys
from pathlib import Path

BASE_RE = re.compile(r"^v([4-9]|[1-9][0-9]+)\.[0-9]+\.[0-9]+$")
NIGHTLY_RE = re.compile(r"^v[0-9]+\.[0-9]+\.[0-9]+-nightly\.([0-9]+)\.[0-9]+$")
# Reads the job token from the environment, so it never shows up in a command line or the job log.
CREDENTIAL_HELPER = '!f() { echo username=gitea-actions; echo "password=$GITEA_TOKEN"; }; f'


def git(*args):
    command = ["git", "-c", "credential.helper=", "-c", f"credential.helper={CREDENTIAL_HELPER}", *args]
    return subprocess.run(command, check=True, text=True, stdout=subprocess.PIPE).stdout


def remote_refs(remote):
    """Return {ref: commit}. Annotated tags point at their commit, not at the tag object."""
    refs = {}
    for line in git("ls-remote", remote, "refs/heads/nightly", "refs/tags/v*").splitlines():
        sha, ref = line.split("\t")
        refs[ref.removesuffix("^{}")] = sha
    return refs


def next_tag(base, tags):
    """Numbers only go up, also when the base version changes."""
    numbers = [int(match[1]) for tag in tags if (match := NIGHTLY_RE.match(tag))]
    return f"{base}-nightly.{max(numbers, default=0) + 1}.1"


def main():
    remote = os.environ.get("NIGHTLY_TAG_REMOTE") or "{GITHUB_SERVER_URL}/{GITHUB_REPOSITORY}.git".format_map(os.environ)
    sha = os.environ["GITHUB_SHA"]
    base = Path(".version").read_text(encoding="utf-8").strip()
    if not BASE_RE.match(base):
        sys.exit(f"Invalid base release version in .version: {base!r}")

    refs = remote_refs(remote)
    tags = {ref.removeprefix("refs/tags/"): commit for ref, commit in refs.items() if ref.startswith("refs/tags/")}
    existing = [tag for tag, commit in tags.items() if commit == sha and NIGHTLY_RE.match(tag)]
    if existing:
        print(f"{sha} is already tagged {existing[-1]}.")
        return
    if refs.get("refs/heads/nightly") != sha:
        print(f"nightly has moved on from {sha}. The newer commit gets the tag.")
        return
    tag = next_tag(base, tags)
    git("push", remote, f"{sha}:refs/tags/{tag}")
    print(f"Created {tag} at {sha}.")


if __name__ == "__main__":
    main()
