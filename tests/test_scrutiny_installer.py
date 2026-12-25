#!/usr/bin/env python3
"""Scrutiny: its hourly collector runs as root, so nobody but root may change the folder it starts from."""

from __future__ import annotations

import unittest

from test_tailremote_installer import STUBS, FakeHost


class ScrutinyHost(FakeHost):
    app = "scrutiny"
    unit = "scrutiny"
    repo = "AnalogJ/scrutiny"
    stubs = STUBS + r'''
download_file() {
    local name="${1##*/}" files
    files="$(mktemp -d "$FAKE_ROOT/state/files.XXXXXX")"
    mkdir "$files/release"
    printf '#!/bin/sh\n' | tee "$files/release/influxd" > "$files/release/index.html"
    case "$name" in
        *.tar.gz) tar -C "$files" -czf "$2" release ;;
        *) cp "$files/release/influxd" "$2" ;;
    esac
}
curl() { case "$*" in *127.0.0.1*) [[ -e "$FAKE_ROOT/state/running" ]] ;; *) command curl "$@" ;; esac; }
'''


class ScrutinyInstallerTests(unittest.TestCase):
    def test_what_root_runs_every_hour_belongs_to_root(self):
        host = ScrutinyHost(self)
        host.path("opt").mkdir()
        app = str(host.path("opt/scrutiny"))
        for action in ("install", "update"):
            with self.subTest(action):
                result = host.run(action, HOME=str(host.root), AF_APP_PORT=str(host.port), AF_ALLOW_TMPFS_SCRATCH="1")
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                owners = [call[2] for call in host.calls("chown") if app in call]
                self.assertEqual(owners, ["root:root"])
                collector = host.path("etc/systemd/system/scrutiny-collector.service").read_text()
                self.assertIn(f"User=root\nExecStart={app}/bin/", collector)
                # The dashboard runs as the app's account, which can't write in the program folder any more.
                dashboard = host.path("etc/systemd/system/scrutiny.service").read_text()
                self.assertIn("User=scrutiny\n", dashboard)
                self.assertIn(f"WorkingDirectory={host.root}/var/lib/scrutiny\n", dashboard)


if __name__ == "__main__":
    unittest.main()
