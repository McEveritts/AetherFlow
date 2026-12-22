"""Static guard: GitHub release JSON must never reach an exec'd command's env or argv.

Linux caps one environment string or argv string at MAX_ARG_STRLEN (128 KiB). Release JSON
regularly exceeds that (Emby's is ~180 KB), and once it does every command started with it in
its environment or argv fails with E2BIG ("Argument list too long"). Pass it on stdin
(`<<< "$X_RELEASE_JSON"`) or with `download_file_with_release_json`, which hands
`download_file` a private temp file through AF_RELEASE_JSON_FILE.

The scan is deliberately simple and line-based (continuations joined, heredoc bodies and
comment lines skipped). It flags four shapes:
  a) `RELEASE_JSON=<value> cmd ...`           prefix assignment, exported for the call;
  b) `NAME="$X_RELEASE_JSON" cmd ...`         any env prefix (or `env NAME=...`) carrying release JSON;
  c) `python3|jq|curl|... "$X_RELEASE_JSON"`  release JSON as a command-line argument;
  d) `export|declare -x|local -x ...RELEASE_JSON`  release JSON exported for every later command.
Known limit: an argument on the closing line of a multi-line `python3 -c '...'` is not tied
back to its command; keep release JSON on stdin there too.
"""

from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[1]

_VALUE = r'(?:"(?:[^"\\]|\\.)*"|\'[^\']*\'|[^\s;&|<>()"\']+)'
_ASSIGN = rf'[A-Za-z_][A-Za-z0-9_]*=(?:{_VALUE})?'
_ASSIGN_WORD = re.compile(rf'(?:(?<=\s)|^)(?P<name>[A-Za-z_][A-Za-z0-9_]*)=(?P<value>{_VALUE})?')
# Assignment words in command position followed by a command word = env prefix for that command.
_ENV_PREFIX = re.compile(
    rf'(?:^|[;&|!({{`]|\b(?:then|do|else|elif|if|while|until|time)\b)\s*'
    rf'(?P<assigns>(?:{_ASSIGN}\s+)+)(?P<cmd>(?![A-Za-z_][A-Za-z0-9_]*=)[A-Za-z0-9_./-][^\s;&|]*)'
)
_RELEASE_JSON_NAME = re.compile(r'(?i)^(?:[a-z0-9_]*_)?release_json$')
_RELEASE_JSON_REF = re.compile(r'(?i)\$\{?(?:[a-z0-9_]*_)?release_json\b')
_ARGV_TRANSPORT = re.compile(
    r'(?i)(?:^|[\s;&|(`!])(?:python3?|jq|curl|node|perl|ruby|env|xargs)\b[^|;&]*?'
    r'\$\{?(?:[a-z0-9_]*_)?release_json\b'
)
_ENV_COMMAND = re.compile(r'(?:^|[\s;&|(`!])env\b(?P<rest>[^;&|]*)')
_EXPORT = re.compile(
    r'(?:^|[;&|!({`]|\b(?:then|do|else)\b)\s*(?P<cmd>export|declare|typeset|local|readonly)'
    r'(?P<opts>(?:\s+[-+][A-Za-z]+)*)(?P<args>\s+[^;&|]*)'
)
# Exported names ending in release_json, or exported values that are a release-JSON variable.
_EXPORTED_RELEASE_JSON = re.compile(
    r'(?i)(?:^|\s)(?:[a-z0-9_]*_)?release_json(?:[=\s]|$)'
    r'|=["\']?\$\{?(?:[a-z0-9_]*_)?release_json\b'
)


def _carries_release_json(assignments):
    """Yield a rule letter for each NAME=value word that puts release JSON in a command's env."""
    for word in _ASSIGN_WORD.finditer(assignments):
        if word.group("name") == "RELEASE_JSON":
            yield "a"
        elif _RELEASE_JSON_NAME.match(word.group("name")) or _RELEASE_JSON_REF.search(word.group("value") or ""):
            yield "b"
_HERE_STRING = re.compile(r'<<<\s*(?:"(?:[^"\\]|\\.)*"|\'[^\']*\'|\S+)')
_HEREDOC = re.compile(r'<<(?!<)(-?)\s*([\'"]?)([A-Za-z_][A-Za-z0-9_]*)\2')
_NOT_COMMANDS = {"then", "do", "else", "fi", "done", "esac", "in"}


def scan_text(text):
    """Return [(line_number, rule, line)] for unsafe release-JSON transports in shell text."""
    hits = []
    lines = text.splitlines()
    index = 0
    heredoc = None
    while index < len(lines):
        start = index + 1
        line = lines[index]
        index += 1
        if heredoc is not None:
            strip_tabs, delimiter = heredoc
            if (line.lstrip("\t") if strip_tabs else line) == delimiter:
                heredoc = None
            continue
        while line.endswith("\\") and index < len(lines):
            line = line[:-1] + " " + lines[index]
            index += 1
        if line.lstrip().startswith("#"):
            continue
        opener = _HEREDOC.search(line)
        if opener:
            heredoc = (opener.group(1) == "-", opener.group(3))
        code = _HERE_STRING.sub(" ", line)
        for match in _ENV_PREFIX.finditer(code):
            if match.group("cmd") in _NOT_COMMANDS:
                continue
            hits.extend((start, rule, line.strip()) for rule in _carries_release_json(match.group("assigns")))
        for match in _ENV_COMMAND.finditer(code):
            # `env` passes NAME=value words (after any options) into the command's environment.
            if any(_carries_release_json(match.group("rest"))):
                hits.append((start, "b", line.strip()))
        if _ARGV_TRANSPORT.search(code):
            hits.append((start, "c", line.strip()))
        for match in _EXPORT.finditer(code):
            options = match.group("opts").split()
            exported = match.group("cmd") == "export" and "-n" not in options
            exported = exported or any(o.startswith("-") and "x" in o for o in options)
            if exported and _EXPORTED_RELEASE_JSON.search(match.group("args")):
                hits.append((start, "d", line.strip()))
    return hits


def _is_shell_script(path):
    if path.suffix == ".sh" or path.name.startswith(("installpackage-", "removepackage-")):
        return True
    try:
        with path.open("rb") as handle:
            first = handle.readline()
    except OSError:
        return False
    return first.startswith(b"#!") and b"sh" in first


def guarded_files(root=ROOT):
    files = [p for p in sorted((root / "packages").rglob("*")) if p.is_file() and _is_shell_script(p)]
    template = root / "docs" / "installpackage-template.sh"
    if template.is_file():
        files.append(template)
    return files


def scan_tree(root=ROOT):
    violations = []
    for path in guarded_files(root):
        text = path.read_text(encoding="utf-8", errors="replace")
        for line_number, rule, line in scan_text(text):
            violations.append(f"{path.relative_to(root)}:{line_number}: [{rule}] {line}")
    return violations


UNSAFE = {
    # Shapes released in v4.1.0 installers and helpers.
    'RELEASE_JSON="$EMBY_RELEASE_JSON" af_logged download_file "$EMBY_URL" "$TMP_DEB"': "a",
    'if ! RELEASE_JSON="$PNGX_RELEASE_JSON" af_logged download_file "$PNGX_URL" "$TMP_XZ"; then': "a",
    'RELEASE_JSON="" af_logged download_file "$NE_URL" "$TMP_NE"': "a",
    '    RELEASE_JSON="${metadata:-}" download_file "$url" "$output" "$app" "${digest#sha256:}"': "a",
    'if ! RELEASE_JSON="$CS_RELEASE_JSON" af_logged verify_download_sha256 "$TMP_TAR" "$PACKAGE_NAME" "$URL"; then': "a",
    'ASSET_META="$(AF_RELEASE_JSON="$RELEASE_JSON" python3 -I - "$ASSET" "$REPO" <<\'PYEOF\'': "b",
    'LOG=1 META="${X_RELEASE_JSON}" helper --flag': "b",
    'RELEASE_INFO="$(python3 - "$RELEASE_JSON" "$ASSET_SUFFIX" <<\'PYEOF\'': "c",
    'jq -n --argjson release "$APP_RELEASE_JSON" \'.release.tag_name\'': "c",
    'RELEASE_JSON="$X" \\\n    af_logged download_file "$URL" "$DEST"': "a",
    'env RELEASE_JSON="$X" af_logged download_file "$URL" "$DEST"': "b",
    'META="$release_json" python3 -I - "$URL"': "b",
    'python3 -I -c "import sys" "$release_json"': "c",
    'export RELEASE_JSON="$EMBY_RELEASE_JSON"': "d",
    'export APP_RELEASE_JSON': "d",
    'declare -x RELEASE_JSON="$X"': "d",
    'local -rx X_RELEASE_JSON="$1"': "d",
    # Re-audit gaps: a later prefix word, env options, lowercase names, exported values.
    'RELEASE_JSON="$X" FOO=1 download_file "$U" "$D"': "a",
    'FOO=1 META="$X_RELEASE_JSON" BAR=2 helper': "b",
    'env META="$release_json" python3 -I -': "b",
    'env -u PYTHONPATH RELEASE_JSON="$X" cmd': "b",
    'env FOO="a b" RELEASE_JSON="$X" cmd': "b",
    'env helper "$RELEASE_JSON"': "c",
    'export release_json="$X"': "d",
    'export META="$RELEASE_JSON"': "d",
    'declare -gx META=${X_RELEASE_JSON}': "d",
}
SAFE = [
    'af_logged download_file_with_release_json "$EMBY_RELEASE_JSON" "$EMBY_URL" "$TMP_DEB"',
    'if ! af_logged download_file_with_release_json "$PNGX_RELEASE_JSON" "$PNGX_URL" "$TMP_XZ"; then',
    'AF_RELEASE_JSON_FILE="$tmp" download_file "$@" || rc=$?',
    'local +x RELEASE_JSON=""',
    'local release_metadata="${RELEASE_JSON:-}" release_repository release_tag',
    'RELEASE_JSON="$(af_github_curl -fsSL --max-time 60 "https://api.github.com/repos/${REPO}/releases/latest")"',
    'X_RELEASE_JSON="$(af_github_latest_release_json "owner/repo" "$PATTERN")"',
    "' \"$EMBY_ARCH\" \"$EMBY_TAG_PATTERN\" <<< \"$EMBY_RELEASE_JSON\")\"",
    'VERSION="$(python3 -I -c \'import json, sys; print(json.load(sys.stdin)["tag_name"])\' <<< "$X_RELEASE_JSON")"',
    "LATEST_TAG=\"$(echo \"${DUP_RELEASE_JSON}\" | jq -r '.tag_name // empty' || true)\"",
    "SELECTION=\"$(printf '%s\\n' \"$TAG_RELEASE_JSON\" | listenarr_select_release \"$ARCH\")\"",
    "# RELEASE_JSON=\"$X\" af_logged download_file  (comment)",
    "python3 -I - <<'PYEOF'\nAF=\"$RELEASE_JSON\" foo\nrelease = os.environ['X'] + \"$X_RELEASE_JSON\"\nPYEOF",
    'if [[ -z "$X_RELEASE_JSON" ]]; then',
    'export -n RELEASE_JSON 2>/dev/null || true',
    'while [[ -v RELEASE_JSON ]]; do unset -v RELEASE_JSON 2>/dev/null || break; done',
    'declare -p RELEASE_JSON >/dev/null 2>&1 || break',
    'unset -v RELEASE_JSON 2>/dev/null || break',
    'local release_json="$1" tmp_dir="" tmp="" layer',
    'export TAG="$(jq -r .tag_name <<< "$X_RELEASE_JSON")"',
    'export AF_RELEASE_JSON_FILE="$tmp"',
    'env -u RELEASE_JSON cmd',
    'FOO=1 BAR=2',
    'export AF_RELEASE_JSON_FILE',
    "builtin printf '%s' \"$release_json\" >| \"$tmp\" || return 1",
    'download_file_with_release_json "$release_json" "$url" "$destination"',
]


class ReleaseJsonTransportGuardTests(unittest.TestCase):
    def test_repository_never_passes_release_json_through_env_or_argv(self):
        violations = scan_tree()
        self.assertEqual(
            violations, [],
            "Release JSON must not be passed through a command's environment or argv "
            "(E2BIG over 128 KiB). Use download_file_with_release_json or <<<:\n" + "\n".join(violations),
        )

    def test_guard_scans_shared_helpers_installers_and_template(self):
        relative = {str(path.relative_to(ROOT)) for path in guarded_files()}
        for expected in ("packages/lib/state_downloads.sh", "packages/lib/state_restore.sh", "packages/youtube-common.sh",
                         "packages/package/install/installpackage-emby", "docs/installpackage-template.sh"):
            self.assertIn(expected, relative)

    def test_flags_unsafe_shapes(self):
        for snippet, rule in UNSAFE.items():
            with self.subTest(snippet=snippet):
                self.assertIn(rule, [hit[1] for hit in scan_text(snippet)])

    def test_allows_safe_shapes(self):
        for snippet in SAFE:
            with self.subTest(snippet=snippet):
                self.assertEqual(scan_text(snippet), [])


if __name__ == "__main__":
    unittest.main()
