"""Execute catalog lifecycle entry points with synthetic releases and isolated paths."""
import contextlib
import gzip
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import threading
import unittest
from unittest import mock
import urllib.error
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from installer_test_helpers import common_functions, mock_rutorrent_backend, read_common_sh_source


CATALOG_APPS = (
    "plex", "jellyfin", "emby", "sonarr", "radarr", "lidarr", "readarr", "prowlarr",
    "bazarr", "overseerr", "ombi", "maintainerr", "tautulli", "jackett", "flaresolverr",
    "navidrome", "threadfin", "qbittorrent", "deluge", "transmission", "sabnzbd", "nzbget",
    "flood", "autobrr", "qui", "nextcloud", "syncthing", "filebrowser", "wireguard",
    "tailscale", "pihole", "fail2ban", "vaultwarden", "grafana", "prometheus", "netdata",
    "uptimekuma", "homeassistant", "jellyseerr", "adguardhome", "rtorrent", "rutorrent",
    "rclone", "mergerfs", "cloudplow", "unpackerr", "autoscan", "recyclarr", "audiobookshelf",
    "kavita", "calibreweb", "librespeed", "thelounge", "znc", "scrutiny", "paperless-ngx",
    "n8n", "palate", "gitea", "gitea-pages", "organizr", "dispatcharr", "duplicati", "filebot", "listenarr",
    "notifiarr", "novnc", "kasmvnc", "mcvnc", "pyload", "quassel", "requestrr", "seedcross",
    "unmanic", "xrdp", "x2go", "piped", "invidious", "outlinevpn", "mopidy", "silo", "mchub",
    "mylar3",
    "upsnap",
    "stash",
    "trilium",
    "ntfy",
    "miniflux",
    "photoprism",
    "open-webui",
    "metube",
    "gokapi",
    "vikunja",
    "memos",
    "code-server",
    "ollama",
    "kiwix",
    "mediamtx",
    "owncast",
    "goaccess",
    "bookstack",
    "radicale",
    "nodered",
    "sshwifty",
)
CATALOG = {entry["name"]: entry for entry in json.loads((ROOT / "config/packages.json").read_text())}
PORT_CONFIG_EXPECTATIONS = {
    "plex": (("commands.jsonl", r"http://127\.0\.0\.1:{port}/identity"),),
    "jellyfin": (("etc/jellyfin/network.xml", r"<InternalHttpPort>{port}</InternalHttpPort>"),),
    "emby": (("var/lib/emby/config/system.xml", r"<HttpServerPortNumber>{port}</HttpServerPortNumber>"),),
    "sonarr": (("var/lib/sonarr/config.xml", r"<Port>{port}</Port>"),),
    "radarr": (("var/lib/radarr/config.xml", r"<Port>{port}</Port>"),),
    "lidarr": (("var/lib/lidarr/config.xml", r"<Port>{port}</Port>"),),
    "readarr": (("var/lib/readarr/config.xml", r"<Port>{port}</Port>"),),
    "prowlarr": (("var/lib/prowlarr/config.xml", r"<Port>{port}</Port>"),),
    "bazarr": (("var/lib/bazarr/config/config.yaml", r"(?m)^\s*port:\s*{port}\s*$"),),
    "overseerr": (("etc/systemd/system/overseerr.service", r"(?m)^Environment=PORT={port}$"),),
    "ombi": (("etc/systemd/system/ombi.service", r"http://[^\s]+:{port}\b"),),
    "maintainerr": (("etc/systemd/system/af-maintainerr.service", r"(?m)^Environment=UI_PORT={port}$"),),
    "tautulli": (("var/lib/tautulli/config.ini", r"(?m)^http_port\s*=\s*{port}\s*$"),),
    "jackett": (("var/lib/jackett/Jackett/ServerConfig.json", r"\"Port\"\s*:\s*{port}\b"),),
    "flaresolverr": (("etc/systemd/system/flaresolverr.service", r"(?m)^Environment=PORT={port}$"),),
    "navidrome": (("var/lib/navidrome/navidrome.toml", r"(?m)^Port\s*=\s*{port}\s*$"),),
    "mopidy": (
        ("etc/mopidy/mopidy.conf", r"(?ms)^\[http\]\n(?:(?!^\[).)*^port = {port}$"),
        ("etc/mopidy/mopidy.conf", r"(?ms)^\[http\]\n(?:(?!^\[).)*^hostname = 127\.0\.0\.1$"),
        ("etc/mopidy/mopidy.conf", r"(?ms)^\[mpd\]\n(?:(?!^\[).)*^hostname = 127\.0\.0\.1$"),
    ),
    "threadfin": (
        ("etc/systemd/system/threadfin.service", r"-port={port}\b"),
        ("etc/systemd/system/threadfin.service", r"-bind=(?:0\.0\.0\.0|127\.0\.0\.1)\b"),
    ),
    "qbittorrent": (("var/lib/qbittorrent/.config/qBittorrent/qBittorrent.conf", r"(?m)^WebUI\\Port\s*=\s*{port}\s*$"),),
    "deluge": (("var/lib/deluge/.config/deluge/web.conf", r"\"port\"\s*:\s*{port}\b"),),
    "transmission": (
        ("var/lib/transmission-daemon/.config/transmission-daemon/settings.json", r"\"rpc-port\"\s*:\s*{port}\b"),
        ("var/lib/transmission-daemon/.config/transmission-daemon/settings.json", r"\"rpc-bind-address\"\s*:\s*\"(?:0\.0\.0\.0|127\.0\.0\.1)\""),
        ("var/lib/transmission-daemon/.config/transmission-daemon/settings.json", r"\"rpc-host-whitelist-enabled\"\s*:\s*(?:true|false)"),
        ("var/lib/transmission-daemon/.config/transmission-daemon/settings.json", r"\"rpc-whitelist-enabled\"\s*:\s*(?:true|false)"),
        ("var/lib/transmission-daemon/.config/transmission-daemon/settings.json", r"\"rpc-whitelist\"\s*:\s*\"[^\"]*127\.0\.0\.1[^\"]*\""),
    ),
    "sabnzbd": (("var/lib/sabnzbd/sabnzbd.ini", r"(?m)^port\s*=\s*{port}\s*$"),),
    "nzbget": (("var/lib/nzbget/nzbget.conf", r"(?m)^ControlPort\s*=\s*{port}\s*$"),),
    "flood": (("etc/systemd/system/flood.service", r"--port {port}\b"),),
    "autobrr": (("var/lib/autobrr/config.toml", r"(?m)^port\s*=\s*{port}\s*$"),),
    "qui": (("var/lib/qui/config.toml", r"(?m)^port\s*=\s*{port}\s*$"),),
    "nextcloud": (("etc/apache2/conf-available/aetherflow-nextcloud-listen.conf", r"(?m)^Listen 127\.0\.0\.1:{port}$"),),
    "syncthing": (("etc/systemd/system/syncthing.service", r"--gui-address=(?:0\.0\.0\.0|127\.0\.0\.1):{port}\b"),),
    "filebrowser": (("commands.jsonl", r"\"config\", \"set\"[^\n]*\"--address\", \"(?:0\.0\.0\.0|127\.0\.0\.1)\"[^\n]*\"--port\", \"{port}\"(?:[^\n]*\"--minimum-password-length\", \"(?:1|12)\")?"),),
    "wireguard": (("etc/wireguard/wg0.conf", r"(?m)^ListenPort\s*=\s*51820\s*$"),),
    "tailscale": (("etc/sysctl.d/99-tailscale.conf", r"(?m)^net\.ipv4\.ip_forward=1$"),),
    "pihole": (("etc/lighttpd/external.conf", r"server\.port\s*:?=\s*{port}\b"),),
    "fail2ban": (("etc/fail2ban/jail.d/10-aetherflow.local", r"(?ms)\[sshd\].*?enabled\s*=\s*true"),),
    "vaultwarden": (
        ("etc/vaultwarden/vaultwarden.env", r"(?m)^ROCKET_PORT={port}$"),
        ("etc/vaultwarden/vaultwarden.env", r"(?m)^ROCKET_ADDRESS=(?:0\.0\.0\.0|127\.0\.0\.1)$"),
    ),
    "grafana": (("etc/grafana/grafana.ini", r"(?m)^http_port\s*=\s*{port}\s*$"),),
    "prometheus": (("etc/systemd/system/prometheus.service", r"--web\.listen-address=(?:0\.0\.0\.0|127\.0\.0\.1):{port}\b"),),
    "netdata": (("etc/netdata/netdata.conf", r"(?m)^\s*default port\s*=\s*{port}\s*$"),),
    "uptimekuma": (("etc/systemd/system/uptime-kuma.service", r"(?m)^Environment=UPTIME_KUMA_PORT={port}$"),),
    "homeassistant": (("home/homeassistant/.homeassistant/configuration.yaml", r"(?m)^\s*server_port:\s*{port}\s*$"),),
    "jellyseerr": (("etc/systemd/system/jellyseerr.service", r"(?m)^Environment=PORT={port}$"),),
    "adguardhome": (("opt/AdGuardHome/AdGuardHome.yaml", r"address:\s*127\.0\.0\.1:{port}\b"),),
    "rtorrent": (("etc/systemd/system/rtorrent.service", r"rtorrent -n -o import=[^\n]*/var/lib/rtorrent/\.rtorrent\.rc"),),
    "rutorrent": (("etc/apache2/sites-available/rutorrent.conf", r"<VirtualHost 127\.0\.0\.1:{port}>"),),
    "rclone": (("etc/systemd/system/rclone.service", r"--rc-addr=(?:0\.0\.0\.0|127\.0\.0\.1):{port}\b"),),
    "mergerfs": (("etc/systemd/system/mergerfs.service", r"mergerfs -o defaults,allow_other,use_ino,category\.create=epmfs"),),
    "cloudplow": (("etc/systemd/system/cloudplow.service", r"cloudplow/cloudplow\.py run"),),
    "unpackerr": (("etc/systemd/system/unpackerr.service", r"unpackerr --config [^\n]*/etc/unpackerr/unpackerr\.conf"),),
    "autoscan": (("etc/autoscan/config.yml", r"(?m)^port:\s*{port}\s*$"),),
    "recyclarr": (("etc/systemd/system/recyclarr.timer", r"(?m)^OnCalendar=\*-\*-\* 04:00:00$"), ("etc/systemd/system/recyclarr.service", r"(?m)^ExecStart=[^\n]*/usr/local/bin/recyclarr sync(?: --config [^\n]*/var/lib/recyclarr/recyclarr\.yml)?$")),
    "audiobookshelf": (("etc/systemd/system/audiobookshelf.service", r"(?:PORT=|--port[= ]){port}\b"),),
    "kavita": (("etc/systemd/system/kavita.service", r"http://[^\s]+:{port}\b"),),
    "calibreweb": (("etc/systemd/system/calibreweb.service", r"(?m)^Environment=CALIBRE_PORT={port}$"),),
    "librespeed": (("opt/librespeed/settings.toml", r"(?m)^\s*listen_port\s*=\s*{port}\s*$"),),
    "thelounge": (("var/lib/thelounge/config.js", r"(?m)^\s*port:\s*{port}\b"),),
    "znc": (("var/lib/znc/configs/znc.conf", r"(?m)^\s*Port\s*=\s*{port}\s*$"),),
    "scrutiny": (("etc/scrutiny/scrutiny.yaml", r"(?m)^\s*port:\s*{port}\s*$"),),
    "paperless-ngx": (("etc/systemd/system/paperless-webserver.service", r"gunicorn -b 127\.0\.0\.1:{port}\b"),),
    "n8n": (("etc/systemd/system/n8n.service", r"(?m)^Environment=N8N_PORT={port}$"),),
    "palate": (("etc/palate/palate.env", r"(?m)^PORT={port}$"),),
    "gitea": (("etc/gitea/app.ini", r"(?m)^HTTP_PORT\s*=\s*{port}\s*$"),),
    "gitea-pages": (("etc/gitea-pages/gitea-pages.env", r"(?m)^GITEA_PAGES_ADDR=127\.0\.0\.1:{port}$"),),
    "mchub": (("etc/mchub/mchub.env", r"(?m)^MCHUB_BIND=127\.0\.0\.1:{port}$"),),
    "organizr": (("etc/apache2/conf-available/aetherflow-organizr-listen.conf", r"(?m)^Listen 127\.0\.0\.1:{port}$"),),
    "dispatcharr": (("etc/dispatcharr/dispatcharr.env", r"(?m)^DISPATCHARR_PORT={port}$"),),
    "duplicati": (("etc/duplicati/duplicati.env", r"(?m)^DUPLICATI_PORT={port}$"),),
    "filebot": (("var/lib/filebot/filebot-node.env", r"(?m)^FILEBOT_NODE_HTTP_PORT={port}$"),),
    "listenarr": (("etc/systemd/system/listenarr.service", r"http://[^\s]+:{port}\b"),),
    "notifiarr": (("etc/notifiarr/notifiarr.conf", r"bind_addr\s*=\s*\"[^\"]*:{port}\""),),
    "novnc": (("etc/systemd/system/novnc.service", r"(?:0\.0\.0\.0|127\.0\.0\.1):{port} 127\.0\.0\.1:5901"),),
    "kasmvnc": (("var/lib/kasmvnc/.vnc/kasmvnc.yaml", r"(?m)^\s*websocket_port:\s*{port}\s*$"),),
    "mcvnc": (("etc/mcvnc/mcvnc.env", r"(?m)^MCVNC_BIND=127\.0\.0\.1:{port}$"),),
    "pyload": (("var/lib/pyload/settings/pyload.cfg", r"(?m)^\s*int port\s*:\s*\"Port\"\s*=\s*{port}\s*$"),),
    "quassel": (("etc/default/quasselcore", r"(?m)^PORT\s*=\s*\"4242\"$"),),
    "requestrr": (("etc/systemd/system/requestrr.service", r"http://[^\s]+:{port}\b"),),
    "seedcross": (("opt/seedcross/start-seedcross.sh", r"--bind 127\.0\.0\.1:{port}\b"),),
    "unmanic": (("var/lib/unmanic/.unmanic/config/settings.json", r"\"ui_port\"\s*:\s*{port}\b"),),
    "xrdp": (("etc/xrdp/startwm.sh", r"(?m)^exec dbus-run-session -- startxfce4$"),),
    "mylar3": (
        ("etc/mylar3/config.ini", r"(?ms)^\[Interface\]\n(?:(?!^\[).)*^http_port\s*=\s*{port}\s*$"),
        ("etc/mylar3/config.ini", r"(?ms)^\[Interface\]\n(?:(?!^\[).)*^http_host\s*=\s*127\.0\.0\.1\s*$"),
        ("etc/systemd/system/af-mylar3.service", r"--port {port}\b"),
    ),
    "x2go": (("commands.jsonl", r"\"systemctl\", \"enable\", \"--now\", \"x2goserver\.service\""),),
    "piped": (("etc/piped/httpd.conf", r"(?m)^Listen 127\.0\.0\.1:{port}$"),),
    "invidious": (("etc/invidious/config.yml", r"(?m)^port:\s*{port}\s*$"),),
    "upsnap": (("etc/upsnap/upsnap.env", r"(?m)^UPSNAP_HTTP_LISTEN=127\.0\.0\.1:{port}$"),),
    "stash": (
        ("etc/stash/stash.env", r"(?m)^STASH_PORT={port}$"),
        ("etc/stash/stash.env", r"(?m)^STASH_HOST=127\.0\.0\.1$"),
        ("var/lib/stash/config.yml", r"(?m)^port:\s*{port}\s*$"),
    ),
    "trilium": (
        ("etc/trilium/config.ini", r"(?ms)^\[Network\]\n(?:(?!^\[).)*^host=127\.0\.0\.1$"),
        ("etc/trilium/config.ini", r"(?ms)^\[Network\]\n(?:(?!^\[).)*^port={port}$"),
    ),
    "outlinevpn": (
        ("etc/outlinevpn/outlinevpn.env", r"(?m)^SB_API_PORT=28441$"),
        ("var/lib/outlinevpn/shadowbox_server_config.json", r"\"portForNewAccessKeys\": 28442\b"),
    ),
    "silo": (
        ("etc/silo/silo.env", r"(?m)^PORT={port}$"),
        ("etc/silo/silo.env", r"(?m)^JF_PORT=8091$"),
        ("etc/silo/silo.env", r"(?m)^ABS_PORT=13379$"),
        ("etc/silo/silo.env", r"(?m)^POSTGRES_TUNE=off$"),
    ),
    "ntfy": (("etc/ntfy/server.yml", r'(?m)^listen-http:\s*"127\.0\.0\.1:{port}"\s*$'), ("etc/ntfy/server.yml", r'(?m)^auth-default-access:\s*"deny-all"\s*$')),
    "miniflux": (("etc/miniflux/miniflux.conf", r"(?m)^LISTEN_ADDR=127\.0\.0\.1:{port}$"),),
    "photoprism": (("etc/photoprism/photoprism.env", r"(?m)^PHOTOPRISM_HTTP_PORT={port}$"), ("etc/photoprism/photoprism.env", r"(?m)^PHOTOPRISM_HTTP_HOST=127\.0\.0\.1$")),
    "open-webui": (("etc/open-webui/open-webui.env", r"(?m)^PORT={port}$"), ("etc/open-webui/open-webui.env", r"(?m)^HOST=127\.0\.0\.1$")),
    "metube": (("etc/metube/metube.env", r"(?m)^PORT={port}$"), ("etc/metube/metube.env", r"(?m)^HOST=127\.0\.0\.1$")),
    "gokapi": (("var/lib/gokapi/config/config.json", r'"Port"\s*:\s*"127\.0\.0\.1:{port}"'), ("etc/gokapi/gokapi.env", r"(?m)^GOKAPI_PORT={port}$")),
    "vikunja": (("etc/vikunja/config.yml", r'(?m)^\s+interface:\s*"127\.0\.0\.1:{port}"\s*$'), ("etc/vikunja/config.yml", r"(?m)^\s+enableregistration:\s*false\s*$")),
    "memos": (("etc/memos/memos.env", r"(?m)^MEMOS_PORT={port}$"), ("etc/memos/memos.env", r"(?m)^MEMOS_ADDR=127\.0\.0\.1$")),
    "code-server": (("etc/code-server/config.yaml", r'(?m)^\s*bind-addr:\s*["\']?127\.0\.0\.1:{port}["\']?\s*$'), ("etc/code-server/config.yaml", r"(?m)^\s*auth:\s*password\s*$")),
    "ollama": (("etc/ollama/ollama.env", r"(?m)^OLLAMA_HOST=127\.0\.0\.1:11434$"),),
    "kiwix": (
        ("etc/systemd/system/af-kiwix.service", r"--address=127\.0\.0\.1 --port={port} --library --monitorLibrary"),
        ("etc/kiwix/kiwix.env", r"(?m)^KIWIX_LIBRARY_DIR=.+/var/lib/kiwix/zim$"),
    ),
    "mediamtx": (
        ("etc/mediamtx/mediamtx.yml", '(?m)^hlsAddress:\\s*[\'\\"]?127\\.0\\.0\\.1:{port}[\'\\"]?\\s*$'),
        ("etc/mediamtx/mediamtx.yml", '(?m)^apiAddress:\\s*[\'\\"]?127\\.0\\.0\\.1:8502[\'\\"]?\\s*$'),
        ("etc/mediamtx/mediamtx.yml", '(?m)^rtspAddress:\\s*[\'\\"]?127\\.0\\.0\\.1:8554[\'\\"]?\\s*$'),
        ("etc/mediamtx/mediamtx.yml", '(?m)^rtmpAddress:\\s*[\'\\"]?127\\.0\\.0\\.1:1936[\'\\"]?\\s*$'),
        ("etc/mediamtx/mediamtx.yml", '(?m)^srtAddress:\\s*[\'\\"]?127\\.0\\.0\\.1:8890[\'\\"]?\\s*$'),
    ),
    "owncast": (
        ("etc/systemd/system/af-owncast.service", r"-webserverip 127\.0\.0\.1 -webserverport {port}\b"),
        ("etc/owncast/owncast.env", r"(?m)^AF_OWNCAST_WEB_PORT={port}$"),
        ("etc/owncast/owncast.env", r"(?m)^AF_OWNCAST_RTMP_PORT=1935$"),
    ),
    "goaccess": (
        ("etc/apache2/conf-available/aetherflow-goaccess-listen.conf", r"(?m)^Listen 127\.0\.0\.1:{port}$"),
        ("etc/apache2/sites-available/aetherflow-goaccess-backend.conf", r"(?m)^<VirtualHost 127\.0\.0\.1:{port}>$"),
        ("etc/apache2/sites-available/aetherflow-goaccess-backend.conf", r"(?m)^\s*ProxyPass /ws ws://127\.0\.0\.1:8511/$"),
        ("etc/systemd/system/af-goaccess.service", r"(?m)^Environment=AF_GOACCESS_HTTP_PORT={port}$"),
        ("etc/systemd/system/af-goaccess.service", r"--addr=127\.0\.0\.1 --port=8511\b"),
    ),
    "bookstack": (
        ("etc/apache2/conf-available/aetherflow-bookstack-listen.conf", r"(?m)^Listen 127\.0\.0\.1:{port}$"),
    ),
    "radicale": (
        ("etc/radicale/config", r"(?ms)^\[server\]\n(?:(?!^\[).)*^hosts\s*=\s*127\.0\.0\.1:{port}\s*$"),
        ("etc/radicale/config", r"(?ms)^\[auth\]\n(?:(?!^\[).)*^type\s*=\s*htpasswd\s*$"),
        ("etc/radicale/config", r"(?ms)^\[auth\]\n(?:(?!^\[).)*^htpasswd_encryption\s*=\s*bcrypt\s*$"),
    ),
    "nodered": (
        ("etc/nodered/aetherflow-settings.json", r'\"uiPort\"\s*:\s*{port}\b'),
        ("etc/nodered/aetherflow-settings.json", r'\"uiHost\"\s*:\s*\"127\.0\.0\.1\"'),
    ),
    "sshwifty": (
        ("etc/sshwifty/sshwifty.conf.json", r'"ListenInterface"\s*:\s*"127\.0\.0\.1"'),
        ("etc/sshwifty/sshwifty.conf.json", r'"ListenPort"\s*:\s*{port}\b'),
        ("etc/sshwifty/sshwifty.conf.json", r'"OnlyAllowPresetRemotes"\s*:\s*true\b'),
    ),
}

VERSION_RECEIPT_EXPECTATIONS = {
    "plex": ("var/lib/plexmediaserver/.af-version",), "jellyfin": ("var/lib/jellyfin/.af-version",),
    "emby": ("opt/emby-server/.af-version",), "sonarr": ("opt/Sonarr/.af-version",),
    "radarr": ("opt/Radarr/.af-version",), "lidarr": ("opt/Lidarr/.af-version",),
    "readarr": ("opt/Readarr/.af-version",), "prowlarr": ("opt/Prowlarr/.af-version",),
    "bazarr": ("opt/bazarr/.af-version",), "overseerr": ("opt/overseerr/.af-version",),
    "ombi": ("opt/Ombi/.af-version",), "maintainerr": ("opt/maintainerr/.af-version",),
    "tautulli": ("opt/Tautulli/.af-version",), "jackett": ("opt/Jackett/.af-version",),
    "flaresolverr": ("opt/flaresolverr/.af-version",), "navidrome": ("opt/navidrome/.af-version",),
    "mopidy": ("etc/mopidy/.af-version",),
    "mylar3": ("opt/mylar3/.af-version",),
    "threadfin": ("var/lib/threadfin/.af-version",), "qbittorrent": ("var/lib/qbittorrent/.af-version",),
    "deluge": ("var/lib/deluge/.af-version",), "transmission": ("var/lib/transmission-daemon/.af-version",),
    "sabnzbd": ("opt/SABnzbd/.af-version",), "nzbget": ("opt/nzbget/.af-version",),
    "flood": ("var/lib/flood/.af-version",), "autobrr": ("var/lib/autobrr/.af-version",),
    "qui": ("var/lib/qui/.af-version",), "nextcloud": ("var/www/nextcloud/.af-version",),
    "syncthing": ("var/lib/syncthing/.af-version",), "filebrowser": ("opt/filebrowser/.af-version",),
    "wireguard": ("etc/wireguard/.af-version",), "tailscale": ("var/lib/tailscale/.af-version",),
    "pihole": ("etc/pihole/.af-version",), "fail2ban": ("etc/fail2ban/.af-version",),
    "vaultwarden": ("opt/vaultwarden/.af-version",), "grafana": ("var/lib/grafana/.af-version",),
    "prometheus": ("etc/prometheus/.af-version",), "netdata": ("etc/netdata/.af-version",),
    "uptimekuma": ("opt/uptime-kuma/.af-version",), "homeassistant": ("srv/homeassistant/.af-version",),
    "jellyseerr": ("opt/jellyseerr/.af-version",), "adguardhome": ("opt/AdGuardHome/.af-version",),
    "rtorrent": ("var/lib/rtorrent/.af-version",), "rutorrent": ("var/www/rutorrent/.af-version",),
    "upsnap": ("opt/upsnap/.af-version",),
    "stash": ("opt/stash/.af-version",),
    "trilium": ("opt/trilium/.af-version",),
    "rclone": ("var/lib/rclone/.af-version",), "mergerfs": ("var/lib/mergerfs/.af-version",),
    "cloudplow": ("opt/cloudplow/.af-version",), "unpackerr": ("opt/unpackerr/.af-version",),
    "autoscan": ("opt/autoscan/.af-version",), "recyclarr": ("opt/recyclarr/.af-version",),
    "audiobookshelf": ("opt/audiobookshelf/.af-version",), "kavita": ("opt/Kavita/.af-version",),
    "calibreweb": ("opt/calibre-web/.af-version",), "librespeed": ("opt/librespeed/.af-version",),
    "thelounge": ("var/lib/thelounge/.af-version",), "znc": ("var/lib/znc/.af-version",),
    "scrutiny": ("opt/scrutiny/.af-version",), "paperless-ngx": ("opt/paperless/.af-version",),
    "n8n": ("var/lib/n8n/.af-version",), "palate": ("opt/palate/.af-version",),
    "gitea": ("var/lib/gitea/.af-version",), "gitea-pages": ("opt/gitea-pages/.af-version",), "organizr": ("var/www/organizr/.af-version",),
    "dispatcharr": ("opt/dispatcharr/.af-version",), "duplicati": ("var/lib/duplicati/.af-version",),
    "filebot": ("opt/filebot-node/.af-version", "opt/filebot/.af-version"), "listenarr": ("opt/Listenarr/.af-version",),
    "notifiarr": ("etc/notifiarr/.af-version",), "novnc": ("etc/novnc/.af-version",),
    "kasmvnc": ("var/lib/kasmvnc/.af-version",), "mcvnc": ("var/lib/mcvnc/.af-version",),
    "pyload": ("opt/pyload/.af-version",), "quassel": ("var/lib/quassel/.af-version",),
    "requestrr": ("opt/requestrr/.af-version",), "seedcross": ("opt/seedcross/.af-version",),
    "unmanic": ("opt/unmanic/.af-version",), "xrdp": ("var/lib/xrdp/.af-version",),
    "x2go": ("var/lib/x2go/.af-version",), "piped": ("opt/piped/.af-version",),
    "invidious": ("opt/invidious/.af-version",), "outlinevpn": ("opt/outlinevpn/.af-version",),
    "silo": ("opt/silo/.af-version",),
    "mchub": ("opt/mchub/.af-version",),
    "ntfy": ("opt/ntfy/.af-version",),
    "miniflux": ("opt/miniflux/.af-version",),
    "photoprism": ("opt/photoprism/.af-version",),
    "open-webui": ("opt/open-webui/.af-version",),
    "metube": ("opt/metube/.af-version",),
    "gokapi": ("opt/gokapi/.af-version",),
    "vikunja": ("opt/vikunja/.af-version",),
    "memos": ("opt/memos/.af-version",),
    "code-server": ("opt/code-server/.af-version",),
    "ollama": ("opt/ollama/.af-version",),
    "kiwix": ("opt/kiwix/.af-version",),
    "mediamtx": ("opt/mediamtx/.af-version",),
    "owncast": ("opt/owncast/.af-version",),
    "goaccess": ("var/lib/goaccess/.af-version",),
    "bookstack": ("var/www/bookstack/.af-version",),
    "radicale": ("opt/radicale/.af-version",),
    "nodered": ("opt/nodered/.af-version",),
    "sshwifty": ("opt/sshwifty/.af-version",),
}

CANONICAL_APP_STATE_SENTINELS: dict[str, tuple[str, ...]] = {
    "plex": (
        "var/lib/plex/operator-data.sentinel",
        "var/lib/plexmediaserver/operator-data.sentinel",
        "etc/plexmediaserver/operator-data.sentinel",
    ),
    "jellyfin": ("var/lib/jellyfin/operator-data.sentinel", "etc/jellyfin/operator-data.sentinel"),
    "emby": (
        "var/lib/emby/operator-data.sentinel",
        "var/lib/emby-server/operator-data.sentinel",
        "etc/emby/operator-data.sentinel",
        "etc/emby-server/operator-data.sentinel",
    ),
    "sonarr": ("var/lib/sonarr/operator-data.sentinel",),
    "radarr": ("var/lib/radarr/operator-data.sentinel",),
    "lidarr": ("var/lib/lidarr/operator-data.sentinel",),
    "readarr": ("var/lib/readarr/operator-data.sentinel",),
    "prowlarr": ("var/lib/prowlarr/operator-data.sentinel",),
    "bazarr": ("var/lib/bazarr/operator-data.sentinel",),
    "overseerr": ("var/lib/overseerr/operator-data.sentinel",),
    "ombi": ("var/lib/ombi/operator-data.sentinel",),
    "maintainerr": ("var/lib/maintainerr/operator-data.sentinel",),
    "tautulli": ("var/lib/tautulli/operator-data.sentinel",),
    "jackett": ("var/lib/jackett/operator-data.sentinel",),
    "flaresolverr": ("var/lib/flaresolverr/operator-data.sentinel",),
    "navidrome": ("var/lib/navidrome/operator-data.sentinel",),
    "mopidy": ("var/lib/mopidy/operator-data.sentinel", "etc/mopidy/operator-data.sentinel"),
    "threadfin": ("var/lib/threadfin/operator-data.sentinel",),
    "qbittorrent": ("var/lib/qbittorrent/operator-data.sentinel",),
    "deluge": ("var/lib/deluge/operator-data.sentinel",),
    "transmission": (
        "var/lib/transmission/operator-data.sentinel",
        "var/lib/transmission-daemon/operator-data.sentinel",
        "etc/transmission-daemon/operator-data.sentinel",
    ),
    "sabnzbd": ("var/lib/sabnzbd/operator-data.sentinel",),
    "nzbget": ("var/lib/nzbget/operator-data.sentinel",),
    "flood": ("var/lib/flood/operator-data.sentinel",),
    "autobrr": ("var/lib/autobrr/operator-data.sentinel",),
    "qui": ("var/lib/qui/operator-data.sentinel",),
    "nextcloud": ("var/lib/nextcloud/operator-data.sentinel",),
    "syncthing": ("var/lib/syncthing/operator-data.sentinel",),
    "filebrowser": (
        "var/lib/filebrowser/operator-data.sentinel",
        "opt/filebrowser/operator-data.sentinel",
        "etc/filebrowser/operator-data.sentinel",
    ),
    "wireguard": ("var/lib/wireguard/operator-data.sentinel", "etc/wireguard/operator-data.sentinel"),
    "tailscale": ("var/lib/tailscale/operator-data.sentinel",),
    "pihole": (
        "var/lib/pihole/operator-data.sentinel",
        "etc/pihole/operator-data.sentinel",
        "opt/pihole/operator-data.sentinel",
    ),
    "fail2ban": ("var/lib/fail2ban/operator-data.sentinel",),
    "vaultwarden": ("var/lib/vaultwarden/operator-data.sentinel",),
    "grafana": ("var/lib/grafana/operator-data.sentinel",),
    "prometheus": ("var/lib/prometheus/operator-data.sentinel",),
    "netdata": ("var/lib/netdata/operator-data.sentinel",),
    "uptimekuma": ("var/lib/uptimekuma/operator-data.sentinel",),
    "homeassistant": (
        "var/lib/homeassistant/operator-data.sentinel",
        "srv/homeassistant/operator-data.sentinel",
        "home/homeassistant/.homeassistant/operator-data.sentinel",
    ),
    "jellyseerr": ("var/lib/jellyseerr/operator-data.sentinel",),
    "adguardhome": (
        "var/lib/adguardhome/operator-data.sentinel",
        "opt/AdGuardHome/operator-data.sentinel",
        "opt/AdGuardHome/work/operator-data.sentinel",
    ),
    "rtorrent": ("var/lib/rtorrent/operator-data.sentinel",),
    "rutorrent": (
        "var/lib/rutorrent/operator-data.sentinel",
        "var/www/rutorrent/share/operator-data.sentinel",
        "var/www/rutorrent/conf/operator-data.sentinel",
    ),
    "rclone": ("var/lib/rclone/operator-data.sentinel",),
    "mergerfs": ("var/lib/mergerfs/operator-data.sentinel",),
    "cloudplow": ("var/lib/cloudplow/operator-data.sentinel", "opt/cloudplow/operator-data.sentinel"),
    "unpackerr": ("var/lib/unpackerr/operator-data.sentinel",),
    "autoscan": ("var/lib/autoscan/operator-data.sentinel",),
    "recyclarr": ("var/lib/recyclarr/operator-data.sentinel",),
    "audiobookshelf": ("var/lib/audiobookshelf/operator-data.sentinel",),
    "kavita": ("var/lib/kavita/operator-data.sentinel",),
    "calibreweb": (
        "var/lib/calibreweb/operator-data.sentinel",
        "var/lib/calibre-web/operator-data.sentinel",
        "var/lib/calibre-library/operator-data.sentinel",
    ),
    "librespeed": (
        "var/lib/librespeed/operator-data.sentinel",
        "opt/librespeed/operator-data.sentinel",
        "var/www/librespeed/operator-data.sentinel",
    ),
    "thelounge": ("var/lib/thelounge/operator-data.sentinel",),
    "znc": ("var/lib/znc/operator-data.sentinel",),
    "scrutiny": ("var/lib/scrutiny/operator-data.sentinel",),
    "paperless-ngx": (
        "var/lib/paperless-ngx/operator-data.sentinel",
        "var/lib/paperless/operator-data.sentinel",
        "var/lib/paperless/data/operator-data.sentinel",
        "var/lib/paperless/media/operator-data.sentinel",
        "var/lib/paperless/consume/operator-data.sentinel",
        "var/lib/paperless/export/operator-data.sentinel",
    ),
    "n8n": ("var/lib/n8n/operator-data.sentinel",),
    "palate": ("var/lib/palate/operator-data.sentinel",),
    "gitea": ("var/lib/gitea/operator-data.sentinel",),
    "gitea-pages": ("var/lib/gitea-pages/operator-data.sentinel", "etc/gitea-pages/operator-data.sentinel"),
    "mchub": ("var/lib/mchub/operator-data.sentinel", "etc/mchub/operator-data.sentinel"),
    "organizr": (
        "var/lib/organizr/operator-data.sentinel",
        "var/www/organizr/operator-data.sentinel",
        "var/www/organizr/api/config/operator-data.sentinel",
        "var/www/organizr/api/db/operator-data.sentinel",
    ),
    "dispatcharr": ("var/lib/dispatcharr/operator-data.sentinel",),
    "mylar3": ("var/lib/mylar3/operator-data.sentinel", "etc/mylar3/operator-data.sentinel"),
    "upsnap": ("var/lib/upsnap/operator-data.sentinel", "etc/upsnap/operator-data.sentinel"),
    "stash": ("var/lib/stash/operator-data.sentinel", "etc/stash/operator-data.sentinel"),
    "trilium": ("var/lib/trilium/operator-data.sentinel", "etc/trilium/operator-data.sentinel"),
    "duplicati": ("var/lib/duplicati/operator-data.sentinel",),
    "filebot": ("var/lib/filebot/operator-data.sentinel",),
    "listenarr": ("var/lib/listenarr/operator-data.sentinel",),
    "notifiarr": ("var/lib/notifiarr/operator-data.sentinel",),
    "novnc": ("var/lib/novnc/operator-data.sentinel",),
    "kasmvnc": ("var/lib/kasmvnc/operator-data.sentinel",),
    "mcvnc": ("var/lib/mcvnc/operator-data.sentinel",),
    "pyload": ("var/lib/pyload/operator-data.sentinel",),
    "quassel": ("var/lib/quassel/operator-data.sentinel",),
    "requestrr": ("var/lib/requestrr/operator-data.sentinel",),
    "seedcross": ("var/lib/seedcross/operator-data.sentinel",),
    "unmanic": ("var/lib/unmanic/operator-data.sentinel",),
    "xrdp": ("var/lib/xrdp/operator-data.sentinel",),
    "x2go": ("var/lib/x2go/operator-data.sentinel",),
    "piped": (
        "var/lib/piped/operator-data.sentinel",
        "opt/piped/operator-data.sentinel",
        "etc/piped/operator-data.sentinel",
    ),
    "invidious": (
        "var/lib/invidious/operator-data.sentinel",
        "opt/invidious/operator-data.sentinel",
        "etc/invidious/operator-data.sentinel",
    ),
    "outlinevpn": ("var/lib/outlinevpn/operator-data.sentinel", "etc/outlinevpn/operator-data.sentinel"),
    "silo": (
        "var/lib/silo/operator-data.sentinel",
        "var/cache/silo/operator-data.sentinel",
        "etc/silo/operator-data.sentinel",
    ),
    "ntfy": ("var/lib/ntfy/operator-data.sentinel", "etc/ntfy/operator-data.sentinel"),
    "miniflux": ("var/lib/miniflux/operator-data.sentinel", "etc/miniflux/operator-data.sentinel"),
    "photoprism": ("var/lib/photoprism/operator-data.sentinel", "etc/photoprism/operator-data.sentinel"),
    "open-webui": ("var/lib/open-webui/operator-data.sentinel", "etc/open-webui/operator-data.sentinel"),
    "metube": ("var/lib/metube/operator-data.sentinel", "etc/metube/operator-data.sentinel"),
    "gokapi": ("var/lib/gokapi/operator-data.sentinel", "etc/gokapi/operator-data.sentinel"),
    "vikunja": ("var/lib/vikunja/operator-data.sentinel", "etc/vikunja/operator-data.sentinel"),
    "memos": ("var/lib/memos/operator-data.sentinel", "etc/memos/operator-data.sentinel"),
    "code-server": ("var/lib/code-server/operator-data.sentinel", "etc/code-server/operator-data.sentinel"),
    "ollama": ("var/lib/ollama/operator-data.sentinel", "etc/ollama/operator-data.sentinel"),
    "kiwix": (
        "var/lib/kiwix/operator-data.sentinel",
        "var/lib/kiwix/zim/operator-data.sentinel",
        "etc/kiwix/operator-data.sentinel",
    ),
    "mediamtx": (
        "var/lib/mediamtx/operator-data.sentinel",
        "etc/mediamtx/operator-data.sentinel",
    ),
    "owncast": (
        "var/lib/owncast/operator-data.sentinel",
        "etc/owncast/operator-data.sentinel",
    ),
    "goaccess": (
        "var/lib/goaccess/operator-data.sentinel",
    ),
    "bookstack": (
        "var/lib/bookstack/operator-data.sentinel",
        "var/lib/bookstack/storage-uploads/operator-data.sentinel",
        "var/lib/bookstack/public-uploads/operator-data.sentinel",
        "var/lib/bookstack/themes/operator-data.sentinel",
    ),
    "radicale": (
        "var/lib/radicale/operator-data.sentinel",
        "etc/radicale/operator-data.sentinel",
    ),
    "nodered": (
        "var/lib/nodered/operator-data.sentinel",
        "etc/nodered/operator-data.sentinel",
    ),
    "sshwifty": (
        "var/lib/sshwifty/operator-data.sentinel",
        "etc/sshwifty/operator-data.sentinel",
    ),
}


def canonical_state_sentinels_for_app(root: Path, catalog_name: str) -> list[Path]:
    return [root / relative for relative in CANONICAL_APP_STATE_SENTINELS[catalog_name]]


PIHOLE_BOOTSTRAP_SCRIPT = '''#!/bin/bash
printf 'bootstrap Pi-hole %s\\n' "$*" >> "$AF_FIXTURE_ROOT/bootstrap.log"
[[ "${AF_FIXTURE_FAILURE:-}" != bootstrap ]]
'''
NODESOURCE_BOOTSTRAP_SCRIPT = '''#!/bin/bash
printf 'nodesource bootstrap\\n' >> "$AF_FIXTURE_ROOT/bootstrap.log"
[[ "${AF_FIXTURE_FAILURE:-}" != bootstrap ]]
'''
NETDATA_BOOTSTRAP_SCRIPT = '''#!/bin/bash
printf 'netdata bootstrap\\n' >> "$AF_FIXTURE_ROOT/bootstrap.log"
[[ "${AF_FIXTURE_FAILURE:-}" != bootstrap ]]
'''

HOST_COMMAND = r'''#!/usr/bin/python3
import base64, hashlib, json, os, pathlib, re, shutil, subprocess, sys
_snapshot_root = pathlib.Path(os.environ.get('AF_FIXTURE_ROOT') or '__AF_FIXTURE_ROOT__')
_env_snapshot_path = _snapshot_root / '.af-fixture-env.json'
if _env_snapshot_path.exists():
    for _k, _v in json.loads(_env_snapshot_path.read_text()).items():
        if _k.startswith(('AF_FIXTURE_', 'AF_TEST_')):
            os.environ.setdefault(_k, _v)
os.environ.setdefault('AF_FIXTURE_ROOT', str(_snapshot_root))
root = pathlib.Path(os.environ['AF_FIXTURE_ROOT'])
command, arguments = pathlib.Path(sys.argv[0]).name, sys.argv[1:]
if re.fullmatch(r'python3\.1[0-4]', command): command = 'python3'
app = os.environ['AF_FIXTURE_APP']
version = os.environ.get('AF_FIXTURE_VERSION', '2.1.0')
failure = os.environ.get('AF_FIXTURE_FAILURE', '')
with (root / 'commands.jsonl').open('a') as output:
    output.write(json.dumps([command, *arguments]) + '\n')
migration_state = os.environ.get('AF_FIXTURE_MIGRATION_STATE')
migration_runtime = os.environ.get('AF_FIXTURE_MIGRATION_RUNTIME')
runtime_is_new = not migration_runtime or (root / migration_runtime).read_bytes() == (root / 'host-command').read_bytes()
if migration_state and runtime_is_new and not (root / 'service-failed').exists():
    explicit_migration = command in ('runuser', 'su', 'sudo', 'python', 'python3') and (
        any('migrate' in argument for argument in arguments) or ('db' in arguments and 'push' in arguments))
    activation_migration = command == 'systemctl' and arguments[0] in ('start', 'restart') and any(
        app in argument for argument in arguments[1:])
    if explicit_migration or activation_migration:
        (root / migration_state).write_text('schema-v2-migrated\n')
        if migration_runtime:
            with (root / 'migration-writes.jsonl').open('a') as output:
                output.write(json.dumps([command, *arguments]) + '\n')
def write_file(target, content, executable=False):
    target = pathlib.Path(target)
    if not target.resolve().is_relative_to(root.resolve()):
        raise RuntimeError('Fixture write escaped root: ' + str(target))
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(content)
    if executable: target.chmod(0o755)
def install_stub(target):
    target = pathlib.Path(target)
    if not target.resolve().is_relative_to(root.resolve()):
        raise RuntimeError('Fixture executable escaped root: ' + str(target))
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(root / 'host-command', target)
    target.chmod(0o755)
def units():
    selected = []
    skip_next = False
    for entry in arguments[1:]:
        if skip_next:
            skip_next = False
            continue
        if entry in ('-p', '-P', '--property'):
            skip_next = True
            continue
        if entry.startswith('-'):
            continue
        selected.append(entry if entry.endswith(('.service', '.timer', '.socket')) else entry + '.service')
    return selected
if command == 'systemctl':
    operation = arguments[0]
    names = units()
    if operation == 'enable':
        for unit in names: (root / ('enabled-' + unit)).touch()
    elif operation == 'disable':
        for unit in names: (root / ('enabled-' + unit)).unlink(missing_ok=True)
    if operation == 'stop' and failure == 'stop':
        sys.exit(73)
    if operation in ('restart', 'start', 'enable'):
        failure_unit = os.environ.get('AF_FIXTURE_FAILURE_UNIT')
        if failure == 'service' and (not failure_unit or failure_unit in names) and not (root / 'service-failed').exists():
            (root / 'service-failed').touch()
            sys.exit(73)
        if operation != 'enable' or '--now' in arguments:
            def _mark_active(service_unit):
                (root / ('active-' + service_unit)).touch()
                if service_unit == 'af-open-webui.service' and (root / 'etc/open-webui/.bootstrap-admin.env').exists():
                    import sqlite3
                    db_path = root / 'var/lib/open-webui/webui.db'
                    db_path.parent.mkdir(parents=True, exist_ok=True)
                    conn = sqlite3.connect(db_path)
                    conn.execute('CREATE TABLE IF NOT EXISTS "user" (id TEXT PRIMARY KEY, email TEXT, name TEXT, role TEXT)')
                    if conn.execute('SELECT count(*) FROM "user"').fetchone()[0] == 0:
                        conn.execute('INSERT INTO "user" (id, email, name, role) VALUES (?, ?, ?, ?)', ('1', 'admin@aether.local', 'admin', 'admin'))
                        conn.commit()
                    conn.close()
                if service_unit in ('af-piped-proxy.service', 'piped-proxy.service'):
                    (root / 'proc/123').mkdir(parents=True, exist_ok=True)
                    exe_path = root / 'proc/123/exe'
                    if exe_path.is_symlink() or exe_path.exists():
                        exe_path.unlink()
                    exe_path.symlink_to(root / 'opt/piped/piped-proxy')
                if app == 'owncast' and service_unit == 'af-owncast.service':
                    _oc_unit_file = root / 'etc/systemd/system/af-owncast.service'
                    _oc_cond_ok = True
                    if _oc_unit_file.is_file():
                        for _oc_raw in _oc_unit_file.read_text().splitlines():
                            _oc_s = _oc_raw.strip()
                            if _oc_s.startswith('ConditionFileNotEmpty='):
                                _oc_cp = pathlib.Path(_oc_s.split('=', 1)[1].strip())
                                if not (_oc_cp.is_file() and _oc_cp.stat().st_size > 0):
                                    _oc_cond_ok = False
                            elif _oc_s.startswith('ConditionPathExists=!'):
                                _oc_cp = pathlib.Path(_oc_s.split('=!', 1)[1].strip())
                                if _oc_cp.exists() or _oc_cp.is_symlink():
                                    _oc_cond_ok = False
                    if not _oc_cond_ok:
                        (root / 'active-af-owncast.service').unlink(missing_ok=True)
                    else:
                        _oc_port = int(os.environ.get('AF_APP_PORT', '8505'))
                        _oc_pdir = root / 'proc/51515'
                        (_oc_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                        (_oc_pdir / 'cgroup').write_text('0::/system.slice/af-owncast.service\n')
                        (_oc_pdir / 'stat').write_text('51515 (owncast) S 1 51515 51515 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                        _oc_fd = _oc_pdir / 'fd/7'
                        if _oc_fd.is_symlink() or _oc_fd.exists():
                            _oc_fd.unlink()
                        _oc_fd.symlink_to('socket:[88888]')
                        _oc_cg = root / 'sys/fs/cgroup/system.slice/af-owncast.service'
                        _oc_cg.mkdir(parents=True, exist_ok=True)
                        (_oc_cg / 'cgroup.procs').write_text('51515\n')
                        (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                        _oc_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                        (root / 'proc/net/tcp').write_text(_oc_hdr + f'   0: 0100007F:{_oc_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  1000        0 88888 1 0 100 0 0 10 0\n')
            for unit in names:
                _mark_active(unit)
                path = root / 'etc/systemd/system' / unit
                if path.exists():
                    for line in path.read_text().splitlines():
                        if line.startswith(('Wants=', 'Requires=')):
                            for dependency in line.split('=', 1)[1].split():
                                if dependency.endswith('.service'): _mark_active(dependency)
    elif operation == 'stop' or operation == 'disable' and '--now' in arguments:
        for unit in names:
            (root / ('active-' + unit)).unlink(missing_ok=True)
            if unit in ('af-piped-proxy.service', 'piped-proxy.service'):
                (root / 'proc/123/exe').unlink(missing_ok=True)
            if app == 'owncast' and unit == 'af-owncast.service':
                shutil.rmtree(root / 'proc/51515', ignore_errors=True)
                (root / 'proc/net/tcp').unlink(missing_ok=True)
    elif operation == 'is-active':
        is_up = failure != 'readiness' and all((root / ('active-' + unit)).exists() for unit in names)
        if '--quiet' not in arguments and '-q' not in arguments:
            print('active' if is_up else 'inactive')
        sys.exit(0 if is_up else 3)
    elif operation == 'is-enabled':
        sys.exit(0 if all((root / ('enabled-' + unit)).exists() for unit in names) else 1)
    elif app == 'owncast' and operation == 'list-units':
        _oc_seen = set()
        for _oc_af in sorted(root.glob('active-af-owncast-bootstrap*.service')):
            _oc_u = _oc_af.name.removeprefix('active-')
            _oc_seen.add(_oc_u)
            print(f'{_oc_u} loaded active running Owncast Bootstrap')
        for _oc_ff in sorted(root.glob('failed-af-owncast-bootstrap*.service')):
            _oc_u = _oc_ff.name.removeprefix('failed-')
            if _oc_u not in _oc_seen:
                print(f'{_oc_u} loaded failed failed Owncast Bootstrap')
    elif app == 'owncast' and operation == 'reset-failed':
        for unit in names:
            (root / ('failed-' + unit)).unlink(missing_ok=True)
    elif app == 'owncast' and operation == 'is-failed':
        sys.exit(0 if any((root / ('failed-' + unit)).exists() for unit in names) else 1)
    elif app == 'owncast' and operation == 'kill':
        for unit in names:
            if unit.startswith('af-owncast-bootstrap'):
                (root / ('active-' + unit)).unlink(missing_ok=True)
    elif operation == 'show':
        active = any((root / ('active-' + unit)).exists() for unit in names)
        if app == 'owncast' and names and names[0].startswith('af-owncast-bootstrap'):
            _oc_unit = names[0]
            _oc_bs_path = root / 'owncast-bootstrap-state.json'
            _oc_bs = json.loads(_oc_bs_path.read_text()) if _oc_bs_path.exists() else {}
            _oc_is_active = (root / ('active-' + _oc_unit)).exists()
            _oc_is_failed = (root / ('failed-' + _oc_unit)).exists()
            _oc_pid = str(_oc_bs.get('pid', '0')) if (_oc_is_active and _oc_bs.get('unit') == _oc_unit) else '0'
            _oc_state = 'failed' if _oc_is_failed else ('active' if _oc_is_active else 'inactive')
            print(f'ActiveState={_oc_state}')
            print(f'MainPID={_oc_pid}')
            print(f'ControlGroup=/system.slice/{_oc_unit}')
            print('Result=' + ('exit-code' if _oc_is_failed else 'success'))
            print('ExecMainStatus=' + ('1' if _oc_is_failed else '0'))
            sys.exit(0)
        if app == 'owncast' and names == ['af-owncast.service']:
            _oc_is_active = (root / 'active-af-owncast.service').exists()
            print('ActiveState=' + ('active' if _oc_is_active else 'inactive'))
            print('MainPID=' + ('51515' if _oc_is_active else '0'))
            print('ControlGroup=/system.slice/af-owncast.service')
            sys.exit(0)
        if names == ['rtorrent.service'] and '--property=KillMode' in arguments:
            print('LoadState=loaded\nKillMode=control-group\nExecStop=\nExecStopPost=')
        elif names == ['rtorrent.service'] and '--property=ControlGroup' in arguments:
            print('')
        elif 'ExecMainPID' in arguments and '--value' in arguments:
            print('123' if active else '0')
        elif 'NRestarts' in arguments and '--value' in arguments:
            print('0')
        elif '-P' in arguments and 'User' in arguments:
            print(app)
        else:
            print('LoadState=loaded\nActiveState=' + ('active' if active else 'inactive') + '\nMainPID=' + ('123' if active else '0') + '\nUnitFileState=disabled')
    elif operation == 'cat':
        if failure == 'missing-unit': sys.exit(4)
        print('[Service]\nExecStart=/fixture/service')
elif command in ('python3', 'python'):
    def _af_fd_open(fd):
        try:
            os.fstat(fd)
            return True
        except OSError:
            return False
    if arguments[:2] == ['-I', str(root / 'opt/outlinevpn/bin/outlinectl')]:
        sys.exit(1 if failure == 'readiness' else 0)
    if app == 'owncast':
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
    if arguments[:2] == ['-m', 'venv'] or arguments[:3] == ['-I', '-m', 'venv']:
        if failure == 'build': sys.exit(74)
        directory = pathlib.Path(arguments[-1]) / 'bin'
        for name in ('python', 'python3', 'pip', 'pip3', 'gunicorn', 'unmanic', 'pyload', 'cps', 'open-webui'):
            install_stub(directory / name)
    elif app == 'mylar3' and arguments and arguments[0] == '-c' and 'import natsort' in arguments[1]:
        if failure == 'import-check':
            sys.stderr.write("Mylar3 runtime import check failed for module natsort: No module named 'distutils'\n")
            sys.exit(74)
        sys.exit(0)
    elif '-m' in arguments and 'pip' in arguments:
        if failure == 'build': sys.exit(74)
    elif app == 'open-webui' and '-c' in arguments:
        c_code = arguments[arguments.index('-c') + 1] if arguments.index('-c') + 1 < len(arguments) else ''
        if 'sys.version_info.major' in c_code:
            print(os.environ.get('AF_FIXTURE_PYTHON_VERSION', '3.12.3'))
        elif 'importlib.metadata' in c_code:
            print(version)
        elif 'import venv' in c_code:
            sys.exit(0)
        else:
            real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
            os.execv(real_python, [real_python, *arguments])
    elif '-c' in arguments and arguments.index('-c') + 1 < len(arguments) and 'importlib.metadata' in arguments[arguments.index('-c') + 1]:
        print(version)
    elif app == 'radicale' and '-c' in arguments and arguments.index('-c') + 1 < len(arguments) and 'import sys, bcrypt' in arguments[arguments.index('-c') + 1]:
        raw_pw = sys.stdin.buffer.read()
        if not raw_pw: sys.exit(1)
        _abc = './ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789'
        _dig = hashlib.sha512(b'fixture-bcrypt:' + raw_pw[:72]).digest()
        print('$2b$12$' + ''.join(_abc[b % len(_abc)] for b in _dig[:53]))
        sys.exit(0)
    elif any('manage.py' in entry for entry in arguments):
        if failure == 'migration': sys.exit(75)
    elif '-' in arguments:
        program = sys.stdin.read()
        if 'Local DNS lookup probe failed' in program:
            sys.exit(0)
        if failure == 'bootstrap-python' and ('urllib.request' in program or 'import requests' in program):
            sys.exit(79)
        if 'urllib.request' not in program and 'import requests' not in program:
            if 'pwd.getpwnam("af-palate")' in program and os.geteuid() != 0:
                program = (
                    'import os as _af_os, pwd as _af_pwd\n'
                    'if _af_os.geteuid() != 0:\n'
                    '    _af_orig_getpwnam = _af_pwd.getpwnam\n'
                    '    def _af_getpwnam(name):\n'
                    '        try:\n'
                    '            return _af_orig_getpwnam(name)\n'
                    '        except KeyError:\n'
                    '            return _af_pwd.getpwuid(_af_os.geteuid())\n'
                    '    _af_pwd.getpwnam = _af_getpwnam\n'
                    '    _af_os.chown = lambda *a, **kw: None\n'
                    '    _af_os.fchown = lambda *a, **kw: None\n'
                ) + program
            real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
            # Like a real interpreter, keep extra inherited descriptors (e.g. data passed on fd 3).
            inherited_fds = tuple(fd for fd in range(3, 10) if fd != sys.stdin.fileno() and _af_fd_open(fd))
            sys.exit(subprocess.run([real_python, *arguments], input=program, text=True, pass_fds=inherited_fds).returncode)
    else:
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
elif command in ('curl', 'wget'):
    config_sources = []
    for position, argument in enumerate(arguments):
        if argument in ('--config', '-K') and position + 1 < len(arguments):
            config_sources.append(arguments[position + 1])
        elif argument.startswith('--config='):
            config_sources.append(argument.split('=', 1)[1])
        elif argument.startswith('-K') and len(argument) > 2:
            config_sources.append(argument[2:])
    curl_config_text = ''
    for config_source in config_sources:
        if config_source == '-':
            curl_config_text += sys.stdin.read()
        else:
            curl_config_text += pathlib.Path(config_source).read_text()
    target = None
    for option in ('-o', '-O', '-qO', '--output'):
        if option in arguments: target = arguments[arguments.index(option) + 1]
    url = next((entry for entry in arguments if entry.startswith('http')), '')
    if app == 'prometheus' and '/prometheus/node_exporter/releases/' in url:
        version = '1.8.2'
    def checksum_opt_out():
        return os.environ.get('AF_TEST_DISABLE_CHECKSUM_URLS', '') not in ('', '0') or failure in ('checksum', 'missing-checksum', 'corrupt-checksum')
    def mchub_release_bytes(archive_root):
        import gzip, io, tarfile
        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode='w') as release:
            for directory in (archive_root, archive_root + '/dist'):
                entry = tarfile.TarInfo(directory)
                entry.type, entry.mode = tarfile.DIRTYPE, 0o755
                release.addfile(entry)
            members = [('mchub-server', (root / 'host-command').read_bytes(), 0o755), ('LICENSE', b'MIT fixture\n', 0o644)]
            if failure != 'mchub-layout':
                members.append(('dist/index.html', b'<!doctype html><title>McHub</title>\n', 0o644))
            for name, payload, mode in members:
                entry = tarfile.TarInfo(archive_root + '/' + name)
                entry.size, entry.mode = len(payload), mode
                release.addfile(entry, io.BytesIO(payload))
        return gzip.compress(buffer.getvalue(), mtime=0)
    def artifact_bytes(source_url):
        source_url = source_url.split('?', 1)[0]
        if source_url.endswith('.sha256'): source_url = source_url[:-len('.sha256')]
        elif source_url.endswith('.sha256sum'): source_url = source_url[:-len('.sha256sum')]
        if app == 'mchub' and '/McEveritts/McHub/releases/download/' in source_url and source_url.endswith('.tar.gz'):
            return mchub_release_bytes(source_url.rsplit('/', 1)[-1][:-len('.tar.gz')])
        if app == 'trilium' and '/TriliumNext/Trilium/releases/download/' in source_url and source_url.endswith('.tar.xz'):
            import io, tarfile
            asset_name = source_url.rsplit('/', 1)[-1]
            archive_root = asset_name[:-len('.tar.xz')].replace('-v', '-', 1)
            buffer = io.BytesIO()
            with tarfile.open(fileobj=buffer, mode='w:xz') as release:
                for directory in (archive_root, archive_root + '/node', archive_root + '/node/bin', archive_root + '/assets', archive_root + '/public'):
                    entry = tarfile.TarInfo(directory)
                    entry.type, entry.mode, entry.mtime = tarfile.DIRTYPE, 0o755, 0
                    release.addfile(entry)
                members = [
                    ('node/bin/node', (root / 'host-command').read_bytes(), 0o755),
                    ('trilium.sh', b'#!/bin/sh\nexec ./node/bin/node main.mjs\n', 0o755),
                    ('assets/config-sample.ini', b'[Network]\nport=8080\n', 0o644),
                    ('public/index.html', b'<!doctype html><title>Trilium</title>\n', 0o644),
                ]
                if failure != 'trilium-layout':
                    members.append(('main.mjs', b'console.log("trilium fixture");\n', 0o644))
                for name, payload, mode in members:
                    entry = tarfile.TarInfo(archive_root + '/' + name)
                    entry.size, entry.mode, entry.mtime = len(payload), mode, 0
                    release.addfile(entry, io.BytesIO(payload))
            return buffer.getvalue()
        if source_url == 'https://raw.githubusercontent.com/pi-hole/pi-hole/f7c0220e63e753c664a1ec08d42d6b647b86005d/automated%20install/basic-install.sh': return (root / 'pihole-bootstrap.sh').read_bytes()
        if source_url.startswith('https://deb.nodesource.com/setup_') or source_url in (
            'https://raw.githubusercontent.com/nodesource/distributions/42da07fa46a3e9649f47416743a5563f9f19028f/scripts/deb/setup_20.x',
            'https://raw.githubusercontent.com/nodesource/distributions/42da07fa46a3e9649f47416743a5563f9f19028f/scripts/deb/setup_22.x',
            'https://raw.githubusercontent.com/nodesource/distributions/42da07fa46a3e9649f47416743a5563f9f19028f/scripts/deb/setup_24.x',
        ):
            return (root / 'nodesource-bootstrap.sh').read_bytes()
        if source_url == 'https://get.netdata.cloud/kickstart.sh': return (root / 'netdata-bootstrap.sh').read_bytes()
        if 'SHASUMS256.txt' in source_url:
            node_version = {'latest-v26': '26.12.1', 'latest-v24': '24.23.0'}.get(next((key for key in ('latest-v26', 'latest-v24') if key in source_url), ''), '22.14.0')
            return (hashlib.sha256((root / 'node.tar.xz').read_bytes()).hexdigest() + '  node-v' + node_version + '-linux-x64.tar.xz\n').encode()
        if 'nodejs.org' in source_url and source_url.endswith('.tar.xz'): return (root / 'node.tar.xz').read_bytes()
        if app == 'ollama' and source_url.endswith('.tar.zst'): return (root / source_url.rsplit('/', 1)[-1]).read_bytes()
        if 'node_exporter' in source_url: return (root / 'node-exporter.tar.gz').read_bytes()
        if 'prometheus-' in source_url: return (root / 'prometheus.tar.gz').read_bytes()
        if 'influxdb2-' in source_url: return (root / 'influxdb2.tar.gz').read_bytes()
        if 'scrutiny-web-frontend' in source_url: return (root / 'scrutiny-frontend.tar.gz').read_bytes()
        if 'obsidian-invidious' in source_url: return (root / 'obsidian-invidious.tar.gz').read_bytes()
        if 'librespeed' in source_url or 'speedtest' in source_url:
            return (root / ('librespeed-src.tar.gz' if '/archive/' in source_url else 'release.tar.gz')).read_bytes()
        if app == 'notifiarr' and source_url.endswith('.linux.gz'):
            return (root / 'notifiarr.linux.gz').read_bytes()
        if app == 'listenarr' and os.environ.get('AF_FIXTURE_LISTENARR_ASSET_MAP'):
            asset_map = json.loads(pathlib.Path(os.environ['AF_FIXTURE_LISTENARR_ASSET_MAP']).read_text())
            mapped = asset_map.get(source_url) or asset_map.get(source_url.rsplit('/', 1)[-1])
            if mapped:
                return pathlib.Path(mapped).read_bytes()
        if source_url.endswith('.tar.xz'): return (root / 'release.tar.xz').read_bytes()
        if source_url.endswith('.zip'): return (root / 'release.zip').read_bytes()
        if source_url.endswith('.run'):
            return ('#!/bin/sh\nwhile [ "$1" != "--destdir" ]; do shift; done\nshift\nmkdir -p "$1"\ncp "$AF_FIXTURE_ROOT/host-command" "$1/nzbget"\nchmod 755 "$1/nzbget"\nprintf "ControlPort=6789\\nControlUsername=default\\nControlPassword=default\\n" > "$1/nzbget.conf"\n').encode()
        if app == 'gitea': return pathlib.Path('/usr/bin/true').read_bytes()
        if app == 'stash': return (root / 'host-command').read_bytes()
        if app in ('threadfin', 'scrutiny', 'miniflux'): return (root / 'host-command').read_bytes()
        return (root / 'release.tar.gz').read_bytes()
    def publish(destination, payload, source_url):
        destination = pathlib.Path(destination)
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_bytes(payload)
        bare_url = source_url.split('?', 1)[0]
        if checksum_opt_out() or os.environ.get('AF_TEST_CHECKSUM_MANIFEST') or os.environ.get('AF_TEST_NO_LOCAL_SHA256') or failure == 'archive' or bare_url.endswith(('.sha256', '.sha256sum')) or 'SHASUMS256.txt' in bare_url:
            return
        pathlib.Path(str(destination) + '.sha256').write_text(hashlib.sha256(payload).hexdigest() + '\n')
    vaultwarden_registry = 'https://ghcr.io/v2/dani-garcia/vaultwarden/'
    silo_registry = 'https://ghcr.io/v2/silo-server/silo-server/'
    kiwix_registry = 'https://ghcr.io/v2/kiwix/kiwix-tools/'
    if app == 'bookstack' and url == 'https://api.github.com/repos/BookStackApp/BookStack/releases/latest':
        print(json.dumps({'tag_name': f'v{version}', 'prerelease': False, 'draft': False}))
        sys.exit(0)
    if app == 'bookstack' and url.startswith('https://api.github.com/repos/BookStackApp/BookStack/git/ref/tags/'):
        tag = url.removeprefix('https://api.github.com/repos/BookStackApp/BookStack/git/ref/tags/')
        ver = tag[1:] if tag.startswith(('v', 'V')) else tag
        commits = json.loads((root / 'app-commits.json').read_text()) if (root / 'app-commits.json').is_file() else {}
        sha = commits.get(ver) or commits.get(tag)
        if not sha: sys.exit(22)
        print(json.dumps({'ref': f'refs/tags/{tag}', 'object': {'type': 'commit', 'sha': sha}}))
        sys.exit(0)
    if app == 'vaultwarden' and url.startswith(vaultwarden_registry):
        resource = url.removeprefix(vaultwarden_registry)
        release = (root / 'release.tar.gz').read_bytes()
        layer_digest = 'sha256:' + hashlib.sha256(release).hexdigest()
        if failure == 'oci-layer-checksum':
            layer_digest = 'sha256:' + '0' * 64
        elif failure == 'oci-layer-digest':
            layer_digest = 'sha256:fixture-layer'
        image_version = '9.9.9' if failure == 'oci-version' else version
        config = json.dumps({'config': {'Labels': {'org.opencontainers.image.version': image_version}}}).encode()
        config_digest = 'sha256:' + hashlib.sha256(config).hexdigest()
        manifest = json.dumps({'config': {'digest': config_digest}, 'layers': [{'digest': layer_digest}]}).encode()
        manifest_digest = 'sha256:' + hashlib.sha256(manifest).hexdigest()
        if failure == 'download':
            sys.exit(22)
        if resource in ('manifests/' + version, 'manifests/v' + version, 'manifests/latest'):
            if failure == 'oci-unavailable' and resource != 'manifests/latest':
                sys.exit(22)
            if failure == 'oci-prefixed-tag' and resource == 'manifests/' + version:
                sys.exit(22)
            index = {'manifests': [{'digest': manifest_digest, 'platform': {'architecture': 'amd64', 'os': 'linux'}}]}
            sys.stdout.write(json.dumps(index))
        elif resource == 'manifests/' + manifest_digest:
            pathlib.Path(target).write_bytes(manifest)
        elif resource == 'blobs/' + config_digest:
            pathlib.Path(target).write_bytes(config + (b' ' if failure == 'oci-config-checksum' else b''))
        elif resource == 'blobs/' + layer_digest:
            pathlib.Path(target).write_bytes(b'corrupt release' if failure == 'archive' else release)
        else:
            sys.exit(22)
    elif app == 'outlinevpn' and url.startswith('https://quay.io/v2/outline/shadowbox/'):
        resource = url.removeprefix('https://quay.io/v2/outline/shadowbox/')
        base_layer = (root / 'release.tar.gz').read_bytes()
        outline_layer = (root / 'outline-layer.tar.gz').read_bytes()
        layer_digests = ['sha256:' + hashlib.sha256(item).hexdigest() for item in (base_layer, outline_layer)]
        if failure == 'oci-layer-checksum':
            layer_digests[1] = 'sha256:' + '0' * 64
        image_config = json.dumps({
            'architecture': 'arm64' if failure == 'oci-arch' else 'amd64', 'os': 'linux',
            'config': {'Labels': {'shadowbox.github.release': '9.9.9' if failure == 'oci-version' else version}},
        }).encode()
        config_digest = 'sha256:' + hashlib.sha256(image_config).hexdigest()
        manifest = json.dumps({'schemaVersion': 2, 'config': {'digest': config_digest},
                               'layers': [{'digest': digest} for digest in layer_digests]}).encode()
        if failure == 'download' or not target:
            sys.exit(22)
        if resource == 'manifests/v' + version:
            pathlib.Path(target).write_bytes(manifest)
        elif resource == 'blobs/' + config_digest:
            pathlib.Path(target).write_bytes(image_config)
        elif resource == 'blobs/' + layer_digests[0]:
            pathlib.Path(target).write_bytes(base_layer)
        elif resource == 'blobs/' + layer_digests[1]:
            pathlib.Path(target).write_bytes(b'corrupt layer' if failure == 'archive' else outline_layer)
        else:
            sys.exit(22)
    elif app == 'silo' and url.startswith(silo_registry):
        resource = url.removeprefix(silo_registry)
        release = (root / 'release.tar.gz').read_bytes()
        layer_digest = 'sha256:' + hashlib.sha256(release).hexdigest()
        if failure == 'oci-layer-checksum':
            layer_digest = 'sha256:' + '0' * 64
        elif failure == 'oci-layer-digest':
            layer_digest = 'sha256:fixture-layer'
        image_rev = os.environ.get('AF_FIXTURE_SILO_REVISION', hashlib.sha1(version.encode()).hexdigest())
        if failure == 'oci-version':
            image_rev = '0' * 40
        config = json.dumps({
            'os': 'linux',
            'architecture': 'amd64',
            'config': {'Labels': {
                'org.opencontainers.image.revision': image_rev,
                'org.opencontainers.image.version': version,
            }},
            'history': [{'created_by': 'COPY /silo /usr/local/bin/silo # buildkit'}],
        }).encode()
        config_digest = 'sha256:' + hashlib.sha256(config).hexdigest()
        manifest = json.dumps({'config': {'digest': config_digest}, 'layers': [{'digest': layer_digest}]}).encode()
        manifest_digest = 'sha256:' + hashlib.sha256(manifest).hexdigest()
        if failure == 'download':
            sys.exit(22)
        if resource.startswith('manifests/') and resource != 'manifests/' + manifest_digest:
            index = {'manifests': [{'digest': manifest_digest, 'platform': {'architecture': 'amd64', 'os': 'linux'}}]}
            sys.stdout.write(json.dumps(index))
        elif resource == 'manifests/' + manifest_digest:
            pathlib.Path(target).write_bytes(manifest)
        elif resource == 'blobs/' + config_digest:
            pathlib.Path(target).write_bytes(config + (b' ' if failure == 'oci-config-checksum' else b''))
        elif resource == 'blobs/' + layer_digest:
            pathlib.Path(target).write_bytes(b'corrupt release' if failure == 'archive' else release)
        else:
            sys.exit(22)
    elif app == 'kiwix' and url.startswith(kiwix_registry):
        resource = url.removeprefix(kiwix_registry)
        release = (root / 'release.tar.gz').read_bytes()
        layer_digest = 'sha256:' + hashlib.sha256(release).hexdigest()
        config = json.dumps({'os': 'linux', 'architecture': 'amd64', 'config': {}}).encode()
        config_digest = 'sha256:' + hashlib.sha256(config).hexdigest()
        manifest = json.dumps({
            'schemaVersion': 2,
            'config': {'digest': config_digest, 'size': len(config)},
            'layers': [{'digest': layer_digest, 'size': len(release)}],
        }).encode()
        manifest_digest = 'sha256:' + hashlib.sha256(manifest).hexdigest()
        if failure == 'download':
            sys.exit(22)
        if resource == 'manifests/' + version:
            out_bytes = json.dumps({
                'schemaVersion': 2,
                'manifests': [{'digest': manifest_digest, 'size': len(manifest), 'platform': {'architecture': 'amd64', 'os': 'linux'}}],
            }).encode()
        elif resource == 'manifests/' + manifest_digest:
            out_bytes = manifest
        elif resource == 'blobs/' + config_digest:
            out_bytes = config
        elif resource == 'blobs/' + layer_digest:
            out_bytes = b'corrupt release' if failure == 'archive' else release
        else:
            sys.exit(22)
        if target and target != '/dev/null':
            pathlib.Path(target).write_bytes(out_bytes)
        else:
            sys.stdout.buffer.write(out_bytes)
    elif app == 'memos' and ('://127.0.0.1' in url or '://[::1]' in url):
        if failure == 'readiness': sys.exit(22)
        path_only = '/' + url.split('://', 1)[1].split('/', 1)[-1].split('?', 1)[0] if '/' in url.split('://', 1)[1] else '/'
        memos_db = root / 'var/lib/memos/memos_prod.db'
        memos_user = os.environ.get('AF_CONFIG_USER') or os.environ.get('MASTER_USER') or 'admin'
        http_method = 'GET'
        for idx, arg in enumerate(arguments):
            if arg in ('-X', '--request') and idx + 1 < len(arguments):
                http_method = arguments[idx + 1].upper()
            elif arg in ('-d', '--data', '--data-raw', '--data-binary') and http_method == 'GET':
                http_method = 'POST'
        dump_hdr = arguments[arguments.index('-D') + 1] if '-D' in arguments[:-1] else None
        if path_only == '/api/instance/profile':
            payload = json.dumps({'version': version, 'needsSetup': not memos_db.exists()})
        elif path_only == '/api/users' and http_method == 'GET':
            payload = json.dumps({'users': [{'name': f'users/{memos_user}', 'username': memos_user, 'role': 'ADMIN', 'state': 'NORMAL'}], 'nextPageToken': ''})
        elif path_only == f'/api/users/{memos_user}' and http_method == 'GET':
            payload = json.dumps({'name': f'users/{memos_user}', 'username': memos_user, 'role': 'ADMIN', 'state': 'NORMAL'})
        elif path_only == '/api/users':
            write_file(memos_db, 'fixture-memos-db')
            payload = json.dumps({'name': f'users/{memos_user}', 'username': memos_user, 'role': 'ADMIN'})
        elif path_only == '/api/auth/signin':
            if dump_hdr:
                pathlib.Path(dump_hdr).write_text('HTTP/1.1 200 OK\r\nGrpc-Metadata-Set-Cookie: memos_refresh=fixture-refresh-token; Path=/; HttpOnly\r\n\r\n')
            payload = json.dumps({'accessToken': 'fixture-memos-token'})
        elif path_only == '/api/instance/settings/GENERAL':
            payload = json.dumps({'name': 'instance/settings/GENERAL', 'generalSetting': {'disallowUserRegistration': True}})
        elif path_only in ('/healthz', '/api/auth/signout'):
            payload = 'Service ready.' if path_only == '/healthz' else '{}'
        else:
            sys.exit(22)
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(payload)
        elif target != '/dev/null':
            print(payload)
    elif app == 'owncast' and url.startswith('https://api.github.com/repos/owncast/owncast/releases/'):
        if failure == 'download':
            sys.exit(22)
        _oc_bare = url.split('?', 1)[0]
        if '/releases/tags/' in _oc_bare:
            _oc_tag = _oc_bare.split('/releases/tags/', 1)[1]
            _oc_ver = _oc_tag[1:] if _oc_tag.startswith(('v', 'V')) else _oc_tag
        else:
            _oc_tag = 'v' + version
            _oc_ver = version
        _oc_asset_name = f'owncast-{_oc_ver}-linux-64bit.zip'
        _oc_sha = hashlib.sha256((root / 'release.zip').read_bytes()).hexdigest()
        if failure in ('corrupt-checksum', 'corrupt-release-digest'):
            _oc_sha = '0' * 64
        _oc_asset = {
            'name': _oc_asset_name,
            'browser_download_url': f'https://github.com/owncast/owncast/releases/download/{_oc_tag}/{_oc_asset_name}',
        }
        if failure not in ('checksum', 'missing-checksum'):
            _oc_asset['digest'] = 'sha256:' + _oc_sha
        _oc_payload = json.dumps({'tag_name': _oc_tag, 'draft': False, 'prerelease': False, 'assets': [_oc_asset]})
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(_oc_payload)
        else:
            print(_oc_payload)
    elif app == 'owncast' and ('://127.0.0.1' in url or '://[::1]' in url):
        _oc_in_bs = os.environ.get('AF_IN_BOOTSTRAP_NS') == '1'
        _oc_wo = ''
        _oc_fail_http = False
        for _oc_i, _oc_a in enumerate(arguments):
            if _oc_a in ('-w', '--write-out') and _oc_i + 1 < len(arguments):
                _oc_wo = arguments[_oc_i + 1]
            elif _oc_a == '--fail' or (_oc_a.startswith('-') and not _oc_a.startswith('--') and 'f' in _oc_a[1:]):
                _oc_fail_http = True
        def _oc_emit(_code, _body):
            if target != '/dev/null':
                if target:
                    _dst = pathlib.Path(target)
                    _dst.parent.mkdir(parents=True, exist_ok=True)
                    _dst.write_text(_body)
                else:
                    sys.stdout.write(_body)
            if _oc_wo:
                sys.stdout.write(_oc_wo.replace('\\n', '\n').replace('%{http_code}', str(_code)))
            if _oc_fail_http and _code >= 400:
                sys.exit(22)
            sys.exit(0)
        _oc_host_and_path = url.split('://', 1)[1]
        _oc_path = ('/' + _oc_host_and_path.split('/', 1)[1]).split('?', 1)[0] if '/' in _oc_host_and_path else '/'
        if _oc_path == '/api/status':
            if _oc_in_bs:
                if failure == 'bootstrap-readiness':
                    sys.exit(22)
            else:
                if failure == 'readiness' or not (root / 'active-af-owncast.service').exists():
                    sys.exit(22)
            _oc_emit(200, json.dumps({'online': False, 'versionNumber': version}))
        elif _oc_path.startswith('/api/admin/'):
            if not _oc_in_bs:
                sys.stderr.write('Admin API must only be called inside isolated bootstrap namespace\n')
                sys.exit(22)
            _oc_method = 'GET'
            _oc_headers = {}
            _oc_body = ''
            for _oc_line in curl_config_text.splitlines():
                _oc_line = _oc_line.strip()
                if not _oc_line or _oc_line.startswith('#'):
                    continue
                _oc_m = re.match(r'^([a-zA-Z0-9_-]+)\s*=\s*"(.*)"$', _oc_line)
                if not _oc_m:
                    continue
                _oc_k, _oc_v = _oc_m.group(1), _oc_m.group(2)
                _oc_v = re.sub(r'\\(.)', lambda _mm: {'"': '"', '\\': '\\', 'n': '\n', 'r': '\r'}.get(_mm.group(1), _mm.group(0)), _oc_v)
                if _oc_k == 'request':
                    _oc_method = _oc_v.upper()
                elif _oc_k == 'header' and ':' in _oc_v:
                    _oc_hk, _oc_hv = _oc_v.split(':', 1)
                    _oc_headers[_oc_hk.strip().lower()] = _oc_hv.strip()
                elif _oc_k in ('data', 'data-raw', 'data-binary'):
                    _oc_body = _oc_v
            if _oc_headers.get('x-owncast-csrf-protection') != '1':
                _oc_emit(403, json.dumps({'success': False, 'message': 'missing CSRF header'}))
            if _oc_method == 'POST' and _oc_headers.get('content-type') != 'application/json':
                _oc_emit(400, json.dumps({'success': False, 'message': 'missing content-type'}))
            _oc_auth = _oc_headers.get('authorization', '')
            if not _oc_auth.startswith('Basic '):
                _oc_emit(401, 'Unauthorized')
            _oc_decoded = base64.b64decode(_oc_auth[6:]).decode('utf-8')
            _oc_state_path = root / 'owncast-api-state.json'
            _oc_state = json.loads(_oc_state_path.read_text()) if _oc_state_path.exists() else {
                'admin_password': 'abc123',
                'stream_keys': [{'key': 'abc123', 'comment': 'Default stream key'}],
                'rtmp_bind_address': '0.0.0.0',
            }
            if _oc_decoded != 'admin:' + _oc_state['admin_password']:
                _oc_emit(401, 'Unauthorized')
            if _oc_path == '/api/admin/config/streamkeys' and _oc_method == 'POST':
                _oc_val = json.loads(_oc_body).get('value')
                if not isinstance(_oc_val, list) or not _oc_val:
                    _oc_emit(200, json.dumps({'success': False, 'message': 'empty'}))
                _oc_state['stream_keys'] = _oc_val
                _oc_state_path.write_text(json.dumps(_oc_state))
                _oc_emit(200, json.dumps({'success': True, 'message': 'changed'}))
            elif _oc_path == '/api/admin/config/rtmpserverbindaddress' and _oc_method == 'POST':
                _oc_val = json.loads(_oc_body).get('value')
                if not isinstance(_oc_val, str) or not _oc_val:
                    _oc_emit(200, json.dumps({'success': False, 'message': 'empty bind'}))
                _oc_state['rtmp_bind_address'] = _oc_val
                _oc_state_path.write_text(json.dumps(_oc_state))
                _oc_emit(200, json.dumps({'success': True, 'message': 'rtmp address set'}))
            elif _oc_path == '/api/admin/config/adminpass' and _oc_method == 'POST':
                _oc_val = json.loads(_oc_body).get('value')
                if not isinstance(_oc_val, str) or not _oc_val:
                    _oc_emit(200, json.dumps({'success': False, 'message': 'empty'}))
                _oc_state['admin_password'] = _oc_val
                _oc_state_path.write_text(json.dumps(_oc_state))
                _oc_emit(200, json.dumps({'success': True, 'message': 'changed'}))
            elif _oc_path == '/api/admin/serverconfig' and _oc_method == 'GET':
                _oc_emit(200, json.dumps({'streamKeys': _oc_state['stream_keys'], 'rtmpServerAddress': _oc_state['rtmp_bind_address']}))
            else:
                _oc_emit(404, json.dumps({'success': False, 'message': 'not found'}))
        else:
            sys.exit(22)
    elif app == 'open-webui' and url.startswith('https://pypi.org/pypi/open-webui/'):
        if failure == 'download':
            sys.exit(22)
        import io, tarfile
        req_ver = version
        m = re.match(r'^https://pypi\.org/pypi/open-webui/([^/]+)/json$', url.split('?', 1)[0])
        if m:
            req_ver = m.group(1)
        whl_name = f'open_webui-{req_ver}-py3-none-any.whl'
        whl_bytes = (root / 'release.zip').read_bytes()
        sha = hashlib.sha256(whl_bytes).hexdigest()
        digests = {} if failure in ('checksum', 'missing-checksum') else {'sha256': ('0' * 64 if failure == 'corrupt-checksum' else sha)}
        sdist_name = f'open_webui-{req_ver}.tar.gz'
        sdist_path = root / sdist_name
        if not sdist_path.exists():
            lock_bytes = b'uvicorn==0.54.0 --hash=sha256:' + (b'1' * 64) + b'\n'
            with tarfile.open(sdist_path, 'w:gz') as tf:
                ti = tarfile.TarInfo(f'open_webui-{req_ver}/backend/requirements.lock')
                ti.size = len(lock_bytes)
                tf.addfile(ti, io.BytesIO(lock_bytes))
        sdist_sha = hashlib.sha256(sdist_path.read_bytes()).hexdigest()
        sdist_digests = {} if failure in ('checksum', 'missing-checksum') else {'sha256': ('0' * 64 if failure == 'corrupt-checksum' else sdist_sha)}
        payload = json.dumps({
            'info': {'name': 'open-webui', 'version': req_ver, 'requires_python': '<3.13.0a1,>=3.11'},
            'urls': [
                {'filename': whl_name, 'packagetype': 'bdist_wheel', 'url': f'https://files.pythonhosted.org/packages/fixture/{whl_name}', 'digests': digests},
                {'filename': sdist_name, 'packagetype': 'sdist', 'url': f'https://files.pythonhosted.org/packages/fixture/{sdist_name}', 'digests': sdist_digests},
            ],
        }).encode()
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_bytes(payload)
        else:
            sys.stdout.buffer.write(payload)
    elif app == 'open-webui' and re.match(r'^https://pypi\.org/pypi/(sympy|mpmath|networkx|jinja2)/([^/]+)/json$', url.split('?', 1)[0]):
        if failure == 'download':
            sys.exit(22)
        m = re.match(r'^https://pypi\.org/pypi/(sympy|mpmath|networkx|jinja2)/([^/]+)/json$', url.split('?', 1)[0])
        dep_pkg, dep_ver = m.group(1), m.group(2)
        dep_whl = f'{dep_pkg}-{dep_ver}-py3-none-any.whl'
        dep_digests = {} if failure in ('checksum', 'missing-checksum') else {'sha256': ('0' * 64 if failure == 'corrupt-checksum' else hashlib.sha256(dep_whl.encode()).hexdigest())}
        payload = json.dumps({
            'info': {'name': dep_pkg, 'version': dep_ver},
            'urls': [{'filename': dep_whl, 'packagetype': 'bdist_wheel', 'url': f'https://files.pythonhosted.org/packages/fixture/{dep_whl}', 'digests': dep_digests}],
        }).encode()
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_bytes(payload)
        else:
            sys.stdout.buffer.write(payload)
    elif app == 'open-webui' and url.startswith('https://files.pythonhosted.org/') and target and target != '/dev/null':
        if failure == 'download':
            sys.exit(22)
        fname = url.split('?', 1)[0].rsplit('/', 1)[-1]
        raw_bytes = (root / fname).read_bytes() if fname.endswith('.tar.gz') and (root / fname).exists() else (root / 'release.zip').read_bytes()
        publish(target, b'corrupt release' if failure == 'archive' else raw_bytes, url)
    elif app == 'open-webui' and url.startswith('https://download.pytorch.org/whl/cpu/torch'):
        if failure == 'download':
            sys.exit(22)
        links = [
            f'<a href="https://download-r2.pytorch.org/whl/cpu/torch-2.9.1%2Bcpu-{cp}-{cp}-manylinux_2_28_{arch_name}.whl#sha256={(hchar * 62) + cp[-2:]}">'
            f'torch-2.9.1+cpu-{cp}-{cp}-manylinux_2_28_{arch_name}.whl</a>'
            for cp in ('cp311', 'cp312')
            for arch_name, hchar in (('x86_64', 'a'), ('aarch64', 'b'))
        ]
        payload = ('<!DOCTYPE html><html><body>\n' + '\n'.join(links) + '\n</body></html>\n').encode()
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_bytes(payload)
        else:
            sys.stdout.buffer.write(payload)
    elif target and target != '/dev/null':
        if failure == 'download': sys.exit(22)
        bare = url.split('?', 1)[0]
        checksum_name = bare.rsplit('/', 1)[-1]
        selected_manifest = os.environ.get('AF_TEST_CHECKSUM_MANIFEST')
        if checksum_name in ('checksums.txt', 'sha256sums.txt', 'SHA256SUMS', 'SHA256SUMS.txt') or selected_manifest and checksum_name == selected_manifest:
            if checksum_opt_out() or selected_manifest and checksum_name != selected_manifest:
                sys.exit(22)
            asset_name = os.environ.get('AF_TEST_CHECKSUM_ASSET', 'release.tar.gz')
            payload = artifact_bytes(bare.rsplit('/', 1)[0] + '/' + asset_name)
            digest = hashlib.sha256(payload).hexdigest()
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(os.environ.get('AF_TEST_CHECKSUM_LISTING', digest + '  ' + asset_name + '\n'))
        elif bare.endswith(('.sha256', '.sha256sum')):
            if selected_manifest: sys.exit(22)
            if failure == 'corrupt-checksum':
                payload = artifact_bytes(url)
                digest = '0' * 64
            elif checksum_opt_out():
                sys.exit(22)
            else:
                payload = artifact_bytes(url)
                digest = hashlib.sha256(payload).hexdigest()
            name = bare.rsplit('/', 1)[-1]
            name = name[:-len('.sha256')] if name.endswith('.sha256') else name[:-len('.sha256sum')]
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(digest + '\n' + digest + '  ' + name + '\n')
        elif app == 'sshwifty' and checksum_name == 'SUM.sha512':
            asset_name = 'sshwifty_' + version + '-beta-release_linux_amd64.tar.gz'
            tar_bytes = (root / 'release.tar.gz').read_bytes()
            sha512 = 'f' * 128 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha512(tar_bytes).hexdigest()
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(sha512 + '  ./' + asset_name + '\n')
        elif failure == 'archive':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text('corrupt release')
        else:
            publish(target, artifact_bytes(url), url)
    elif app == 'notifiarr' and os.environ.get('AF_FIXTURE_NOTIFIARR_GZIP') and '/repos/Notifiarr/notifiarr/releases/' in url:
        name = 'notifiarr.amd64.linux.gz'
        digest = hashlib.sha256((root / 'notifiarr.linux.gz').read_bytes()).hexdigest()
        if failure == 'corrupt-release-digest':
            digest = '0' * 64
        print(json.dumps({'tag_name': 'v' + version, 'assets': [{
            'name': name, 'digest': 'sha256:' + digest,
            'browser_download_url': 'https://github.com/Notifiarr/notifiarr/releases/download/v' + version + '/' + name,
        }]}))
    elif app == 'code-server' and '/repos/coder/code-server/releases' in url:
        asset_name = 'code-server-' + version + '-linux-amd64.tar.gz'
        digest = hashlib.sha256((root / 'release.tar.gz').read_bytes()).hexdigest()
        if failure in ('corrupt-checksum', 'corrupt-release-digest'):
            digest = '0' * 64
        asset = {'name': asset_name, 'browser_download_url': 'https://github.com/coder/code-server/releases/download/v' + version + '/' + asset_name}
        if failure not in ('checksum', 'missing-checksum'):
            asset['digest'] = 'sha256:' + digest
        print(json.dumps({'tag_name': 'v' + version, 'draft': False, 'prerelease': False, 'assets': [asset]}))
    elif app == 'ollama' and '/repos/ollama/ollama/releases' in url:
        assets = []
        for asset_name in ('ollama-linux-amd64.tar.zst', 'ollama-linux-amd64-rocm.tar.zst'):
            if (root / asset_name).is_file():
                digest = hashlib.sha256((root / asset_name).read_bytes()).hexdigest()
                if failure in ('corrupt-checksum', 'corrupt-release-digest'):
                    digest = '0' * 64
                asset = {'name': asset_name, 'browser_download_url': 'https://github.com/ollama/ollama/releases/download/v' + version + '/' + asset_name}
                if failure not in ('checksum', 'missing-checksum'):
                    asset['digest'] = 'sha256:' + digest
                assets.append(asset)
        print(json.dumps({'tag_name': 'v' + version, 'draft': False, 'prerelease': False, 'assets': assets}))
    elif app == 'photoprism' and '/repos/photoprism/photoprism/releases' in url:
        asset_name = 'photoprism_' + version + '-linux-amd64.tar.gz'
        digest = hashlib.sha256((root / 'release.tar.gz').read_bytes()).hexdigest()
        if failure in ('corrupt-checksum', 'corrupt-release-digest'):
            digest = '0' * 64
        asset = {'name': asset_name, 'browser_download_url': 'https://github.com/photoprism/photoprism/releases/download/' + version + '/' + asset_name}
        if failure not in ('checksum', 'missing-checksum'):
            asset['digest'] = 'sha256:' + digest
        release = {'tag_name': version, 'assets': [asset]}
        print(json.dumps(release if '/releases/' in url.split('?', 1)[0] and not url.split('?', 1)[0].endswith('/releases') else [release]))
    elif app == 'listenarr' and '/repos/Listenarrs/Listenarr/releases' in url:
        bare_url = url.split('?', 1)[0]
        if os.environ.get('AF_FIXTURE_LISTENARR_RELEASES_FILE'):
            releases = json.loads(pathlib.Path(os.environ['AF_FIXTURE_LISTENARR_RELEASES_FILE']).read_text())
            if '/releases/tags/' in bare_url:
                import urllib.parse
                req_tag = urllib.parse.unquote(bare_url.split('/releases/tags/', 1)[1])
                matched = next((item for item in releases if item.get('tag_name') == req_tag), None)
                if matched is None:
                    sys.exit(22)
                print(json.dumps(matched))
            else:
                print(json.dumps(releases))
        else:
            digest = hashlib.sha256((root / 'release.zip').read_bytes()).hexdigest()
            if failure in ('corrupt-checksum', 'corrupt-release-digest'):
                digest = '0' * 64
            def _make_listenarr_release(rel_tag):
                ver_clean = rel_tag[1:] if rel_tag.startswith(('v', 'V')) else rel_tag
                asset_name = 'listenarr-' + ver_clean + '-linux-x64.zip'
                asset = {
                    'name': asset_name,
                    'browser_download_url': 'https://github.com/Listenarrs/Listenarr/releases/download/' + rel_tag + '/' + asset_name,
                }
                if failure not in ('checksum', 'missing-checksum'):
                    asset['digest'] = 'sha256:' + digest
                return {
                    'tag_name': rel_tag,
                    'prerelease': True,
                    'draft': False,
                    'html_url': 'https://github.com/Listenarrs/Listenarr/releases/tag/' + rel_tag,
                    'assets': [asset],
                }
            if '/releases/tags/' in bare_url:
                import urllib.parse
                req_tag = urllib.parse.unquote(bare_url.split('/releases/tags/', 1)[1])
                print(json.dumps(_make_listenarr_release(req_tag)))
            else:
                print(json.dumps([_make_listenarr_release('v' + version)]))
    elif app == 'sshwifty' and '/repos/nirui/sshwifty/releases' in url:
        asset_name = 'sshwifty_' + version + '-beta-release_linux_amd64.tar.gz'
        tag = version + '-beta-release-prebuild'
        tar_bytes = (root / 'release.tar.gz').read_bytes()
        digest = hashlib.sha256(tar_bytes).hexdigest()
        sum_text = (hashlib.sha512(tar_bytes).hexdigest() + '  ./' + asset_name + '\n').encode()
        sum_digest = hashlib.sha256(sum_text).hexdigest()
        if failure in ('corrupt-checksum', 'corrupt-release-digest'):
            digest = '0' * 64
        asset = {
            'name': asset_name,
            'browser_download_url': 'https://github.com/nirui/sshwifty/releases/download/' + tag + '/' + asset_name,
        }
        sum_asset = {
            'name': 'SUM.sha512',
            'browser_download_url': 'https://github.com/nirui/sshwifty/releases/download/' + tag + '/SUM.sha512',
        }
        if failure not in ('checksum', 'missing-checksum'):
            asset['digest'] = 'sha256:' + digest
            sum_asset['digest'] = 'sha256:' + sum_digest
        print(json.dumps({'tag_name': tag, 'prerelease': False, 'draft': False, 'assets': [asset, sum_asset]}))
    elif app == 'stash' and '/repos/stashapp/stash/releases/tags/' in url:
        req_tag = url.split('?', 1)[0].split('/releases/tags/', 1)[1]
        if failure == 'missing-release':
            sys.exit(22)
        payload = (root / 'host-command').read_bytes()
        digest = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(payload).hexdigest()
        assets = []
        for asset_name in ('stash-linux', 'stash-linux-arm64v8'):
            item = {'name': asset_name, 'browser_download_url': 'https://github.com/stashapp/stash/releases/download/' + req_tag + '/' + asset_name}
            if failure not in ('checksum', 'missing-checksum'):
                item['digest'] = 'sha256:' + digest
            assets.append(item)
        print(json.dumps({'tag_name': req_tag, 'draft': False, 'prerelease': failure == 'prerelease', 'assets': assets}))
    elif app == 'trilium' and '/repos/TriliumNext/Trilium/releases' in url:
        bare_url = url.split('?', 1)[0]
        if failure == 'download':
            sys.exit(22)
        def _make_trilium_release(rel_tag):
            assets = []
            for tr_arch in ('x64', 'arm64'):
                asset_name = 'TriliumNotes-Server-' + rel_tag + '-linux-' + tr_arch + '.tar.xz'
                asset_url = 'https://github.com/TriliumNext/Trilium/releases/download/' + rel_tag + '/' + asset_name
                asset = {'name': asset_name, 'browser_download_url': asset_url}
                if failure in ('corrupt-checksum', 'corrupt-release-digest'):
                    asset['digest'] = 'sha256:' + ('0' * 64)
                elif failure not in ('checksum', 'missing-checksum'):
                    asset['digest'] = 'sha256:' + hashlib.sha256(artifact_bytes(asset_url)).hexdigest()
                assets.append(asset)
            return {'tag_name': rel_tag, 'prerelease': False, 'draft': False, 'assets': assets}
        if '/releases/tags/' in bare_url:
            import urllib.parse
            req_tag = urllib.parse.unquote(bare_url.split('/releases/tags/', 1)[1])
            if req_tag == os.environ.get('AF_FIXTURE_MISSING_TAG', 'v99.99.99'):
                sys.exit(22)
            print(json.dumps(_make_trilium_release(req_tag)))
        else:
            print(json.dumps([
                {'tag_name': 'web-clipper-v1.1.1', 'prerelease': False, 'draft': False, 'assets': []},
                {'tag_name': 'v99.0.0-rc.1', 'prerelease': True, 'draft': False, 'assets': []},
                _make_trilium_release('v' + version),
            ]))
    elif any('ifconfig.me' in entry for entry in arguments): print('192.0.2.2')
    elif any('http_code' in entry for entry in arguments):
        bare_url = url.split('?', 1)[0]
        if app == 'rclone' and not config_sources and (bare_url.endswith('/core/version') or bare_url.endswith('/metrics')):
            print('401')
        elif app == 'gokapi' and bare_url.endswith('/setup/start'):
            print('404')
        else:
            print('200')
    elif any('127.0.0.1' in entry for entry in arguments):
        if failure == 'readiness': sys.exit(22)
        if app == 'prometheus' and url.endswith('/api/v1/status/buildinfo'):
            print(json.dumps({'status': 'success', 'data': {'version': '1.0.0' if failure == 'prometheus-version' else version}}))
        elif app == 'prometheus' and url == 'http://127.0.0.1:9100/metrics':
            observed_version = '1.0.0' if failure == 'exporter-version' else '1.8.2'
            print('node_exporter_build_info{version="' + observed_version + '"} 1')
        elif app == 'gokapi' and url.split('?', 1)[0].endswith('/login'):
            print('<!doctype html><html lang="en"><body><h1>Login</h1></body></html>')
        else:
            print(json.dumps({'status': 'ok' if app == 'maintainerr' else 'OK', 'database': 'ok', 'version': version, 'apiKey': 'retained-api-key'}))
    elif app == 'radicale' and url.startswith('https://pypi.org/pypi/'):
        _m = re.match(r'^https://pypi\.org/pypi/([^/]+)(?:/([^/]+))?/json$', url.split('?', 1)[0])
        if not _m: sys.exit(22)
        _pkg = re.sub(r'[-_.]+', '-', _m.group(1)).lower()
        _ver = _m.group(2) or version
        _deps = {'radicale': ['defusedxml', 'passlib>=1.9.6', 'vobject>=0.9.6'], 'vobject': ['python-dateutil>=2.7.0', 'pytz', 'six', 'tzdata'], 'python-dateutil': ['six>=1.5']}.get(_pkg, [])
        _fn = _pkg.replace('-', '_') + '-' + _ver + '-py3-none-any.whl'
        _sha = hashlib.sha256((_pkg + '==' + _ver).encode()).hexdigest()
        print(json.dumps({'info': {'name': _m.group(1), 'version': _ver, 'requires_python': '>=3.9', 'requires_dist': _deps}, 'urls': [{'packagetype': 'bdist_wheel', 'filename': _fn, 'url': 'https://files.pythonhosted.org/packages/fixture/' + _fn, 'digests': {'sha256': _sha}}]}))
    elif url.split('?', 1)[0].endswith(('.tar.gz', '.tgz', '.tar.xz', '.zip')):
        sys.stdout.buffer.write(artifact_bytes(url))
    else:
        print(json.dumps({'tag_name': 'v' + version, 'token': 'fixture-token', 'assets': [], 'fixture_url': url}))
elif command == 'jq':
    incoming = sys.stdin.read()
    query = next((entry for entry in arguments if entry.lstrip().startswith(('.', 'if ', '[', 'first('))), '')
    if app == 'notifiarr' and os.environ.get('AF_FIXTURE_NOTIFIARR_GZIP'):
        sys.exit(subprocess.run(['/usr/bin/jq', *arguments], input=incoming, text=True).returncode)
    elif 'token' in query: print('fixture-token')
    elif app in ('vaultwarden', 'silo'):
        data = json.loads(incoming)
        if '.manifests' in query:
            arch = arguments[arguments.index('arch') + 1]
            for manifest in data.get('manifests', []):
                platform = manifest.get('platform', {})
                if platform.get('os') == 'linux' and platform.get('architecture') == arch:
                    if arch != 'arm' or platform.get('variant') == 'v7':
                        print(manifest['digest'])
                        break
        elif '.config.digest' in query:
            print(data.get('config', {}).get('digest', ''))
        elif 'org.opencontainers.image.revision' in query:
            print(data.get('config', {}).get('Labels', {}).get('org.opencontainers.image.revision', ''))
        elif 'org.opencontainers.image.version' in query:
            print(data.get('config', {}).get('Labels', {}).get('org.opencontainers.image.version', ''))
        elif '.layers' in query:
            for layer in data.get('layers', []):
                print(layer['digest'])
        else:
            sys.exit(2)
    elif '.layers' in query or '.manifests' in query: print('sha256:' + hashlib.sha256((root / 'release.tar.gz').read_bytes()).hexdigest())
    elif 'digest' in query and any('obsidian-invidious' in argument for argument in arguments):
        print('sha256:' + hashlib.sha256((root / 'obsidian-invidious.tar.gz').read_bytes()).hexdigest())
    elif 'digest' in query: print('sha256:' + hashlib.sha256((root / 'release.tar.gz').read_bytes()).hexdigest())
    elif 'browser_download_url' in query:
        if app == 'invidious':
            metadata = json.loads(incoming)
            repository = metadata['fixture_url'].split('/repos/', 1)[1].split('/releases/', 1)[0]
            name = arguments[arguments.index('name') + 1] if 'name' in arguments else 'fixture.tar.gz'
            print('https://github.com/' + repository + '/releases/download/v2.1.0/' + name)
        elif app == 'kasmvnc': print('https://github.com/kasmtech/KasmVNC/releases/download/v' + version + '/fixture.deb')
        else: print('https://fixture.invalid/release.' + ('zip' if app == 'listenarr' else 'tar.gz'))
    elif 'tag_name' in query or '.[0].name' in query: print(version if 'ltrimstr' in query else 'v' + version)
    elif '.name' in query: print('fixture.tar.gz')
    else:
        sys.exit(subprocess.run(['/usr/bin/jq', *arguments], input=incoming, text=True).returncode)
elif command == 'git' and app == 'bookstack':
    os.execv('/usr/bin/git', ['/usr/bin/git', *arguments])
elif command == 'git':
    if 'clone' in arguments:
        if failure in ('clone', 'build'): sys.exit(76)
        destination = pathlib.Path(arguments[-1])
        shutil.copytree(root / 'repository', destination, dirs_exist_ok=True)
        pkg_json = destination / 'package.json'
        if pkg_json.is_file():
            pkg_data = json.loads(pkg_json.read_text())
            if pkg_data.get('version') != version:
                pkg_data['version'] = version
                pkg_json.write_text(json.dumps(pkg_data) + '\n')
    elif 'pull' in arguments and failure == 'pull': sys.exit(76)
    elif 'ls-remote' in arguments:
        if arguments[-1] == 'HEAD': print('abcdef1234567890abcdef1234567890abcdef12\tHEAD')
        else: print('abcdef123456\trefs/tags/v' + version)
    elif app == 'cloudplow' and 'rev-parse' in arguments: print('abcdef1234567890abcdef1234567890abcdef12')
    elif 'rev-parse' in arguments or 'rev-list' in arguments: print('abcdef123456')
    else: print('v' + version)
elif command in ('npm', 'yarn', 'pnpm'):
    if failure == 'build': sys.exit(74)
    if '--prefix' in arguments:
        directory = pathlib.Path(arguments[arguments.index('--prefix') + 1]) / 'node_modules'
        for name in ('n8n', 'thelounge', 'pnpm', 'flood'):
            install_stub(directory / '.bin' / name)
            install_stub(directory / name / 'bin' / name)
        if app == 'nodered':
            usercfg = os.environ.get('NPM_CONFIG_USERCONFIG') or os.environ.get('npm_config_userconfig') or ''
            globalcfg = os.environ.get('NPM_CONFIG_GLOBALCONFIG') or os.environ.get('npm_config_globalconfig') or ''
            if usercfg and globalcfg and os.path.realpath(usercfg) == os.path.realpath(globalcfg):
                sys.stderr.write('npm error double-loading config\n')
                sys.exit(1)
            pkg_spec = arguments[-1] if arguments else ''
            nr_ver = pkg_spec.split('@', 1)[1] if pkg_spec.startswith('node-red@') else version
            install_stub(directory / '.bin' / 'node-red')
            install_stub(directory / 'node-red' / 'red.js')
            write_file(directory / 'node-red' / 'package.json', json.dumps({'name': 'node-red', 'version': nr_ver}) + '\n')
            write_file(directory.parent / 'package-lock.json', json.dumps({
                'name': 'nodered',
                'lockfileVersion': 3,
                'packages': {
                    '': {'name': 'nodered', 'dependencies': {'node-red': nr_ver}},
                    'node_modules/node-red': {
                        'version': nr_ver,
                        'resolved': f'https://registry.npmjs.org/node-red/-/node-red-{nr_ver}.tgz',
                        'integrity': 'sha512-fixtureVerifiedMatrixIntegrity==',
                    },
                },
            }) + '\n')
    else:
        directory = pathlib.Path.cwd()
        if directory.is_relative_to(root):
            for name in ('node_modules/.bin/vite', 'dist/index.html', 'build/index.js', 'dist/metube/browser/index.html'):
                write_file(directory / name, 'built fixture\n', True)
elif command == 'node':
    if '-v' in arguments or '--version' in arguments: print('v24.1.0')
    elif '-p' in arguments: print('pnpm@10.5.0' if 'packageManager' in arguments[-1] else version)
    elif app == 'nodered' and any('bcryptjs' in entry for entry in arguments):
        pw = sys.stdin.read()
        if not pw: sys.exit(2)
        print('$2b$10$' + (hashlib.sha256(pw.encode()).hexdigest() + 'A' * 53)[:53])
    elif app == 'nodered' and any('httpAdminRoot' in entry for entry in arguments):
        sys.exit(0)
    elif any('process.argv' in entry for entry in arguments) and arguments:
        username = arguments[-1]
        write_file(root / 'var/lib/thelounge/users' / (username + '.json'), '{"password":"fixture-hash"}\n')
    elif any('thelounge' in entry for entry in arguments) and '-v' in arguments: print(version)
elif command in ('sudo', 'runuser', 'su'):
    if app == 'ntfy' and 'user' in arguments and any(pathlib.Path(entry).name == 'ntfy' for entry in arguments):
        import contextlib, sqlite3
        user_idx = arguments.index('user')
        rest = arguments[user_idx + 1:]
        config_path = os.environ.get('NTFY_CONFIG_FILE', '')
        filtered = []
        pos = 0
        while pos < len(rest):
            if rest[pos].startswith('--config='):
                config_path = rest[pos].split('=', 1)[1]
                pos += 1
            elif rest[pos] in ('--config', '-c') and pos + 1 < len(rest):
                config_path = rest[pos + 1]
                pos += 2
            else:
                filtered.append(rest[pos])
                pos += 1
        subcmd = filtered[0] if filtered else ''
        subargs = filtered[1:]
        auth_file = str(root / 'var/lib/ntfy/user.db')
        if config_path and pathlib.Path(config_path).is_file():
            for cfg_line in pathlib.Path(config_path).read_text().splitlines():
                if cfg_line.startswith((' ', '\t')):
                    continue
                m = re.match(r'^auth[-_]file\s*:\s*["\']?([^"\'#]+)["\']?', cfg_line)
                if m:
                    auth_file = m.group(1).strip()
        if not os.path.exists(auth_file):
            sys.stderr.write('auth-file does not exist; please start the server at least once to create it\n')
            sys.exit(1)
        with contextlib.closing(sqlite3.connect(auth_file)) as db, db:
            db.execute('CREATE TABLE IF NOT EXISTS user (username TEXT PRIMARY KEY, password TEXT NOT NULL, role TEXT NOT NULL)')
            if subcmd == 'list':
                for uname, urole in db.execute('SELECT username, role FROM user ORDER BY username').fetchall():
                    print(f'user {uname} (role: {urole}, tier: none)')
                print('user * (role: anonymous, tier: none)')
            elif subcmd == 'add':
                role = next((a.split('=', 1)[1] for a in subargs if a.startswith('--role=')), 'user')
                username = next((a for a in subargs if not a.startswith('-')), '')
                pw = os.environ.get('NTFY_PASSWORD', '')
                if not username or not pw:
                    sys.exit(1)
                if '--ignore-exists' in subargs:
                    db.execute('INSERT OR IGNORE INTO user(username, password, role) VALUES (?, ?, ?)', (username, pw, role))
                else:
                    if db.execute('SELECT 1 FROM user WHERE username=?', (username,)).fetchone():
                        sys.exit(1)
                    db.execute('INSERT INTO user(username, password, role) VALUES (?, ?, ?)', (username, pw, role))
            elif subcmd == 'change-pass':
                username = next((a for a in subargs if not a.startswith('-')), '')
                pw = os.environ.get('NTFY_PASSWORD', '')
                if not username or not pw:
                    sys.exit(1)
                db.execute('UPDATE user SET password=? WHERE username=?', (pw, username))
            elif subcmd == 'change-role':
                positional = [a for a in subargs if not a.startswith('-')]
                if len(positional) != 2:
                    sys.exit(1)
                db.execute('UPDATE user SET role=? WHERE username=?', (positional[1], positional[0]))
            else:
                sys.exit(1)
        sys.exit(0)
    if app == 'vikunja' and 'user' in arguments and any(entry in arguments for entry in ('create', 'reset-password')):
        import contextlib, sqlite3
        sub = 'create' if 'create' in arguments else 'reset-password'
        if sub == 'create' and failure in ('account-create', 'account-rotate', 'account-exists'):
            sys.exit(76)
        if sub == 'reset-password' and failure == 'account-rotate':
            sys.exit(77)
        sys.stdout.write('Enter Password: ')
        sys.stdout.flush()
        pw1 = sys.stdin.readline().rstrip('\r\n')
        sys.stdout.write('\nConfirm Password: ')
        sys.stdout.flush()
        pw2 = sys.stdin.readline().rstrip('\r\n')
        sys.stdout.write('\n')
        sys.stdout.flush()
        if pw1 != pw2:
            sys.stdout.write("CRITICAL Passwords don't match!\n")
            sys.stdout.flush()
            sys.exit(0)
        db_path = root / 'var/lib/vikunja/vikunja.db'
        db_path.parent.mkdir(parents=True, exist_ok=True)
        with contextlib.closing(sqlite3.connect(db_path)) as db, db:
            db.execute('CREATE TABLE IF NOT EXISTS users (id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT UNIQUE NOT NULL, email TEXT NOT NULL, password TEXT NOT NULL)')
            if sub == 'create':
                cli_args = arguments[arguments.index('create') + 1:]
                username = cli_args[cli_args.index('-u') + 1] if '-u' in cli_args[:-1] else 'admin'
                email = cli_args[cli_args.index('-e') + 1] if '-e' in cli_args[:-1] else f'{username}@localhost.localdomain'
                db.execute('INSERT OR REPLACE INTO users(username, email, password) VALUES (?, ?, ?)', (username, email, pw1))
                print('User was created successfully.', flush=True)
            else:
                username = arguments[-1]
                db.execute('UPDATE users SET password=? WHERE username=?', (pw1, username))
                print('Password updated successfully.', flush=True)
        sys.exit(0)
    program = sys.stdin.read()
    if app == 'code-server' and any(entry.endswith('/opt/code-server/lib/node') for entry in arguments):
        import base64
        if not program:
            sys.exit(1)
        salt = base64.b64encode(b'fixture-argon2-salt').decode('ascii').rstrip('=')
        digest = base64.b64encode(hashlib.sha256(program.encode('utf-8')).digest()).decode('ascii').rstrip('=')
        print(f'$argon2id$v=19$m=65536,t=3,p=4${salt}${digest}')
    if app == 'photoprism' and 'migrate' in arguments:
        import contextlib, sqlite3
        storage_dir = pathlib.Path(os.environ.get('PHOTOPRISM_STORAGE_PATH') or (root / 'var/lib/photoprism/storage'))
        dsn = os.environ.get('PHOTOPRISM_DATABASE_DSN', '').strip()
        if dsn:
            candidate = dsn.removeprefix('file:').split('?', 1)[0].strip()
            database_path = pathlib.Path(candidate) if os.path.isabs(candidate) else (storage_dir / candidate)
        else:
            database_path = storage_dir / 'index.db'
        database_path.parent.mkdir(parents=True, exist_ok=True)
        with contextlib.closing(sqlite3.connect(database_path)) as database, database:
            database.execute('CREATE TABLE IF NOT EXISTS auth_users (id INTEGER PRIMARY KEY, user_uid TEXT UNIQUE, user_name TEXT, super_admin INTEGER, can_login INTEGER, deleted_at TEXT)')
            database.execute('CREATE TABLE IF NOT EXISTS passwords (uid TEXT PRIMARY KEY, hash TEXT)')
            database.execute("INSERT OR IGNORE INTO auth_users (id, user_uid, user_name, super_admin, can_login, deleted_at) VALUES (1, 'u0000000000admin', ?, 1, 1, NULL)", (os.environ.get('PHOTOPRISM_ADMIN_USER', 'admin').strip().lower(),))
            if os.environ.get('PHOTOPRISM_ADMIN_PASSWORD'):
                database.execute("INSERT OR IGNORE INTO passwords (uid, hash) VALUES ('u0000000000admin', ?)", ('$2a$12$' + 'a' * 53,))
    if app == 'adguardhome' and arguments[-1:] == ['--version']:
        print('AdGuard Home, version v' + version)
    if command == 'runuser' and 'psql' in arguments and 'SELECT (SELECT count(*) FROM pg_database' in program:
        print('0')
    if command == 'runuser' and 'psql' in arguments:
        joined_args = ' '.join(arguments)
        if 'SHOW server_version_num' in joined_args:
            print('170004')
        elif 'SHOW port' in joined_args:
            print('5432')
        elif 'pg_available_extensions' in joined_args:
            print('0.8.0')
    if app == 'seedcross' and 'operator_settings = importlib.import_module' in program:
        assert command == 'su' and arguments[:3] == ['-s', '/bin/bash', 'seedcross']
        sys.exit(subprocess.run(['/usr/bin/python3', '-c', program], cwd=root / 'opt/seedcross').returncode)
    if failure == 'build' and app == 'invidious' and any('make' in entry for entry in arguments): sys.exit(74)
    if failure == 'migration' and any('migrate' in entry for entry in arguments): sys.exit(75)
    if app == 'seedcross' and any('manage.py shell' in entry for entry in arguments):
        import types
        account_path = root / 'seedcross-account.json'
        class FixtureUser:
            def __init__(self, record): self.__dict__.update(record)
            def set_password(self, password): self.password = password
            def save(self): write_file(account_path, json.dumps(self.__dict__))
        class FixtureUsers:
            @staticmethod
            def filter(**criteria):
                record = json.loads(account_path.read_text()) if account_path.exists() else {}
                return types.SimpleNamespace(exists=lambda: bool(record) and all(record.get(key) == value for key, value in criteria.items()))
            @staticmethod
            def get_or_create(username):
                created = not account_path.exists()
                record = {'username': username} if created else json.loads(account_path.read_text())
                assert record['username'] == username
                return FixtureUser(record), created
        class FixtureUserModel:
            objects = FixtureUsers()
        for name in ('django', 'django.contrib', 'django.contrib.auth'):
            sys.modules[name] = types.ModuleType(name)
        sys.modules['django.contrib.auth'].get_user_model = lambda: FixtureUserModel
        exec(compile(program, '<seedcross-account-bootstrap>', 'exec'), {'__name__': '__main__'})
    if any(pathlib.Path(argument).name == 'rustc' for argument in arguments) and '--version' in arguments:
        selected_version = os.environ.get('AF_FIXTURE_RUST_TOOLCHAIN_VERSION', '1.90.0') if any('rust-toolchain-' in argument for argument in arguments) else os.environ.get('AF_FIXTURE_RUST_VERSION', '1.89.0')
        print('rustc ' + selected_version + ' (fixture)')
    if app == 'homeassistant' and 'bash' in arguments:
        for name in ('python', 'pip', 'hass'): install_stub(root / 'srv/homeassistant/bin' / name)
    if any('thelounge' in entry for entry in arguments):
        write_file(root / 'var/lib/thelounge/users/admin.json', '{"password":"fixture-hash"}\n')
    if any('syncthing' in entry for entry in arguments) and 'generate' in arguments:
        write_file(root / 'var/lib/syncthing/config.xml', '<configuration><gui><user>admin</user><password>fixture-hash</password></gui></configuration>\n')
    if app == 'upsnap' and 'migrate' in arguments:
        import sqlite3
        db_path = root / 'var/lib/upsnap/pb_data/data.db'
        db_path.parent.mkdir(parents=True, exist_ok=True)
        conn = sqlite3.connect(db_path)
        conn.execute('CREATE TABLE IF NOT EXISTS _superusers (id TEXT PRIMARY KEY, email TEXT UNIQUE, emailVisibility INTEGER, password TEXT, tokenKey TEXT UNIQUE, verified INTEGER, created TEXT, updated TEXT)')
        conn.commit()
        conn.close()
    if '--' in arguments:
        inner = arguments[arguments.index('--') + 1:]
        if inner and pathlib.Path(inner[0]).name == 'timeout':
            inner = inner[1:]
            while inner and inner[0].startswith('-'):
                tok = inner[0]
                inner = inner[2:] if tok in ('-k', '-s', '--kill-after', '--signal') else inner[1:]
            if inner: inner = inner[1:]
        if inner and pathlib.Path(inner[0]).name == 'env':
            inner = inner[1:]
            while inner and (inner[0].startswith('-') or '=' in inner[0]): inner = inner[1:]
        if app == 'open-webui' and inner and (pathlib.Path(inner[0]).name in ('python3', 'python', 'pip', 'pip3') or re.fullmatch(r'python3\.1[0-4]', pathlib.Path(inner[0]).name)):
            sys.exit(subprocess.run(inner).returncode)
        if app == 'bookstack' and inner and inner[0] == 'git':
            rmap = json.loads((root / 'app-repos.json').read_text())
            local_repo = rmap.get(version) or rmap['default']
            rewritten = []
            for a in inner[1:]:
                if a == 'https://github.com/BookStackApp/BookStack.git': rewritten.append(f'file://{local_repo}')
                elif a == 'https://github.com/laravel/framework.git': rewritten.append(f'file://{root / "vendor-repos/laravel/framework"}')
                else: rewritten.append(a)
            if failure == 'build' and 'fetch' in rewritten and any('vendor-repos' in a for a in rewritten): sys.exit(74)
            env = {**os.environ, 'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': '/dev/null', 'GIT_ATTR_NOSYSTEM': '1'}
            sys.exit(subprocess.run(['/usr/bin/git', '-c', 'protocol.file.allow=always', *rewritten], env=env).returncode)
        if inner and inner[0] in ('git', 'cp', 'mkdir', 'tar'):
            sys.exit(subprocess.run(inner).returncode)
        if app == 'piped' and inner[:3] == ['python3', '-I', '-']:
            sys.exit(subprocess.run([sys.executable, *inner[1:]], input=program, text=True).returncode)
        if app == 'vikunja' and inner[:3] == ['python3', '-I', '-c']:
            sys.exit(subprocess.run([sys.executable, *inner[1:]], stdin=subprocess.DEVNULL).returncode)
        if app == 'nodered' and inner and pathlib.Path(inner[0]).name == 'node':
            sys.exit(subprocess.run(inner, input=program, text=True).returncode)
    if app == 'gitea' and 'create' in arguments and '--random-password' in arguments:
        import contextlib, sqlite3
        database_path = root / 'var/lib/gitea/data/gitea.db'
        database_path.parent.mkdir(parents=True, exist_ok=True)
        with contextlib.closing(sqlite3.connect(database_path)) as database, database:
            database.execute('CREATE TABLE IF NOT EXISTS user (lower_name TEXT PRIMARY KEY, passwd TEXT, salt TEXT, passwd_hash_algo TEXT)')
            username = arguments[arguments.index('--username') + 1].lower()
            if database.execute('SELECT 1 FROM user WHERE lower_name=?', (username,)).fetchone(): sys.exit(1)
            database.execute('INSERT INTO user(lower_name) VALUES(?)', (username,))
    if any('maintenance:install' == entry for entry in arguments):
        database_config = {
            'dbtype': 'mysql', 'dbname': 'nextcloud', 'dbhost': 'localhost',
            'dbuser': 'nextclouduser', 'dbpassword': os.environ['AF_NEXTCLOUD_DB_PASS'],
            'datadirectory': str(root / 'var/lib/nextcloud/data'),
        }
        write_file(root / 'var/www/nextcloud/config/config.php', '<?php $CONFIG = [' +
                   ', '.join(json.dumps(key) + ' => ' + json.dumps(value) for key, value in database_config.items()) + '];\n')
    if any('SHOW port' in entry for entry in arguments): print('5432')
    if any(pathlib.Path(entry).name == 'cargo' for entry in arguments) and '--manifest-path' in arguments:
        if failure in ('build', 'pip-build'):
            sys.exit(74)
        manifest = pathlib.Path(arguments[arguments.index('--manifest-path') + 1])
        write_file(manifest.parent / 'target/release/piped-proxy', 'fixture-proxy\n', True)
    for entry in arguments:
        if entry.startswith(str(root)) and pathlib.Path(entry).is_dir():
            directory = pathlib.Path(entry)
            if 'palate-build' in entry: write_file(directory / '.next/BUILD_ID', 'fixture-build\n')
            if 'backend-build' in entry: write_file(directory / 'build/libs/piped-1.0-all.jar', 'fixture-jar\n')
elif command == 'install':
    selected = []
    position = 0
    while position < len(arguments):
        if arguments[position] in ('-o', '-g'):
            position += 2
        else:
            selected.append(arguments[position])
            position += 1
    os.execv('/usr/bin/install', ['/usr/bin/install', *selected])
elif command == 'apt-get':
    if failure == 'apt' and (arguments[-1] == 'netdata' or any(arg.startswith('mergerfs=') for arg in arguments)): sys.exit(100)
    if os.environ.get('AF_FIXTURE_PERSISTENT_APT') == '1':
        state_file = root / 'dpkg-state.json'
        state = json.loads(state_file.read_text()) if state_file.exists() else {}
        for argument in arguments[1:]:
            package, separator, requested = argument.partition('=')
            if package not in ('grafana', 'wireguard', 'wireguard-tools', 'mergerfs'):
                continue
            if arguments[0] == 'remove':
                state.pop(package, None)
                if package == 'grafana': (root / 'usr/share/grafana/bin/grafana-server').unlink(missing_ok=True)
            elif arguments[0] == 'install':
                if separator and os.environ.get('AF_FIXTURE_APT_ROLLBACK_FAILURE') == '1':
                    sys.exit(100)
                selected = requested if separator else version
                if state.get(package) != selected or '--reinstall' in arguments:
                    if package == 'grafana': write_file(root / 'usr/share/grafana/bin/grafana-server', 'package-runtime-' + selected + '\n')
                    state[package] = selected
        state_file.write_text(json.dumps(state))
elif command == 'dpkg':
    if '--compare-versions' in arguments:
        if os.path.exists('/usr/bin/dpkg'):
            sys.exit(subprocess.run(['/usr/bin/dpkg', *arguments]).returncode)
        sys.path.insert(0, '__AF_TESTS_DIR__')
        from installer_test_helpers import dpkg_compare_versions_exit_code
        sys.exit(dpkg_compare_versions_exit_code(arguments))
    print('amd64' if '--print-architecture' in arguments else '')
elif command == 'dpkg-deb': print(version)
elif command == 'apt-cache':
    if len(arguments) >= 2 and arguments[0] == 'policy' and arguments[1].split(':', 1)[0] in ('libvips42t64', 'libvips42'):
        print(arguments[1].split(':', 1)[0] + ':\n  Installed: (none)\n  Candidate: 8.16.1-1')
elif command == 'dpkg-query':
    selected = '8.16.1-1' if arguments and arguments[-1].split(':', 1)[0] in ('libvips42t64', 'libvips42') else version
    if os.environ.get('AF_FIXTURE_PERSISTENT_APT') == '1':
        state_file = root / 'dpkg-state.json'
        state = json.loads(state_file.read_text()) if state_file.exists() else {}
        selected = state.get(arguments[-1])
        if selected is None:
            sys.exit(1)
    print(('installed ' if any('db:Status-Status' in argument for argument in arguments) else '') + selected)
elif command == 'uname': print('x86_64')
elif command == 'id':
    if arguments and arguments[-1] == 'af-maintainerr-build' and not (root / 'builder-user').exists(): sys.exit(1)
    print('1000')
elif command == 'getent' and app == 'bookstack' and len(arguments) >= 2 and arguments[1] == 'bookstack-build' and (root / f'bookstack-build-{arguments[0]}').exists():
    print('bookstack-build:x:999:')
    sys.exit(0)
elif command == 'getent': sys.exit(2)
elif command in ('pgrep', 'pkill'): sys.exit(1)
elif command == 'useradd':
    if arguments[-1] == 'af-maintainerr-build': (root / 'builder-user').touch()
    if arguments[-1] == 'bookstack-build':
        (root / 'bookstack-build-passwd').touch()
        (root / 'bookstack-build-group').touch()
elif command == 'userdel':
    if arguments[-1] == 'af-maintainerr-build': (root / 'builder-user').unlink(missing_ok=True)
    if arguments[-1] == 'bookstack-build': (root / 'bookstack-build-passwd').unlink(missing_ok=True)
elif command == 'groupdel':
    if arguments and arguments[-1] == 'bookstack-build': (root / 'bookstack-build-group').unlink(missing_ok=True)
elif command == 'openssl':
    for option in ('-keyout', '-out'):
        if option in arguments:
            content = 'fixture-certificate\n'
            if app == 'outlinevpn' and option == '-out':
                content = '-----BEGIN CERTIFICATE-----\n' + base64.b64encode(b'fixture-outline-certificate').decode() + '\n-----END CERTIFICATE-----\n'
            write_file(arguments[arguments.index(option) + 1], content)
    if 'rand' in arguments: print('ab' * int(arguments[-1]))
elif command == 'gpg':
    sys.stdin.read()
    if '-o' in arguments: write_file(arguments[arguments.index('-o') + 1], 'fixture-signing-key')
elif command == 'wg':
    sys.stdin.read()
    if arguments == ['genkey']: print(base64.b64encode(bytes([7]) * 32).decode())
    else: print(base64.b64encode(bytes([8]) * 32).decode())
elif command == 'ip':
    print('4: wg0: <POINTOPOINT,UP,LOWER_UP> mtu 1420' if '-o' in arguments else 'default via 192.0.2.1 dev eth0')
elif command == 'pihole-FTL':
    if '--config' in arguments:
        target = root / 'etc/pihole/pihole.toml'
        text = target.read_text()
        key = 'pwhash' if arguments[-2] == 'webserver.api.pwhash' else 'port'
        pattern = r'(?m)^' + key + r'\s*=.*$'
        replacement = key + ' = "' + arguments[-1] + '"'
        write_file(target, re.sub(pattern, replacement, text) if re.search(pattern, text) else text + '\n' + replacement + '\n')
    else: print(os.environ.get('AF_FIXTURE_PIHOLE_FTL_VERSION', version))
elif command == 'pihole':
    if failure == 'bootstrap': sys.exit(77)
    print(version)
elif command == 'rustc':
    if '--version' in arguments:
        print('rustc ' + os.environ.get('AF_FIXTURE_RUST_VERSION', '1.89.0') + ' (fixture)')
elif app == 'mylar3' and command in ('pip', 'pip3'):
    if failure in ('build', 'pip-build'): sys.exit(74)
    if '--help' in arguments:
        print('--report')
    elif '--report' in arguments:
        report_path = pathlib.Path(arguments[arguments.index('--report') + 1])
        dep_sha = hashlib.sha256(b'fixture-mylar3-dep').hexdigest()
        install_items = [
            {'metadata': {'name': 'CherryPy', 'version': '18.10.0'}, 'download_info': {'url': 'https://files.pythonhosted.org/packages/fixture/cherrypy-18.10.0-py2.py3-none-any.whl', 'archive_info': {'hashes': {'sha256': dep_sha}}}},
            {'metadata': {'name': 'Mako', 'version': '1.3.10'}, 'download_info': {'url': 'https://files.pythonhosted.org/packages/fixture/mako-1.3.10-py3-none-any.whl', 'archive_info': {'hashes': {'sha256': dep_sha}}}},
        ]
        if any(arg == 'setuptools' or arg.startswith('setuptools=') for arg in arguments):
            install_items.append({'metadata': {'name': 'setuptools', 'version': '84.2.1'}, 'download_info': {'url': 'https://files.pythonhosted.org/packages/fixture/setuptools-84.2.1-py3-none-any.whl', 'archive_info': {'hashes': {'sha256': dep_sha}}}})
        write_file(report_path, json.dumps({'version': '1', 'install': install_items}))
    elif '-r' in arguments:
        req_file = pathlib.Path(arguments[arguments.index('-r') + 1])
        req_lines = [line.strip() for line in req_file.read_text().splitlines() if line.strip() and not line.strip().startswith('#')]
        if '--require-hashes' in arguments and not all('--hash=sha256:' in line for line in req_lines):
            sys.exit(74)
        write_file(root / 'mylar3-hashed-reqs.txt', '\n'.join(req_lines) + '\n')
elif command in ('chown', 'usermod', 'useradd', 'userdel', 'groupdel', 'flock', 'sysctl', 'a2enmod', 'a2dismod', 'a2ensite', 'a2dissite', 'apache2ctl', 'update-alternatives', 'setcap', 'mount', 'umount', 'fusermount', 'hostnamectl', 'sleep', 'pip', 'pip3', 'cargo', 'loginctl', 'ufw', 'crontab'):
    if command in ('pip', 'pip3', 'cargo') and failure in ('build', 'pip-build'): sys.exit(74)
    if app == 'open-webui' and command in ('pip', 'pip3'):
        venv_dir = pathlib.Path(sys.argv[0]).parent.parent
        sp_dir = venv_dir / 'lib/python3.12/site-packages'
        if '-r' in arguments:
            req_file = pathlib.Path(arguments[arguments.index('-r') + 1])
            if req_file.is_file():
                m_torch = re.search(r'(?m)^torch==([^\s\\]+)', req_file.read_text())
                if m_torch:
                    torch_ver = m_torch.group(1)
                    write_file(sp_dir / f'torch-{torch_ver}.dist-info/METADATA', f'Metadata-Version: 2.1\nName: torch\nVersion: {torch_ver}\n')
        wheel_args = [a for a in arguments if a.endswith('.whl')]
        if wheel_args:
            m_ow = re.match(r'^open_webui-([^-]+)-', pathlib.Path(wheel_args[-1]).name)
            ow_ver = m_ow.group(1) if m_ow else version
            write_file(sp_dir / f'open_webui-{ow_ver}.dist-info/METADATA', f'Metadata-Version: 2.1\nName: open-webui\nVersion: {ow_ver}\n')
            write_file(sp_dir / 'open_webui/static/swagger-ui/swagger-ui-bundle.js', '// fixture swagger-ui\n')
            write_file(sp_dir / 'open_webui/frontend/static/favicon.png', 'fixture-favicon\n')
    if command == 'cargo' and '--manifest-path' in arguments:
        manifest = pathlib.Path(arguments[arguments.index('--manifest-path') + 1])
        write_file(manifest.parent / 'target/release/piped-proxy', 'fixture-proxy\n', True)
elif command == 'hostname': print('192.0.2.2' if '-I' in arguments else 'fixture.example')
elif command == 'mysql':
    query = arguments[arguments.index('-Nse') + 1] if '-Nse' in arguments else arguments[arguments.index('-e') + 1] if '-e' in arguments else sys.stdin.read()
    database = root / 'mysql-nextcloud-present'
    if 'INFORMATION_SCHEMA.SCHEMATA' in query and database.exists(): print('nextcloud')
    if 'CREATE DATABASE nextcloud' in query: database.touch()
    if 'DROP DATABASE IF EXISTS nextcloud' in query: database.unlink(missing_ok=True)
elif command in ('mysqldump', 'pg_dump'):
    print('-- fixture database backup')
elif command == 'psql' and app == 'miniflux':
    sql_input = sys.stdin.read() if '--file=-' in arguments else ' '.join(arguments)
    print('1' if 'FROM public.users' in sql_input else version)
elif command == 'htpasswd': print('admin:fixture-password-hash')
elif command == 'vncpasswd':
    sys.stdin.read()
    print('fixture-vnc-hash')
elif command == 'kasmvncpasswd': write_file(arguments[-1], 'fixture-kasm-password-hash\n')
elif command == 'netdata': print('netdata v' + version)
elif command == 'znc': print('ZNC ' + version)
elif command == 'rclone': print('rclone v' + version)
elif command == 'qui':
    if 'create-user' in arguments and failure in ('account-create', 'account-rotate', 'account-exists'): sys.exit(76)
    if 'change-password' in arguments and failure == 'account-rotate': sys.exit(77)
    if 'create-user' in arguments:
        directory = next(entry.split('=', 1)[1] for entry in arguments if entry.startswith('--config-dir='))
        write_file(pathlib.Path(directory) / 'qui.db', 'fixture-user-database')
    else: print(version)
elif command == 'filebrowser':
    for option in ('-d', '--database'):
        if option in arguments: write_file(arguments[arguments.index(option) + 1], 'fixture-filebrowser-database')
    print(version)
elif command in ('autobrr', 'autobrrctl'):
    if 'create-user' in arguments and failure in ('account-create', 'account-rotate', 'account-exists'): sys.exit(76)
    if 'change-password' in arguments and failure == 'account-rotate': sys.exit(77)
    if any(entry in arguments for entry in ('create-user', 'change-password')):
        write_file(root / 'var/lib/autobrr/autobrr.db', 'fixture-user-database')
        write_file(root / 'var/lib/autobrr/operator-password.txt', sys.stdin.read())
    print(version)
elif command == 'php' and app == 'bookstack' and '-v' in arguments:
    print('PHP 8.4.5 (cli) (built: Jan 01 2026 00:00:00) (NTS)')
elif command == 'composer' and app == 'bookstack' and 'dump-autoload' in arguments:
    wd = next((pathlib.Path(a.split('=', 1)[1]) for a in arguments if a.startswith('--working-dir=')), None)
    if wd:
        (wd / 'vendor' / 'autoload.php').write_text('<?php\n')
        (wd / 'vendor' / 'composer').mkdir(parents=True, exist_ok=True)
        (wd / 'vendor' / 'composer' / 'autoload_real.php').write_text('<?php\n')
elif command == 'unshare' and app == 'owncast':
    import signal, time
    if '--net' not in arguments and '-n' not in arguments:
        sys.stderr.write('unshare stub requires --net\n')
        sys.exit(1)
    _oc_pid = os.getpid()
    _oc_pid_str = str(_oc_pid)
    try:
        _oc_real_host_ns = os.readlink('/proc/1/ns/net')
    except OSError:
        _oc_real_host_ns = ''
    _oc_ns_id = 'net:[4026539998]' if _oc_real_host_ns == 'net:[4026539999]' else 'net:[4026539999]'
    try:
        _oc_real_stat = pathlib.Path(f'/proc/{_oc_pid}/stat').read_text()
    except OSError:
        _oc_real_stat = f'{_oc_pid} (sleep) S 1 {_oc_pid} {_oc_pid} 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 123456 0 0\n'
    _oc_pdir = root / 'proc' / _oc_pid_str
    _oc_ns_dir = _oc_pdir / 'ns'
    _oc_ns_dir.mkdir(parents=True, exist_ok=True)
    (_oc_ns_dir / _oc_ns_id).write_text('holder-netns\n')
    _oc_net_link = _oc_ns_dir / 'net'
    if _oc_net_link.is_symlink() or _oc_net_link.exists():
        _oc_net_link.unlink()
    _oc_net_link.symlink_to(_oc_ns_id)
    (_oc_pdir / 'stat').write_text(_oc_real_stat)
    _oc_payload = ' '.join(arguments)
    _oc_hs_path = root / 'owncast-holder-state.json'
    _oc_hs = json.loads(_oc_hs_path.read_text()) if _oc_hs_path.exists() else {}
    _oc_hs[_oc_pid_str] = {
        'pid': _oc_pid,
        'ns_id': _oc_ns_id,
        'lo_up': 'ip link set lo up' in _oc_payload,
        'sysctls': {
            'net.ipv4.ip_nonlocal_bind': '1' if '/proc/sys/net/ipv4/ip_nonlocal_bind' in _oc_payload else '0',
            'net.ipv6.ip_nonlocal_bind': '1' if '/proc/sys/net/ipv6/ip_nonlocal_bind' in _oc_payload else '0',
        },
    }
    _oc_hs_path.write_text(json.dumps(_oc_hs))
    def _oc_on_term(_signum, _frame):
        shutil.rmtree(_oc_pdir, ignore_errors=True)
        sys.exit(0)
    signal.signal(signal.SIGTERM, _oc_on_term)
    sys.stdout.write('ready\n')
    sys.stdout.flush()
    _oc_devnull = os.open(os.devnull, os.O_WRONLY)
    os.dup2(_oc_devnull, 1)
    os.close(_oc_devnull)
    _oc_end = time.monotonic() + 60.0
    while time.monotonic() < _oc_end:
        time.sleep(0.05)
    shutil.rmtree(_oc_pdir, ignore_errors=True)
    sys.exit(0)
elif command == 'systemd-run' and app == 'owncast':
    import sqlite3
    _oc_unit = ''
    _oc_props = []
    _oc_inner = arguments[arguments.index('--') + 1:] if '--' in arguments else []
    for _oc_i, _oc_a in enumerate(arguments):
        if _oc_a == '--':
            break
        if _oc_a.startswith('--unit='):
            _oc_unit = _oc_a.split('=', 1)[1]
        elif _oc_a == '--unit' and _oc_i + 1 < len(arguments):
            _oc_unit = arguments[_oc_i + 1]
        elif _oc_a.startswith('--property='):
            _oc_props.append(_oc_a.split('=', 1)[1])
        elif _oc_a == '--property' and _oc_i + 1 < len(arguments):
            _oc_props.append(arguments[_oc_i + 1])
    if not _oc_unit.endswith('.service'):
        _oc_unit = _oc_unit + '.service'
    _oc_netns_prop = next((p.split('=', 1)[1] for p in _oc_props if p.startswith('NetworkNamespacePath=')), '')
    _oc_m = re.match(r'^' + re.escape(str(root / 'proc')) + r'/([1-9][0-9]*)/ns/net$', _oc_netns_prop)
    if not _oc_m or not pathlib.Path(_oc_netns_prop).exists():
        sys.stderr.write(f'Invalid or missing NetworkNamespacePath={_oc_netns_prop}\n')
        sys.exit(1)
    _oc_holder_pid = _oc_m.group(1)
    try:
        os.kill(int(_oc_holder_pid), 0)
    except OSError:
        sys.stderr.write(f'Holder PID {_oc_holder_pid} is not alive\n')
        sys.exit(1)
    _oc_hs_path = root / 'owncast-holder-state.json'
    _oc_hs = json.loads(_oc_hs_path.read_text()) if _oc_hs_path.exists() else {}
    _oc_ns_id = _oc_hs.get(_oc_holder_pid, {}).get('ns_id', 'net:[4026539999]')
    _oc_db_path = root / 'var/lib/owncast/data/owncast.db'
    if not (_oc_db_path.exists() and _oc_db_path.stat().st_size > 0):
        _oc_db_path.parent.mkdir(parents=True, exist_ok=True)
        _oc_conn = sqlite3.connect(str(_oc_db_path))
        try:
            _oc_conn.execute('CREATE TABLE IF NOT EXISTS datastore (key TEXT PRIMARY KEY, value BLOB)')
            _oc_conn.commit()
        finally:
            _oc_conn.close()
        (root / 'owncast-api-state.json').write_text(json.dumps({
            'admin_password': 'abc123',
            'stream_keys': [{'key': 'abc123', 'comment': 'Default stream key'}],
            'rtmp_bind_address': '0.0.0.0',
        }))
    _oc_bs_pid = '42424'
    _oc_pdir = root / 'proc' / _oc_bs_pid
    _oc_ns_dir = _oc_pdir / 'ns'
    _oc_ns_dir.mkdir(parents=True, exist_ok=True)
    (_oc_ns_dir / _oc_ns_id).write_text('netns-inode\n')
    _oc_net_link = _oc_ns_dir / 'net'
    if _oc_net_link.is_symlink() or _oc_net_link.exists():
        _oc_net_link.unlink()
    _oc_net_link.symlink_to(_oc_ns_id)
    _oc_exe_target = pathlib.Path(_oc_inner[0] if _oc_inner else str(root / 'opt/owncast/owncast')).resolve()
    _oc_exe_link = _oc_pdir / 'exe'
    if _oc_exe_link.is_symlink() or _oc_exe_link.exists():
        _oc_exe_link.unlink()
    _oc_exe_link.symlink_to(_oc_exe_target)
    (_oc_pdir / 'comm').write_text('owncast\n')
    (_oc_pdir / 'status').write_text('Name:\towncast\nUid:\t1000\t1000\t1000\t1000\nGid:\t1000\t1000\t1000\t1000\n')
    (_oc_pdir / 'cgroup').write_text(f'0::/system.slice/{_oc_unit}\n')
    (root / ('failed-' + _oc_unit)).unlink(missing_ok=True)
    (root / ('active-' + _oc_unit)).touch()
    (root / 'owncast-bootstrap-state.json').write_text(json.dumps({
        'unit': _oc_unit,
        'pid': _oc_bs_pid,
        'netns': _oc_ns_id,
        'holder_pid': _oc_holder_pid,
    }))
    sys.exit(0)
elif command == 'nsenter' and app == 'owncast':
    _oc_net_arg = ''
    _oc_cmd = []
    _oc_i = 0
    while _oc_i < len(arguments):
        _oc_a = arguments[_oc_i]
        if _oc_a == '--':
            _oc_cmd = arguments[_oc_i + 1:]
            break
        elif _oc_a.startswith('--net='):
            _oc_net_arg = _oc_a.split('=', 1)[1]
        elif _oc_a in ('-n', '--net') and _oc_i + 1 < len(arguments) and not arguments[_oc_i + 1].startswith('-'):
            _oc_net_arg = arguments[_oc_i + 1]
            _oc_i += 2
            continue
        _oc_i += 1
    if not _oc_net_arg.startswith('/proc/self/fd/') or not _oc_cmd:
        sys.stderr.write('nsenter stub requires pinned --net=/proc/self/fd/<fd> and command\n')
        sys.exit(1)
    try:
        _oc_resolved = os.readlink(_oc_net_arg)
    except OSError as _exc:
        sys.stderr.write(f'Pinned netns fd {_oc_net_arg} unreadable: {_exc}\n')
        sys.exit(1)
    _oc_bs_path = root / 'owncast-bootstrap-state.json'
    _oc_bs = json.loads(_oc_bs_path.read_text()) if _oc_bs_path.exists() else {}
    _oc_expected_ns = _oc_bs.get('netns', 'net:[4026539999]')
    if pathlib.Path(_oc_resolved).name != _oc_expected_ns or pathlib.Path(_oc_resolved).name == 'net:[4026531992]':
        sys.stderr.write(f'Pinned netns fd {_oc_net_arg} resolved to {_oc_resolved!r}, expected {_oc_expected_ns!r}\n')
        sys.exit(1)
    _oc_unit = _oc_bs.get('unit', '')
    if not _oc_unit or not (root / ('active-' + _oc_unit)).exists():
        sys.stderr.write(f'Bootstrap unit {_oc_unit!r} is not active during nsenter\n')
        sys.exit(1)
    _oc_env = {**os.environ, 'AF_IN_BOOTSTRAP_NS': '1'}
    sys.exit(subprocess.run(_oc_cmd, env=_oc_env).returncode)
elif command == 'ss' and app == 'owncast':
    _oc_port = os.environ.get('AF_APP_PORT', '8505')
    for _oc_a in arguments:
        _oc_m = re.search(r'sport\s*=\s*:([0-9]+)', _oc_a)
        if _oc_m:
            _oc_port = _oc_m.group(1)
    if (root / 'active-af-owncast.service').exists() and failure != 'readiness':
        print(f'LISTEN 0 4096 127.0.0.1:{_oc_port} 0.0.0.0:* users:(("owncast",pid=51515,fd=7))')
    sys.exit(0)
else:
    print(version)
'''


def seed_nextcloud_purge_metadata(fixture):
    """Provision valid Nextcloud DB config and ownership provenance for purge tests."""
    data_dir = str(fixture.root / "var/lib/nextcloud/data")
    fixture.file(
        "var/www/nextcloud/config/config.php",
        '<?php $CONFIG = ['
        '"dbtype" => "mysql", "dbname" => "nextcloud", "dbhost" => "localhost", '
        '"dbuser" => "nextclouduser", "dbpassword" => "fixture-nc-pass", '
        f'"datadirectory" => {json.dumps(data_dir)}];\n',
    )
    owner = fixture.file(
        "opt/AetherFlow/logs/nextcloud_database_owner.json",
        json.dumps({
            "format": 1,
            "application": "nextcloud",
            "backend": "mysql",
            "database": "nextcloud",
            "host": "localhost",
            "username": "nextclouduser",
            "password_sha256": hashlib.sha256(b"fixture-nc-pass").hexdigest(),
            "data_directory": data_dir,
        }, sort_keys=True) + "\n",
    )
    owner.parent.chmod(0o700)
    owner.chmod(0o600)


class InstallerFixture:
    """Rebase scripts and their real helpers; only fake host commands reach PATH."""

    def __init__(self, app):
        # Keep real installer scratch checks enabled on hosts whose /tmp is tmpfs.
        self.temporary = tempfile.TemporaryDirectory(prefix=f"af-catalog-{app}-", dir="/var/tmp")
        self.root = Path(self.temporary.name)
        self.app = app
        self.metadata = CATALOG[app]
        self.commands = self.root / "mock-bin"
        self.commands.mkdir()
        directories = (
            "opt/AetherFlow/packages", "opt/AetherFlow/logs", "opt/AetherFlow/backend/data",
            "etc/systemd/system", "usr/lib/systemd/system", "etc/apache2/sites-available",
            "etc/apache2/conf-available", "etc/apache2/conf-enabled", "etc/apache2/sites-enabled", "etc/default",
            "etc/apt/keyrings", "etc/apt/sources.list.d", "etc/lighttpd/conf-enabled",
            "etc/aetherflow", "var/log/aetherflow", "var/lib", "var/www", "var/backups",
            "usr/local/bin", "usr/bin", "usr/sbin", "usr/share", "run/lock", "tmp",
            "home", "root", "srv", "mnt", "install", "etc/grafana", "etc/netdata", "etc/xrdp",
        )
        for directory in directories:
            (self.root / directory).mkdir(parents=True, exist_ok=True)
        # mkdir modes follow the host umask (0002 on Ubuntu desktops). Pin the umask-022 layout so
        # installer ancestor checks, such as Gokapi's scratch root, see the same tree on every host.
        for path in (self.commands, *self.root.rglob("*")):
            if path.is_dir() and not path.is_symlink():
                path.chmod(0o755)
        self.file(
            ".af-fixture-env.json",
            json.dumps({"AF_FIXTURE_ROOT": str(self.root), "AF_FIXTURE_APP": self.app, "AF_FIXTURE_VERSION": "2.1.0"}),
        )
        self.file(
            "host-command",
            HOST_COMMAND
            .replace("__AF_TESTS_DIR__", str(ROOT / "tests"))
            .replace("__AF_FIXTURE_ROOT__", str(self.root)),
        ).chmod(0o755)
        self.file("pihole-bootstrap.sh", PIHOLE_BOOTSTRAP_SCRIPT)
        self.file("nodesource-bootstrap.sh", NODESOURCE_BOOTSTRAP_SCRIPT)
        self.file("netdata-bootstrap.sh", NETDATA_BOOTSTRAP_SCRIPT)
        self.file("etc/os-release", 'ID=debian\nVERSION_CODENAME=bookworm\nVERSION_ID="12"\n')
        self.file("etc/grafana/grafana.ini", "[server]\n;http_port = 3000\n[security]\n;admin_user = admin\n;admin_password = admin\n")
        self.file("etc/netdata/netdata.conf", "[global]\n history = 900\n[web]\ndefault port = 19999\nbind socket to IP = 127.0.0.1\n")
        self.file("etc/fuse.conf", "#user_allow_other\n")
        self.file("etc/passwd", "")
        self.file("etc/group", "")
        self.file("etc/shadow", "")
        self.file("etc/resolv.conf", "nameserver 192.0.2.1\n")
        names = (
            "apt-get dpkg dpkg-deb dpkg-query systemctl journalctl id getent chown useradd usermod userdel groupdel "
            "curl wget jq git npm yarn pnpm node python3 python3.14 python3.13 python3.12 python3.11 python3.10 python pip pip3 sudo runuser su openssl "
            "gpg wg ip sysctl flock uname hostname netdata pihole pihole-FTL znc rclone qui "
            "htpasswd vncpasswd a2enmod a2dismod a2ensite a2dissite apache2ctl update-alternatives "
            "setcap mount umount fusermount hostnamectl sleep cargo rustc loginctl ufw crontab install "
            "grafana-cli mergerfs syncthing qbittorrent-nox deluged deluge-web php "
            "kasmvncpasswd startkasmvnc palated x2godbadmin mysql mysqldump tailscale psql pg_dump pgrep pkill"
        ).split()
        for name in names:
            for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                shutil.copyfile(self.root / "host-command", directory / name)
                (directory / name).chmod(0o755)
        if app == "rutorrent":
            mock_rutorrent_backend(self.commands)
        # Tier 3 marketplace packages: extra host commands their installers invoke.
        for name in {'kiwix': ('kiwix-serve', 'kiwix-manage', 'kiwix-search'), 'owncast': ('systemd-run', 'nsenter', 'ss', 'unshare'), 'bookstack': ('composer',)}.get(app, ()):
            for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                shutil.copyfile(self.root / "host-command", directory / name)
                (directory / name).chmod(0o755)
        if app == "photoprism":
            # Keep the libvips APT policy check off the host's real apt-cache (other apps keep the
            # apt-cache-absent fallback they were written against).
            for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                shutil.copyfile(self.root / "host-command", directory / "apt-cache")
                (directory / "apt-cache").chmod(0o755)
        self.file("usr/lib/systemd/system/" + self.metadata["service_name"] + ".service", "[Service]\nExecStart=/fixture/vendor-service\n")
        source = read_common_sh_source()
        names = re.findall(r"(?m)^([a-zA-Z_][a-zA-Z0-9_-]*)\(\) [({]$", source)
        helpers = self.rewrite(common_functions(*(name for name in names if name != "seed_jellyfin_master_user")))
        overrides = r'''
set -euo pipefail
umask 077
MASTER_USER=admin
MASTER_PASS=bootstrap-password
MASTER_HA1=fixture-ha1
LOCK_DIR="$AF_FIXTURE_ROOT/install"
: "${AF_TEST_DISABLE_DETACHED_HELPERS:=1}"
: "${AF_CERTBOT_SYNC_BIN:=$AF_FIXTURE_ROOT/usr/local/bin/af-certbot-sync}"
export AF_TEST_DISABLE_DETACHED_HELPERS AF_CERTBOT_SYNC_BIN
require_root() { :; }
load_master_credentials() { :; }
ensure_node() { :; }
sync_node_global_bins() { :; }
stat() {
    if [[ "${1:-}" == -c && "${2:-}" == %u && ( "${3:-}" == */cargo || "${3:-}" == */rustc ) ]]; then
        printf '0\n'
    else
        command stat "$@"
    fi
}
get_base_domain() { printf 'fixture.example\n'; }
seed_jellyfin_master_user() { :; }
'''
        if self.app != "prometheus":
            overrides += r'''github_latest_tag() { [[ "${3:-}" != false ]] || printf v; printf '%s\n' "$AF_FIXTURE_VERSION"; }
'''
        self.file("opt/AetherFlow/packages/common.sh", helpers + overrides)
        self.file("packages/common.sh", helpers + overrides)
        self.file("packages/system/af-systemd-sandbox", self.rewrite((ROOT / "packages/system/af-systemd-sandbox").read_text()))
        youtube = ROOT / "packages/youtube-common.sh"
        if youtube.exists():
            text = self.rewrite(youtube.read_text())
            text += '''
youtube_private_port() {
    local port_file="$CONFIG_DIR/$1-port" port
    case "$1" in api) port=22001 ;; proxy) port=22002 ;; companion) port=22003 ;; esac
    [[ -s "$port_file" ]] || printf '%s\\n' "$port" > "$port_file"
    cat "$port_file"
}
'''
            self.file("packages/youtube-common.sh", text)
            self.file("opt/AetherFlow/packages/youtube-common.sh", text)
        if app == "outlinevpn":
            asset = Path("packages/package/assets/outlinevpn/outlinectl")
            self.file(asset, self.rewrite((ROOT / asset).read_text()))
        if app == "owncast":
            ns1 = self.root / "proc/1/ns"
            ns1.mkdir(parents=True, exist_ok=True)
            (ns1 / "net:[4026531992]").write_text("host-netns\n")
            link1 = ns1 / "net"
            if link1.is_symlink() or link1.exists():
                link1.unlink()
            link1.symlink_to("net:[4026531992]")
            (self.root / "proc/net").mkdir(parents=True, exist_ok=True)
            (self.root / "sys/fs/cgroup").mkdir(parents=True, exist_ok=True)
        self.prepare_release()

    def __enter__(self):
        return self

    def __exit__(self, *exception):
        self.close()

    def close(self):
        if self.app == "owncast":
            holder_state = self.root / "owncast-holder-state.json"
            if holder_state.exists():
                try:
                    for pid_str in json.loads(holder_state.read_text()).keys():
                        if pid_str.isdigit():
                            try:
                                os.kill(int(pid_str), 9)
                            except OSError:
                                pass
                except Exception:
                    pass
        self.temporary.cleanup()

    def file(self, relative, content):
        target = self.root / relative
        # Keep the umask-022 layout pinned in __init__ for anything created here too: operator
        # sentinels written before an install must not leave a group-writable config dir (PhotoPrism
        # refuses one) on umask-0002 hosts.
        missing = []
        parent = target.parent
        while not os.path.lexists(parent):
            missing.append(parent)
            parent = parent.parent
        created = not os.path.lexists(target)
        target.parent.mkdir(parents=True, exist_ok=True)
        for directory in missing:
            directory.chmod(0o755)
        target.write_text(content)
        if created:
            target.chmod(0o644)
        return target

    def rewrite(self, text):
        prefixes = ("/usr/local", "/usr/libexec", "/usr/bin", "/usr/sbin", "/usr/share", "/usr/lib", "/opt", "/var", "/etc", "/srv", "/mnt", "/install", "/tmp", "/run", "/home", "/root", "/data")
        pattern = re.compile(r"(?<![\w/.-])(" + "|".join(re.escape(prefix) for prefix in prefixes) + r")(?=/|[^\w.-]|$)")
        return pattern.sub(lambda match: str(self.root) + match.group(0), text)

    def prepare_obsidian_theme(self):
        # Stand-in for the obsidian-invidious release the Invidious installer applies.
        css = b"/* obsidian stub */\nbody { background: #000; }\n"
        apply_script = (
            "#!/bin/bash\nset -euo pipefail\ncmd=\"$1\"; shift\ntarget=\"\" manifest=\"\"\n"
            "while [[ $# -gt 0 ]]; do\n"
            "  case \"$1\" in --target) target=\"$2\"; shift 2 ;; --manifest) manifest=\"$2\"; shift 2 ;;"
            " --dist|--owner|--group|--check-url) shift 2 ;; *) shift ;; esac\n"
            "done\n"
            "css=\"$target/assets/css/default.css\"\n"
            "if [[ \"$cmd\" == apply ]]; then\n"
            "  mkdir -p \"${css%/*}\"\n"
            "  grep -qs 'BEGIN OBSIDIAN-INVIDIOUS' \"$css\" || printf '\\n/* BEGIN OBSIDIAN-INVIDIOUS */\\n' >> \"$css\"\n"
            "  printf '{\"version\":\"0.1.0\"}\\n' > \"$manifest\"\n"
            "else\n"
            "  grep -qs 'BEGIN OBSIDIAN-INVIDIOUS' \"$css\" && test -f \"$manifest\"\n"
            "fi\n"
        ).encode()
        theme_files = {
            "dist/assets/css/obsidian-default.css": (css, 0o644),
            "dist/SHA256SUMS": (f"{hashlib.sha256(css).hexdigest()}  assets/css/obsidian-default.css\n".encode(), 0o644),
            "deploy/aetherflow-apache-cache.conf": (b'Header set Cache-Control "public, max-age=0, must-revalidate"\n', 0o644),
            "scripts/apply-obsidian-invidious.sh": (apply_script, 0o755),
        }
        with tarfile.open(self.root / "obsidian-invidious.tar.gz", "w:gz") as output:
            for name, (payload, mode) in theme_files.items():
                entry = tarfile.TarInfo("obsidian-invidious-v0.1.0/" + name)
                entry.size, entry.mode = len(payload), mode
                output.addfile(entry, io.BytesIO(payload))

    def prepare_release(self):
        executable = (
            HOST_COMMAND
            .replace("__AF_TESTS_DIR__", str(ROOT / "tests"))
            .replace("__AF_FIXTURE_ROOT__", str(self.root))
        )
        files = {
            "new-code": "fixture runtime\n", "package.json": '{"name":"fixture","version":"2.1.0"}\n',
            "index.php": "<?php echo 'fixture';\n", "occ": executable,
            "version.php": "<?php $OC_VersionString = '32.0.1';\n",
            "config/sample.php": "<?php\n", "api/config/default.php": "<?php\n",
            "conf/config.php": '<?php $scgi_port = 15000; $scgi_host = "127.0.0.1";\n',
            "server/server.js": executable, "server/app.js": executable, "server.js": executable,
            "server/package.json": '{"name":"fixture-server","version":"2.1.0"}\n',
            "Tautulli.py": executable, "SABnzbd.py": executable, "bazarr.py": executable,
            "cps.py": executable, "cloudplow.py": executable,
            "manage.py": executable, "requirements.txt": "", "start.sh": executable,
            "csui/settings.py": "SECRET_KEY = 'fresh-secret'\nDEBUG = True\nALLOWED_HOSTS = ['localhost']\n",
            "src/manage.py": executable, "src/paperless/__init__.py": '__version__ = "2.1.0"\n',
            "pyproject.toml": '[project]\nname = "fixture"\nversion = "2.1.0"\n',
            "client/package.json": '{"version":"2.1.0"}\n', "build/index.js": executable,
            "dist/index.js": executable, "dist/index.html": "fixture frontend\n",
            "frontend/package.json": '{"version":"2.1.0"}\n', "filebot.sh": executable,
            "src/main/java/me/kavin/piped/server/ServerLauncher.java": 'new InetSocketAddress(Constants.PORT)\n',
            "vault/.keep": "fixture vault\n", "target/release/mcvnc": executable,
            "bin/node": executable, "bin/npm": executable,
            "api/config/default.php": "<?php $version = '2.1.0';\n",
        }
        if self.app == "bookstack":
            real_git = "/usr/bin/git"
            git_env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null", "HOME": "/nonexistent", "GIT_ATTR_NOSYSTEM": "1", "GIT_AUTHOR_NAME": "Matrix", "GIT_AUTHOR_EMAIL": "m@af.invalid", "GIT_COMMITTER_NAME": "Matrix", "GIT_COMMITTER_EMAIL": "m@af.invalid"}
            def _mkrepo(rdir, rfiles, rtags=()):
                rdir.mkdir(parents=True, exist_ok=True)
                subprocess.run([real_git, "-C", str(rdir), "init", "-q"], env=git_env, check=True)
                for rk, rv in rfiles.items():
                    rp = rdir / rk; rp.parent.mkdir(parents=True, exist_ok=True); rp.write_text(rv)
                subprocess.run([real_git, "-C", str(rdir), "add", "-A"], env=git_env, check=True)
                subprocess.run([real_git, "-C", str(rdir), "commit", "-qm", "fixture"], env=git_env, check=True)
                sha = subprocess.check_output([real_git, "-C", str(rdir), "rev-parse", "HEAD"], env=git_env, text=True).strip()
                for rt in rtags: subprocess.run([real_git, "-C", str(rdir), "tag", rt], env=git_env, check=True)
                return sha
            vsha = _mkrepo(self.root / "vendor-repos/laravel/framework", {"composer.json": '{"name":"laravel/framework"}\n', "src/Framework.php": "<?php\nclass Framework {}\n"})
            bpkgs = [{"name": "laravel/framework", "version": "v13.35.0", "type": "library", "source": {"type": "git", "url": "https://github.com/laravel/framework.git", "reference": vsha}, "dist": {"type": "zip", "url": f"https://api.github.com/repos/laravel/framework/zipball/{vsha}", "reference": vsha, "shasum": ""}}]
            arepos = {}
            acommits = {}
            for bver in ("2.1.0", "2.2.0"):
                bdir = self.root / f"upstream-bookstack-{bver}"
                bsha = _mkrepo(bdir, {"composer.json": json.dumps({"name": "bookstackapp/bookstack", "require": {"php": "^8.3.0"}}) + "\n", "composer.lock": json.dumps({"packages": bpkgs}) + "\n", "version": f"v{bver}\n", "artisan": "#!/usr/bin/env php\n<?php\n", "public/index.php": "<?php echo 'bookstack';\n", "app/Settings/StatusController.php": "<?php\nclass StatusController {}\n"}, rtags=(f"v{bver}",))
                arepos[bver] = str(bdir)
                acommits[bver] = bsha
            arepos["default"] = arepos["2.1.0"]
            self.file("app-repos.json", json.dumps(arepos) + "\n")
            self.file("app-commits.json", json.dumps(acommits) + "\n")
        if self.app == "jackett":
            files["Jackett/jackett.deps.json"] = json.dumps({"libraries": {"jackett/2.1.0": {}}})
        if self.app == "mylar3":
            files["Mylar.py"] = executable
            files["ascii_logo.nfo"] = "MYLAR3\n"
            files[".LAST_RELEASE"] = " (HEAD -> stable, tag: v2.1.0)\nabcdef123456\n"
        if self.app == "metube":
            files["app/main.py"] = "# fixture metube\n"
            files["ui/package.json"] = json.dumps({"name": "metube", "version": "0.0.0", "packageManager": "pnpm@10.5.0"}) + "\n"
            files["ui/pnpm-lock.yaml"] = "lockfileVersion: '9.0'\n"
            files["uv.lock"] = (
                'version = 1\nrequires-python = ">=3.13"\n\n'
                '[[package]]\nname = "metube"\nversion = "0.1.0"\nsource = { virtual = "." }\n'
                'dependencies = [{ name = "aiohttp" }]\n\n'
                '[[package]]\nname = "aiohttp"\nversion = "3.14.5"\n'
                'sdist = { url = "https://files.pythonhosted.org/aiohttp-3.14.5.tar.gz", '
                'hash = "sha256:' + ("a" * 64) + '", size = 1000 }\n'
            )
        if self.app in ("maintainerr", "jellyseerr"):
            files["package.json"] = json.dumps({"version": "2.1.0", "packageManager": "yarn@4.9.0" if self.app == "maintainerr" else "pnpm@10.5.0"})
            for name in (".yarn/releases/yarn-4.9.0.cjs", "apps/server/dist/main.js", "apps/ui/dist/index.html",
                         "apps/server/dist/ui/index.html", "apps/server/dist/assets/font.ttf", "packages/contracts/dist/index.js",
                         "apps/server/assets/font.ttf", "apps/ui/.env", ".next/BUILD_ID", "dist/server/index.js"):
                files[name] = "fixture build output\n"
        flat = ("autobrr", "autobrrctl", "qui", "filebrowser", "navidrome", "notifiarr", "Requestrr.WebApi", "unpackerr", "recyclarr", "recyclarr-server", "autoscan", "librespeed", "speedtest-backend", "vaultwarden", "rclone", "invidious_companion", "gitea-pages", "ntfy", "gokapi", "memos", "vikunja", "kiwix-serve", "kiwix-manage", "kiwix-search", "mediamtx", "owncast", "sshwifty_linux_amd64")
        flat += ("upsnap",) if self.app == "upsnap" else ()
        for name in flat:
            files[name] = executable
        for name in ("Sonarr", "Radarr", "Lidarr", "Readarr", "Prowlarr", "Jackett", "Kavita", "AdGuardHome"):
            files[f"{name}/{name.lower() if name == 'Jackett' else name}"] = executable
        files["Readarr/Readarr.dll"] = "0.4.18.2805\n"
        files["Ombi"] = executable
        files["flaresolverr/flaresolverr"] = executable
        files["Listenarr.Api"] = executable
        files["usr/local/bin/silo"] = executable
        for name in ("kiwix-serve", "kiwix-manage", "kiwix-search"):
            files[f"usr/local/bin/{name}"] = executable
        files["bin/photoprism"] = executable
        files["bin/code-server"] = executable
        if self.app == "code-server":
            files["lib/node"] = executable
            files["node_modules/argon2/package.json"] = '{"name":"argon2","version":"0.45.1"}\n'
        if self.app == "ollama":
            files["bin/ollama"] = executable
            for archive_name, entries in (
                ("ollama-linux-amd64.tar.zst", (("bin/ollama", executable.encode(), 0o755), ("lib/ollama/libggml-base.so", b"fixture\n", 0o644))),
                ("ollama-linux-amd64-rocm.tar.zst", (("lib/ollama/rocm/libggml-hip.so", b"fixture-rocm\n", 0o644),)),
            ):
                buffer = io.BytesIO()
                with tarfile.open(fileobj=buffer, mode="w") as archive:
                    for entry_name, payload, entry_mode in entries:
                        info = tarfile.TarInfo(entry_name)
                        info.size, info.mode = len(payload), entry_mode
                        archive.addfile(info, io.BytesIO(payload))
                compressed = subprocess.run(["zstd", "-q", "-c"], input=buffer.getvalue(), stdout=subprocess.PIPE, check=True).stdout
                (self.root / archive_name).write_bytes(compressed)
        files["web-vault/index.html"] = "fixture vault\n"
        files["frontend/server/app.js"] = executable
        repository = self.root / "repository"
        for name, content in files.items():
            target = self.file("repository/" + name, content)
            if content == executable or name.endswith((".js", ".php")):
                target.chmod(0o755)
        (repository / ".git").mkdir()
        archive_files = dict(files)
        if self.app in ("tautulli", "sabnzbd", "bazarr", "paperless-ngx"):
            archive_files = {"release/" + name: content for name, content in files.items()}
        for filename, mode in (("release.tar.gz", "w:gz"), ("release.tar.xz", "w:xz")):
            with tarfile.open(self.root / filename, mode) as output:
                for name, content in archive_files.items():
                    payload = content.encode()
                    entry = tarfile.TarInfo(name)
                    entry.size, entry.mode = len(payload), 0o755
                    output.addfile(entry, io.BytesIO(payload))
        if self.app == "metube":
            # The installer only trusts a pnpm tarball pinned by SHA-512 SRI in the app's lockfile;
            # the curl mock serves release.tar.gz for the pnpm registry tarball.
            import base64
            pnpm_sri = "sha512-" + base64.b64encode(hashlib.sha512((self.root / "release.tar.gz").read_bytes()).digest()).decode("ascii")
            self.file("repository/ui/pnpm-lock.yaml", "lockfileVersion: '9.0'\n\npackages:\n"
                      f"  pnpm@10.5.0:\n    resolution: {{integrity: {pnpm_sri}}}\n")
        with tarfile.open(self.root / "node.tar.xz", "w:xz") as output:
            for name in ("node", "npm"):
                payload = executable.encode()
                node_version = {"maintainerr": "26.12.1", "n8n": "24.23.0"}.get(self.app, "22.14.0")
                entry = tarfile.TarInfo("node-v" + node_version + "-linux-x64/bin/" + name)
                entry.size, entry.mode = len(payload), 0o755
                output.addfile(entry, io.BytesIO(payload))
        with zipfile.ZipFile(self.root / "release.zip", "w") as output:
            for name, content in files.items():
                output.writestr(("nextcloud/" if self.app == "nextcloud" else "") + name, content)
        with tarfile.open(self.root / "librespeed-src.tar.gz", "w:gz") as output:
            asset = b"fixture librespeed asset\n"
            entry = tarfile.TarInfo("speedtest-go-2.1.0/web/assets/index.html")
            entry.size = len(asset)
            output.addfile(entry, io.BytesIO(asset))
            binary = executable.encode()
            entry = tarfile.TarInfo("speedtest-go-2.1.0/speedtest-backend")
            entry.size, entry.mode = len(binary), 0o755
            output.addfile(entry, io.BytesIO(binary))
        if self.app == "invidious":
            self.prepare_obsidian_theme()
        if self.app == "outlinevpn":
            outline_files = {
                "opt/outline-server/app/main.js": ("const O=yield t.reserveFirstFreePort(9090);\n", 0o640),
                "opt/outline-server/package.json": ('{"name":"outline-server"}\n', 0o640),
                "opt/outline-server/bin/outline-ss-server": (executable, 0o750),
                "opt/outline-server/bin/prometheus": (executable, 0o750),
                "cmd.sh": ("#!/bin/sh\nnode app/main.js\n", 0o750),
            }
            with tarfile.open(self.root / "outline-layer.tar.gz", "w:gz") as output:
                for name in ("opt", "opt/outline-server", "opt/outline-server/app", "opt/outline-server/bin"):
                    entry = tarfile.TarInfo(name)
                    entry.type, entry.mode = tarfile.DIRTYPE, 0o750
                    output.addfile(entry)
                for name, (content, mode) in outline_files.items():
                    payload = content.encode()
                    entry = tarfile.TarInfo(name)
                    entry.size, entry.mode = len(payload), mode
                    output.addfile(entry, io.BytesIO(payload))
        for filename, directory, names in (
            ("prometheus.tar.gz", "prometheus-2.1.0.linux-amd64", ("prometheus", "promtool")),
            ("node-exporter.tar.gz", "node_exporter-1.8.2.linux-amd64", ("node_exporter",)),
            ("influxdb2.tar.gz", "influxdb2-2.7.12/usr/bin", ("influxd",)),
            ("scrutiny-frontend.tar.gz", "dist", ("index.html",)),
        ):
            with tarfile.open(self.root / filename, "w:gz") as output:
                for name in names:
                    payload = b"<!doctype html><html></html>\n" if name.endswith(".html") else executable.encode()
                    entry = tarfile.TarInfo(directory + "/" + name)
                    entry.size, entry.mode = len(payload), 0o644 if name.endswith(".html") else 0o755
                    output.addfile(entry, io.BytesIO(payload))

    @property
    def lock(self):
        return self.root / "install" / ("." + self.app + ".lock")

    def run(self, action="install", port=None, **environment):
        action = "remove" if action == "uninstall" else action
        removing = action == "remove"
        directory, prefix = ("remove", "remove") if removing else ("install", "install")
        source = (ROOT / f"packages/package/{directory}/{prefix}package-{self.app}").read_text()
        script = self.file(f"packages/package/{directory}/{prefix}package-{self.app}", self.rewrite(source))
        variables = {
            **os.environ, "PATH": str(self.commands) + ":/usr/bin:/bin",
            "AF_FIXTURE_ROOT": str(self.root), "AF_FIXTURE_APP": self.app,
            "AF_FIXTURE_VERSION": {"gokapi": "2.2.4", "memos": "26.11.3", "miniflux": "2.3.6"}.get(self.app, "2.1.0"), "AF_LIFECYCLE_ACTION": action,
            "AF_PACKAGE_ACTION": action,
            "AF_KEEP_EXISTING_SECRETS": "1" if action in ("update", "reinstall") else "0",
            "AF_CONFIG_PASS": "", "AF_CONFIG_USER": "", "AF_DELETE_DATA": "false",
            "AETHERFLOW_INSTALL_ROOT": str(self.root), "AF_BUILDER_QUIESCE_SLEEP": "0.01",
            "AETHERFLOW_APACHE_ROOT": str(self.root / "etc/apache2"),
            "AF_PIHOLE_BOOTSTRAP_SHA256": hashlib.sha256(PIHOLE_BOOTSTRAP_SCRIPT.encode()).hexdigest(),
            "AF_NODESOURCE_BOOTSTRAP_SHA256": hashlib.sha256(NODESOURCE_BOOTSTRAP_SCRIPT.encode()).hexdigest(),
            "AF_SCRUTINY_INFLUXDB_SHA256": hashlib.sha256((self.root / "influxdb2.tar.gz").read_bytes()).hexdigest(),
            "AF_TRUSTED_KEY_SHA256": hashlib.sha256((self.root / "release.tar.gz").read_bytes()).hexdigest(),
            "TMPDIR": str(self.root / "tmp"), "HOME": str(self.root / "home"),
            "AF_PROC_ROOT": str(self.root / "proc"),
            "AF_JOB_SCRATCH_ROOT": str(self.root / "tmp/aetherflow-scratch"),
            "AF_TEST_DISABLE_DETACHED_HELPERS": "1",
            "AF_CERTBOT_SYNC_BIN": str(self.root / "usr/local/bin/af-certbot-sync"),
            "AETHERFLOW_SKIP_PROVENANCE_VERIFY": "1",
            "DELETE_DATA": "false", **environment,
        }
        if self.app == "owncast":
            variables.setdefault("AF_CGROUP_ROOT", str(self.root / "sys/fs/cgroup"))
        if self.app == "readarr":
            archive_path = self.root / "release.tar.gz"
            if archive_path.is_file() and "AF_READARR_VERIFIED_ARCHIVE" not in environment:
                readarr_archive = self.root / "tmp/readarr-verified.tar.gz"
                shutil.copyfile(archive_path, readarr_archive)
                variables.setdefault("AF_READARR_VERIFIED_ARCHIVE", str(readarr_archive))
                variables.setdefault("AF_READARR_SHA256", hashlib.sha256(readarr_archive.read_bytes()).hexdigest())
        if self.app == "threadfin" and not any(
            key in environment
            for key in (
                "AF_THREADFIN_SHA256",
                "AETHERFLOW_THREADFIN_SHA256",
                "THREADFIN_SHA256",
                "AETHERFLOW_PACKAGE_SHA256_OVERRIDE",
            )
        ):
            host_command = self.root / "host-command"
            if host_command.is_file():
                variables["AF_THREADFIN_SHA256"] = hashlib.sha256(host_command.read_bytes()).hexdigest()
        variables = {key: value for key, value in variables.items() if value is not None}
        selected_port = port if port is not None else self.metadata.get("default_port", 0)
        if selected_port:
            variables["AF_APP_PORT"] = str(selected_port)
        else:
            variables.pop("AF_APP_PORT", None)
            variables.pop("AETHERFLOW_APP_PORT", None)
        self.file(
            ".af-fixture-env.json",
            json.dumps({key: value for key, value in variables.items() if key.startswith(("AF_FIXTURE_", "AF_TEST_"))}),
        )
        result = subprocess.run(["/bin/bash", str(script)], env=variables, stdin=subprocess.DEVNULL, text=True, capture_output=True, timeout=int(os.environ.get("AF_TEST_SUBPROCESS_TIMEOUT", "300")))
        if result.returncode:
            logfiles = sorted((self.root / "var/log/aetherflow").glob("*.log"))
            logs = "\n".join(path.read_text(errors="replace")[-3000:] for path in logfiles)
            result.stderr += "\n" + logs
        return result


class CatalogLifecycleMatrix(unittest.TestCase):


    def patch_host_command(self, fixture, command, old, new):
        for directory in (fixture.commands, fixture.root / "usr/bin", fixture.root / "usr/sbin"):
            path = directory / command
            source = path.read_text()
            self.assertIn(old, source)
            path.write_text(source.replace(old, new, 1))


    def test_unverified_garbage_and_html_fail_closed_and_digest_policy_is_required(self):
        with InstallerFixture("radarr") as fixture:
            artifact = fixture.root / "tmp/artifact.bin"
            helper = common_functions("verify_sha256", "verify_download_sha256")
            helper += '\nprint_error() { printf "%s\\n" "$*" >&2; }; log_info() { :; }; curl() { return 22; }\nverify_download_sha256 "$1" radarr https://example.invalid/radarr.tar.gz\n'
            script_payload = b"#!/bin/sh\nexit 0\n"
            script_digest = hashlib.sha256(script_payload).hexdigest()
            clean_environment = {key: value for key, value in os.environ.items() if not key.startswith(("AF_", "AETHERFLOW_"))}
            for payload, environment, expected in (
                (b"", {}, False),
                (b"unverified-synthetic-payload", {}, False),
                (b"<!DOCTYPE html><html>error</html>", {}, False),
                (script_payload, {}, False),
                (script_payload, {"AF_REQUIRE_DOWNLOAD_SHA256": "1"}, False),
                (script_payload, {"AF_DOWNLOAD_SHA256": script_digest}, True),
                (script_payload, {"AF_REQUIRE_DOWNLOAD_SHA256": "1", "AF_DOWNLOAD_SHA256": script_digest}, True),
            ):
                artifact.write_bytes(payload)
                result = subprocess.run(["bash", "-euc", helper, "probe", str(artifact)], env={**clean_environment, "LOGFILE": str(fixture.root / "checksum.log"), **environment}, text=True, capture_output=True)
                self.assertEqual(result.returncode == 0, expected, result.stdout + result.stderr)


    def test_download_checksum_accepts_matching_digest_and_companion_manifests(self):
        for manifest in (None, "sha256", "sha256sum", "manifest", "manifest-no-newline"):
            with self.subTest(manifest=manifest), InstallerFixture("threadfin") as fixture:
                payload = fixture.file("tmp/payload.bin", "fixture download\n")
                digest = hashlib.sha256(payload.read_bytes()).hexdigest()
                environment = {}
                if manifest is None:
                    environment["AF_DOWNLOAD_SHA256"] = digest.upper()
                elif manifest.startswith("manifest"):
                    suffix = "  release.bin" + ("" if manifest.endswith("no-newline") else "\n")
                    checksum = fixture.file("tmp/SHA256SUMS", digest + suffix)
                    environment["AF_DOWNLOAD_CHECKSUM_FILE"] = str(checksum)
                else:
                    fixture.file("tmp/payload.bin." + manifest, digest + "\n")
                program = 'source "$1"; LOGFILE="$AF_FIXTURE_ROOT/checksum.log"; verify_download_sha256 "$2" threadfin https://fixture.invalid/release.bin'
                result = subprocess.run(["bash", "-euc", program, "fixture", str(fixture.root / "packages/common.sh"), str(payload)],
                                        env={**os.environ, "AF_FIXTURE_ROOT": str(fixture.root), **environment}, text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                if manifest is not None:
                    checksum = Path(environment["AF_DOWNLOAD_CHECKSUM_FILE"]) if environment else Path(str(payload) + "." + manifest)
                    checksum.write_text("0" * 64 + (suffix if manifest.startswith("manifest") else "\n"))
                    result = subprocess.run(["bash", "-euc", program, "fixture", str(fixture.root / "packages/common.sh"), str(payload)],
                                            env={**os.environ, "AF_FIXTURE_ROOT": str(fixture.root), **environment}, text=True, capture_output=True)
                    self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)

    def assert_catalog_package_lifecycle(self, app):
        fixture = InstallerFixture(app)
        self.addCleanup(fixture.close)
        retained = canonical_state_sentinels_for_app(fixture.root, app)
        unrelated_sentinel = fixture.root / "var/lib/unrelated-operator-preserve.sentinel"
        for sentinel in (*retained, unrelated_sentinel):
            fixture.file(str(sentinel.relative_to(fixture.root)), "operator-owned history\n")
        if app == "dispatcharr":
            (fixture.root / "var/lib/dispatcharr").chmod(0o755)
            fixture.file("var/lib/dispatcharr/.aetherflow-data-owner", f"aetherflow-dispatcharr-data-v1:{fixture.root}/var/lib/dispatcharr\n").chmod(0o600)
        for action in ("install", "update", "reinstall", "uninstall"):
            with self.subTest(app=app, action=action):
                command_log = fixture.root / "commands.jsonl"
                command_offset = len(command_log.read_text()) if command_log.exists() else 0
                result = fixture.run(action, DELETE_DATA="false")
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(fixture.lock.exists(), action != "uninstall")
                for sentinel in (*retained, unrelated_sentinel):
                    self.assertTrue(sentinel.is_file(), f"{action} removed canonical state: {sentinel}")
                    self.assertEqual(sentinel.read_text(), "operator-owned history\n")
                if action != "uninstall":
                    self.verify_active_state(fixture, fixture.metadata, action, command_offset=command_offset)
                else:
                    self.verify_version_receipts_removed(fixture)
        with self.subTest(app=app, action="install-after-retained-uninstall"):
            command_offset = len((fixture.root / "commands.jsonl").read_text())
            reinstall_after_uninstall = fixture.run("install", AF_FIXTURE_VERSION={"gokapi": "2.2.4", "memos": "26.11.3", "miniflux": "2.3.6"}.get(app, "2.1.0"))
            self.assertEqual(reinstall_after_uninstall.returncode, 0, reinstall_after_uninstall.stdout + reinstall_after_uninstall.stderr)
            self.verify_active_state(fixture, fixture.metadata, "reinstall", command_offset=command_offset)
            for sentinel in (*retained, unrelated_sentinel):
                self.assertTrue(sentinel.is_file(), f"Install after retained uninstall removed: {sentinel}")
                self.assertEqual(sentinel.read_text(), "operator-owned history\n")
        with self.subTest(app=app, action="purge"):
            result = fixture.run("uninstall", DELETE_DATA="true")
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertFalse(fixture.lock.exists())
            self.verify_version_receipts_removed(fixture)
            for sentinel in retained:
                self.assertFalse(sentinel.exists(), f"Purge retained canonical state: {sentinel}")
            self.assertTrue(unrelated_sentinel.is_file(), "Purge removed unrelated operator data")
            self.assertEqual(unrelated_sentinel.read_text(), "operator-owned history\n")

    def test_fetch_and_run_rejects_skip_and_mismatch_checksums(self):
        fixture = InstallerFixture("pihole")
        self.addCleanup(fixture.close)
        payload = '#!/bin/bash\nprintf "%s\\n" "$*" > "$AF_BOOTSTRAP_EXECUTED"\n'
        fixture.file("bootstrap-payload.sh", payload)
        digest = hashlib.sha256(payload.encode()).hexdigest()
        execution_marker = fixture.root / "bootstrap-executed"
        provenance_log = fixture.file("bootstrap-verification.log", "")
        helper = fixture.rewrite(common_functions("fetch_and_run"))
        program = r'''
log_info() { :; }
print_error() { printf '%s\n' "$*" >&2; }
curl() {
    local destination="" argument
    while [[ "$#" -gt 0 ]]; do
        argument="$1"; shift
        if [[ "$argument" == -o ]]; then destination="$1"; shift; fi
    done
    cp -- "$AF_FIXTURE_ROOT/bootstrap-payload.sh" "$destination"
}
''' + helper + '\nfetch_and_run https://fixture.invalid/bootstrap "$1" --fixture-argument\n'
        for checksum in ("SKIP", "", "0" * 64, "g" * 64, "0" * 63, "0" * 65, digest, digest.upper()):
            with self.subTest(checksum=checksum):
                execution_marker.unlink(missing_ok=True)
                provenance_log.write_text("")
                result = subprocess.run(["/bin/bash", "-euc", program, "fixture", checksum], env={
                    **os.environ, "AF_FIXTURE_ROOT": str(fixture.root),
                    "AF_BOOTSTRAP_EXECUTED": str(execution_marker), "LOGFILE": str(provenance_log),
                }, text=True, capture_output=True, timeout=15)
                if checksum.lower() == digest:
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertEqual(execution_marker.read_text(), "--fixture-argument\n")
                    self.assertIn(f"[BOOTSTRAP-PROVENANCE] url=https://fixture.invalid/bootstrap sha256={digest}", provenance_log.read_text())
                else:
                    self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertFalse(execution_marker.exists())
                    self.assertEqual(provenance_log.read_text(), "")
                self.assertFalse(list((fixture.root / "tmp").glob("aetherflow-install-*.sh")))

    def verify_active_state(self, fixture, spec, action, command_offset=0):
        app = fixture.app
        self.assertTrue(fixture.lock.exists(), f"Missing {action} install receipt")
        units = list((fixture.root / "etc/systemd/system").glob("*.service"))
        units += list((fixture.root / "usr/lib/systemd/system").glob("*.service"))
        self.assertTrue(units, "No managed or vendor unit")
        unit = spec["service_name"] + (".timer" if app == "recyclarr" else ".service")
        self.assertTrue((fixture.root / ("active-" + unit)).exists(), "Catalog service was not started")
        for relative in VERSION_RECEIPT_EXPECTATIONS[app]:
            version_file = fixture.root / relative
            self.assertTrue(version_file.is_file(), f"Missing {action} version receipt: {relative}")
            self.assertTrue(version_file.read_text().strip(), f"Empty version receipt: {version_file}")
            self.assertFalse(version_file.is_symlink())
        for relative, pattern in PORT_CONFIG_EXPECTATIONS[app]:
            config = fixture.root / relative
            self.assertTrue(config.is_file(), f"Missing {action} application configuration: {relative}")
            content = config.read_text()
            if relative == "commands.jsonl":
                content = content[command_offset:]
            self.assertRegex(content, pattern.replace("{port}", re.escape(str(spec["default_port"]))), f"{app}: {action} configuration/listener/unit mismatch in {relative}")
        if app == "filebrowser":
            self.assertTrue((fixture.root / "opt/filebrowser/filebrowser.db").is_file())
        elif app == "unpackerr":
            self.assertTrue((fixture.root / "etc/unpackerr/unpackerr.conf").is_file())
        elif app == "mergerfs":
            self.assertTrue((fixture.root / "etc/fuse.conf").is_file())
        if app == "prometheus":
            for alias, binary in (("prometheus", "prometheus"), ("prometheus-node-exporter", "node_exporter")):
                alias_path = fixture.root / "usr/bin" / alias
                self.assertTrue(alias_path.is_symlink())
                self.assertEqual(alias_path.resolve(), fixture.root / "usr/local/bin" / binary)

    def verify_version_receipts_removed(self, fixture):
        for relative in VERSION_RECEIPT_EXPECTATIONS[fixture.app]:
            version_file = fixture.root / relative
            self.assertFalse(version_file.exists(), f"Uninstall retained active version receipt: {relative}")
            self.assertFalse(version_file.is_symlink(), f"Uninstall retained a linked version receipt: {relative}")


class CatalogCredentialAndFailureTests(unittest.TestCase):


    def fixture(self, app):
        fixture = InstallerFixture(app)
        self.addCleanup(fixture.close)
        return fixture

    def assert_success(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


    def test_managed_config_adapter_preserves_metadata_and_uses_atomic_replacement(self):
        fixture = self.fixture("deluge")
        config = fixture.file("root/managed/config.json", '{"operator": "retained"}\n')
        config.chmod(0o600)
        before = config.stat()
        with config.open() as old_descriptor:
            program = common_functions("safe_config_python") + r'''
safe_config_python "$1" <<'PYEOF'
import sys
with ManagedConfig(sys.argv[1]) as config:
    text = config.read_text()
    config.write_text(text + 'updated\n')
    assert config.read_text() == text + 'updated\n'
PYEOF
'''
            result = subprocess.run(["bash", "-euc", program, "fixture", str(config)], text=True, capture_output=True, timeout=10)
            self.assert_success(result)
            self.assertEqual(old_descriptor.read(), '{"operator": "retained"}\n')
        after = config.stat()
        self.assertNotEqual(after.st_ino, before.st_ino)
        self.assertEqual((after.st_uid, after.st_gid, after.st_mode, after.st_nlink), (before.st_uid, before.st_gid, before.st_mode, 1))
        self.assertEqual(config.read_text(), '{"operator": "retained"}\nupdated\n')
        self.assertEqual(list(config.parent.glob(".af-config.*")), [])


    def test_managed_config_adapter_rejects_nonregular_targets(self):
        for variant in ("fifo", "directory", "dangling-symlink"):
            with self.subTest(variant=variant):
                fixture = self.fixture("deluge")
                config = fixture.root / "root/config.json"
                if variant == "fifo":
                    os.mkfifo(config)
                elif variant == "directory":
                    config.mkdir()
                else:
                    config.symlink_to(fixture.root / "root/missing-config.json")
                program = common_functions("safe_config_python", "validate_config_paths") + '\nvalidate_config_paths "$1"\n'
                result = subprocess.run(["bash", "-euc", program, "fixture", str(config)], text=True, capture_output=True, timeout=10)
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertFalse((fixture.root / "root/missing-config.json").exists())


    def run_account_bootstrap(self, app, request, retained=False):
        source = (ROOT / "packages/package/install" / ("installpackage-" + app)).read_text()
        program = next(block for block in re.findall(r"<<'PYEOF'\n(.*?)\nPYEOF", source, re.DOTALL) if "urllib.request" in block)
        open_request = "urllib.request.OpenerDirector.open" if app == "audiobookshelf" else "urllib.request.urlopen"
        with mock.patch.dict(os.environ, {"AF_APP_PORT": "12345", "MASTER_USER": "admin", "MASTER_PASS": "fixture-password", "AF_SEED_USER": "admin", "AF_SEED_PASS": "fixture-password", "AF_BOOTSTRAP_RETAINED": "1" if retained else "0"}):
            with mock.patch.object(sys, "argv", ["-", "admin", "fixture-password"]), mock.patch(open_request, side_effect=request), mock.patch("time.sleep"):
                exec(compile(program, str(ROOT / "packages/package/install" / ("installpackage-" + app)), "exec"), {})


    def test_missing_master_credentials_generates_random_secret_and_znc_loopback_listener(self):
        fixture = self.fixture("znc")
        helper = fixture.rewrite(common_functions("load_master_credentials"))
        body = helper + '\nunset MASTER_USER MASTER_PASS MASTER_HA1\nload_master_credentials\nprintf "%s\\n" "$MASTER_PASS"\n'
        environment = dict(os.environ, PATH=str(fixture.commands) + ":/usr/bin:/bin",
                           AF_FIXTURE_ROOT=str(fixture.root), AF_FIXTURE_APP=fixture.app)
        result = subprocess.run(["/bin/bash", "-euc", body], env=environment, text=True, capture_output=True)
        self.assert_success(result)
        password = result.stdout.strip()
        self.assertNotEqual(password, "adminadmin")
        self.assertRegex(password, r"^[0-9a-f]{32}$")
        credentials = fixture.root / "var/lib/aetherflow/.master.creds"
        self.assertEqual(credentials.stat().st_mode & 0o777, 0o600)
        self.assertEqual(credentials.parent.stat().st_mode & 0o777, 0o700)
        stored = json.loads(credentials.read_text())
        self.assertEqual(stored, {"username": "admin", "password": password,
                                  "ha1": hashlib.md5(f"admin:Welcome to AetherFlow:{password}".encode()).hexdigest()})
        repeated = subprocess.run(["/bin/bash", "-euc", body], env=environment, text=True, capture_output=True)
        self.assert_success(repeated)
        self.assertEqual(repeated.stdout, result.stdout)
        for relative in ("packages/common.sh", "opt/AetherFlow/packages/common.sh"):
            common = fixture.root / relative
            common.write_text(common.read_text() + "\n" + body.rsplit('printf ', 1)[0])
        self.assert_success(fixture.run())
        config = (fixture.root / "var/lib/znc/configs/znc.conf").read_text()
        self.assertNotIn("aetherflowzncsalt123", config)
        self.assertIn("Host = 127.0.0.1", config)
        digest, salt = re.search(r"Pass\s*= sha256#([0-9a-f]{64})#([0-9a-f]{32})#", config).groups()
        self.assertNotEqual(digest, hashlib.sha256(("adminadmin" + salt).encode()).hexdigest())
        self.assertEqual(digest, hashlib.sha256((password + salt).encode()).hexdigest())


class R15SharedInstallerRegressions(unittest.TestCase):
    def shell(self, fixture, program, **environment):
        variables = {
            **os.environ, "PATH": str(fixture.commands) + ":/usr/bin:/bin",
            "AF_FIXTURE_ROOT": str(fixture.root), "AF_FIXTURE_APP": fixture.app,
            "AF_FIXTURE_VERSION": "2.1.0", "AF_FIXTURE_FAILURE": "",
            "AF_TEST_DISABLE_DETACHED_HELPERS": "1",
            "AF_CERTBOT_SYNC_BIN": str(fixture.root / "usr/local/bin/af-certbot-sync"),
            "LOGFILE": str(fixture.root / "helper.log"), "TMPDIR": str(fixture.root / "tmp"), **environment,
        }
        return subprocess.run(["bash", "-euc", 'source "$1"; ' + program, "fixture",
                               str(fixture.root / "packages/common.sh")], env=variables,
                              text=True, capture_output=True, timeout=30)


    def test_companion_manifest_cannot_authorize_an_unrelated_filename_or_bare_digest(self):
        for listing in ("{digest}  other.tar.gz\n", "{digest}\n"):
            with self.subTest(listing=listing), InstallerFixture("navidrome") as fixture:
                digest = hashlib.sha256((fixture.root / "release.tar.gz").read_bytes()).hexdigest()
                result = self.shell(fixture, 'download_file https://fixture.invalid/release.tar.gz "$AF_FIXTURE_ROOT/tmp/artifact"',
                                    AF_TEST_CHECKSUM_MANIFEST="checksums.txt", AF_TEST_CHECKSUM_ASSET="release.tar.gz",
                                    AF_TEST_CHECKSUM_LISTING=listing.format(digest=digest))
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)


    def test_shared_state_rollback_preserves_live_trees_when_stopping_fails(self):
        for stopped_status, active_status in ((73, 3), (0, 0)):
            with self.subTest(stop=stopped_status, active=active_status), InstallerFixture("threadfin") as fixture:
                state = fixture.file("var/lib/threadfin/rollback-state", "previous-state")
                program = r'''
PACKAGE_NAME=threadfin
begin_state_transaction threadfin 34400 / "$AF_FIXTURE_ROOT/var/lib/threadfin"
printf 'live-state' > "$AF_FIXTURE_ROOT/var/lib/threadfin/rollback-state"
systemctl() {
    case "$1" in
        stop) return "$AF_STOP_STATUS" ;;
        is-active) return "$AF_ACTIVE_STATUS" ;;
        *) return 0 ;;
    esac
}
exit 1
'''
                failed = self.shell(fixture, program, AF_STOP_STATUS=str(stopped_status), AF_ACTIVE_STATUS=str(active_status))
                self.assertNotEqual(failed.returncode, 0, failed.stdout + failed.stderr)
                self.assertEqual(state.read_text(), "live-state")
                self.assertFalse(list((fixture.root / "tmp").glob("af-state-*")))
                recovery_root = fixture.root / "var/backups/aetherflow-recovery"
                self.assertEqual(recovery_root.stat().st_mode & 0o777, 0o700)
                backups = list(recovery_root.glob("af-state-*"))
                self.assertEqual(len(backups), 1)
                self.assertEqual((backups[0] / "state/0/rollback-state").read_text(), "previous-state")
                self.assertEqual(backups[0].stat().st_mode & 0o777, 0o700)
                self.assertIn("Incomplete rollback: failed to stop threadfin", failed.stderr)


class R16ShellInstallerRegressions(unittest.TestCase):
    def commands(self, fixture):
        log = fixture.root / 'commands.jsonl'
        return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []


    def run_legacy_cli(self, fixture, *arguments, **environment):
        cli = fixture.file('packages/system/af', fixture.rewrite((ROOT / 'packages/system/af').read_text()))
        variables = {**os.environ, 'AF_FIXTURE_ROOT': str(fixture.root), 'AF_FIXTURE_APP': fixture.app,
                     'PATH': str(fixture.commands) + ':/usr/bin:/bin', 'AETHERFLOW_CLI_BIN': '',
                     'AETHERFLOW_USE_RUNNER': '0', 'AF_KEEP_EXISTING_SECRETS': '0',
                     'AF_TEST_DISABLE_DETACHED_HELPERS': '1',
                     'AF_CERTBOT_SYNC_BIN': str(fixture.root / 'usr/local/bin/af-certbot-sync'), **environment}
        return subprocess.run(['bash', str(cli), *arguments], env=variables, text=True, capture_output=True, timeout=15)


class R17ShellInstallerRegressions(unittest.TestCase):
    commands = R16ShellInstallerRegressions.commands
    shell = R15SharedInstallerRegressions.shell
    run_legacy_cli = R16ShellInstallerRegressions.run_legacy_cli
    patch_host_command = CatalogLifecycleMatrix.patch_host_command

    def database_probe(self, fixture):
        injection = """if command in ('mysqldump', 'pg_dump'):
    if os.environ.get('AF_PROBE_BACKUP') == 'fail': sys.exit(71)
    if os.environ.get('AF_PROBE_BACKUP') != 'empty':
        print((root / os.environ['AF_PROBE_DATABASE']).read_text(), end='')
    (root / 'database-backup-password').write_text(os.environ.get('MYSQL_PWD', os.environ.get('PGPASSWORD', '')))
    sys.exit(0)
if command == 'psql':
    if '--quiet' in arguments:
        print('SELECT 1;')
    elif '--command=ROLLBACK' not in arguments:
        backup = next(argument.split('=', 1)[1] for argument in arguments if argument.startswith('--file=') and argument.endswith('/database.sql'))
        (root / os.environ['AF_PROBE_DATABASE']).write_text(pathlib.Path(backup).read_text())
    sys.exit(0)
if command == 'mysql':
    (root / os.environ['AF_PROBE_DATABASE']).write_text(sys.stdin.read())
    sys.exit(0)
if command == 'systemctl':
"""
        for command in ('mysqldump', 'pg_dump', 'mysql', 'psql'):
            self.patch_host_command(fixture, command, "if command == 'systemctl':\n", injection)


    def test_bash_lock_helpers_cleanup_legacy_swizzin_receipts_and_reject_symlinks(self):
        with InstallerFixture('threadfin') as fixture:
            legacy = fixture.file('etc/Swizzin/.threadfin.lock', 'PORT=18989\n')
            # Legacy `af install` treats /etc/Swizzin receipt as upgrade input (reinstall + keep secrets)
            fixture.file(
                'opt/AetherFlow/packages/package/install/installpackage-threadfin',
                'printf "%s|%s|%s\\n" "$AF_LIFECYCLE_ACTION" "$AF_PACKAGE_ACTION" "$AF_KEEP_EXISTING_SECRETS" > "$AF_FIXTURE_ROOT/install-contract"\n',
            )
            upgraded = self.run_legacy_cli(fixture, 'install', 'threadfin')
            self.assertEqual(upgraded.returncode, 0, upgraded.stdout + upgraded.stderr)
            self.assertEqual((fixture.root / 'install-contract').read_text(), 'reinstall|reinstall|1\n')

            # `write_lock` writes canonical lock and cleans up superseded legacy /etc/Swizzin receipt
            wrote = self.shell(fixture, 'write_lock threadfin')
            self.assertEqual(wrote.returncode, 0, wrote.stdout + wrote.stderr)
            self.assertTrue((fixture.root / 'install/.threadfin.lock').is_file())
            self.assertFalse(legacy.exists())

            # `remove_lock` removes both canonical and legacy /etc/Swizzin receipts
            fixture.file('etc/Swizzin/.threadfin.lock', 'PORT=18989\n')
            removed = self.shell(fixture, 'remove_lock threadfin')
            self.assertEqual(removed.returncode, 0, removed.stdout + removed.stderr)
            self.assertFalse((fixture.root / 'install/.threadfin.lock').exists())
            self.assertFalse(legacy.exists())

            # Symlinked legacy and canonical locks are rejected by both shell helpers and legacy CLI
            outside = fixture.file('srv/outside-lock', 'installed\n')
            legacy.symlink_to(outside)
            failed_write = self.shell(fixture, 'write_lock threadfin')
            self.assertNotEqual(failed_write.returncode, 0, failed_write.stdout + failed_write.stderr)
            self.assertFalse((fixture.root / 'install/.threadfin.lock').exists())
            sym_update = self.run_legacy_cli(fixture, 'update', 'threadfin')
            self.assertNotEqual(sym_update.returncode, 0, sym_update.stdout + sym_update.stderr)
            sym_remove = self.shell(fixture, 'remove_lock threadfin')
            self.assertNotEqual(sym_remove.returncode, 0, sym_remove.stdout + sym_remove.stderr)
            self.assertTrue(outside.is_file())
            legacy.unlink()

            canonical = fixture.root / 'install/.threadfin.lock'
            canonical.symlink_to(outside)
            has_sym = self.shell(fixture, 'has_lock threadfin')
            self.assertNotEqual(has_sym.returncode, 0)
            write_sym = self.shell(fixture, 'write_lock threadfin')
            self.assertNotEqual(write_sym.returncode, 0)
            self.assertTrue(outside.is_file())

    def test_host_command_keeps_the_lines_app_test_modules_patch(self):
        # App test modules text-patch these exact mock lines, e.g. to make `getent passwd <svc>`
        # succeed so purge reaches userdel. Their str.replace() is a silent no-op if a line is
        # reshaped, so add app special cases as separate branches above these lines.
        for line in (
            "elif command == 'getent': sys.exit(2)\n",
            "elif command in ('curl', 'wget'):\n",
        ):
            self.assertEqual(HOST_COMMAND.count(line), 1, line)

    def test_removers_use_safe_tree_deletion_and_refuse_mounts_and_symlink_parents(self):
        for path in (ROOT / 'packages/package/remove').glob('removepackage-*'):
            self.assertNotRegex(path.read_text(), r'\brm\s+-[rf]*r[rf]*f\b', path.name)
        with InstallerFixture('bazarr') as fixture:
            sentinel = fixture.file('srv/operator-data/sentinel', 'unrelated\n')
            target = fixture.root / 'opt/bazarr'
            target.symlink_to(sentinel.parent, target_is_directory=True)
            removed = self.shell(fixture, 'safe_rm_rf "$AF_FIXTURE_ROOT/opt/bazarr/"')
            self.assertEqual(removed.returncode, 0, removed.stdout + removed.stderr)
            self.assertFalse(target.is_symlink())
            self.assertEqual(sentinel.read_text(), 'unrelated\n')
            target.symlink_to(sentinel.parent, target_is_directory=True)
            refused = self.shell(fixture, 'safe_rm_rf "$AF_FIXTURE_ROOT/opt/bazarr/sentinel"')
            self.assertNotEqual(refused.returncode, 0)
            self.assertEqual(sentinel.read_text(), 'unrelated\n')
            target.unlink()
            target.mkdir()
            sentinel = fixture.file('opt/bazarr/sentinel', 'mounted-data\n')
            refused = self.shell(fixture, 'mountpoint() { return 0; }; safe_rm_rf "$AF_FIXTURE_ROOT/opt/bazarr"')
            self.assertNotEqual(refused.returncode, 0)
            self.assertEqual(sentinel.read_text(), 'mounted-data\n')


if __name__ == "__main__":
    unittest.main()
