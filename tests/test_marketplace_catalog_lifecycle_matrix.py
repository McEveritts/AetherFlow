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
    "komga",
    "kapowarr",
    "copyparty",
    "readeck",
    "homebox",
    "actualbudget",
    "olivetin",
    "mumble",
    "collabora",
    "pufferpanel",
    "glance",
    "opengist",
    "houndarr",
    "changedetection",
    "tuwunel",
    "bitmagnet",
    "stirling-pdf",
    "dagu",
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
    "komga": (
        ("etc/komga/komga.env", r"(?m)^SERVER_PORT={port}$"),
        ("etc/komga/komga.env", r"(?m)^SERVER_ADDRESS=127\.0\.0\.1$"),
    ),
    "copyparty": (
        ("etc/copyparty/copyparty.conf", r"(?ms)^\[global\]\n(?:(?!^\[).)*^\s*i:\s*127\.0\.0\.1\s*$"),
        ("etc/copyparty/copyparty.conf", r"(?ms)^\[global\]\n(?:(?!^\[).)*^\s*p:\s*{port}\s*$"),
    ),
    "readeck": (
        ("etc/readeck/readeck.toml", r'(?ms)^\[server\]\n(?:(?!^\[).)*^host\s*=\s*"127\.0\.0\.1"\s*$'),
        ("etc/readeck/readeck.toml", r"(?ms)^\[server\]\n(?:(?!^\[).)*^port\s*=\s*{port}\s*$"),
    ),
    "olivetin": (
        ("etc/olivetin/config.yaml", r'(?m)^listenAddressSingleHTTPFrontend:\s*"127\.0\.0\.1:{port}"\s*$'),
        ("etc/olivetin/config.yaml", r'(?m)^authRequireGuestsToLogin:\s*true\s*$'),
    ),
    "kapowarr": (
        ("etc/kapowarr/kapowarr.env", r"(?m)^KAPOWARR_PORT={port}$"),
        ("etc/kapowarr/kapowarr.env", r"(?m)^KAPOWARR_HOST=127\.0\.0\.1$"),
    ),
    "homebox": (
        ("etc/homebox/homebox.env", r"(?m)^HBOX_WEB_HOST=127\.0\.0\.1$"),
        ("etc/homebox/homebox.env", r"(?m)^HBOX_WEB_PORT={port}$"),
        ("etc/homebox/homebox.env", r"(?m)^HBOX_OPTIONS_ALLOW_REGISTRATION=false$"),
    ),
    "actualbudget": (
        ("etc/actualbudget/actualbudget.env", r"(?m)^ACTUAL_PORT={port}$"),
        ("etc/actualbudget/actualbudget.env", r"(?m)^ACTUAL_HOSTNAME=127\.0\.0\.1$"),
    ),
    "mumble": (
        ("etc/mumble/mumble-server.ini", r"(?m)^port=64738$"),
        ("etc/mumble/mumble-server.ini", r"(?m)^database=.+/var/lib/mumble-server/mumble-server\.sqlite$"),
    ),
    "glance": (
        ("etc/glance/glance.yml", r'(?m)^\s+host:\s*"?127\.0\.0\.1"?\s*$'),
        ("etc/glance/glance.yml", r"(?m)^\s+port:\s*{port}\s*$"),
        ("etc/glance/glance.yml", r"(?m)^\s+proxied:\s*true\s*$"),
    ),
    "collabora": (
        ("etc/systemd/system/coolwsd.service.d/20-aetherflow-port.conf", r"(?m)^ExecStart=.*--port={port}(?:\s|$)"),
        ("var/lib/collabora/port", r"(?m)^{port}$"),
        ("etc/coolwsd/coolwsd.xml", r"<proto(?:\s[^>]*)?>IPv4</proto>"),
        ("etc/coolwsd/coolwsd.xml", r"<listen(?:\s[^>]*)?>loopback</listen>"),
    ),
    "opengist": (
        ("etc/opengist/config.yml", r'(?m)^http\.host:\s*["\']?127\.0\.0\.1["\']?\s*$'),
        ("etc/opengist/config.yml", r"(?m)^http\.port:\s*{port}\s*$"),
        ("etc/opengist/config.yml", r'(?m)^ssh\.git-enabled:\s*["\']?disabled["\']?\s*$'),
    ),
    "houndarr": (
        ("etc/houndarr/houndarr.env", r"(?m)^HOUNDARR_HOST=127\.0\.0\.1$"),
        ("etc/houndarr/houndarr.env", r"(?m)^HOUNDARR_PORT={port}$"),
        ("etc/systemd/system/af-houndarr.service", r"--host 127\.0\.0\.1 --port {port}\b"),
    ),
    "tuwunel": (
        ("etc/tuwunel/tuwunel.toml", r'(?ms)^\[global\.http\.listen\]\n(?:(?!^\[).)*^address\s*=\s*\[\s*"127\.0\.0\.1"\s*\]\s*$'),
        ("etc/tuwunel/tuwunel.toml", r'(?ms)^\[global\.http\.listen\]\n(?:(?!^\[).)*^port\s*=\s*{port}\s*$'),
        ("etc/tuwunel/tuwunel.toml", r'(?ms)^\[global\.registration\]\n(?:(?!^\[).)*^enable\s*=\s*false\s*$'),
    ),
    "changedetection": (
        ("etc/changedetection/changedetection.env", r"(?m)^LISTEN_HOST=127\.0\.0\.1$"),
        ("etc/changedetection/changedetection.env", r"(?m)^PORT={port}$"),
    ),
    "stirling-pdf": (
        ("etc/stirling-pdf/stirling-pdf.env", r"(?m)^SERVER_PORT={port}$"),
        ("etc/stirling-pdf/stirling-pdf.env", r"(?m)^SERVER_ADDRESS=127\.0\.0\.1$"),
        ("etc/stirling-pdf/stirling-pdf.env", r"(?m)^SECURITY_ENABLELOGIN=true$"),
    ),
    "bitmagnet": (
        ("etc/bitmagnet/bitmagnet.env", r"(?m)^HTTP_SERVER_LOCAL_ADDRESS=127\.0\.0\.1:{port}$"),
        ("etc/bitmagnet/bitmagnet.env", r"(?m)^POSTGRES_DSN=postgres://bitmagnet:[^@\s]+@127\.0\.0\.1:5432/bitmagnet\?sslmode=disable$"),
        ("etc/bitmagnet/bitmagnet.env", r"(?m)^DHT_SERVER_PORT=3334$"),
    ),
    "dagu": (
        ("etc/dagu/config.yaml", r'(?m)^host:\s*["\']?127\.0\.0\.1["\']?\s*$'),
        ("etc/dagu/config.yaml", r'(?m)^port:\s*["\']?{port}["\']?\s*$'),
        ("etc/dagu/config.yaml", r'(?ms)^auth:\n(?:[ \t]+.*\n)*?[ \t]+mode:\s*["\']?builtin["\']?\s*$'),
    ),
    "pufferpanel": (
        ("etc/pufferpanel/config.json", r'"web"\s*:\s*\{\s*"host"\s*:\s*"127\.0\.0\.1:{port}"'),
        ("etc/pufferpanel/config.json", r'"sftp"\s*:\s*\{\s*"host"\s*:\s*"127\.0\.0\.1:5657"'),
        ("etc/pufferpanel/config.json", r'"registrationenabled"\s*:\s*false\b'),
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
    "komga": ("opt/komga/.af-version",),
    "copyparty": ("opt/copyparty/.af-version",),
    "readeck": ("opt/readeck/.af-version",),
    "olivetin": ("opt/olivetin/.af-version",),
    "kapowarr": ("opt/kapowarr/.af-version",),
    "homebox": ("opt/homebox/.af-version",),
    "actualbudget": ("opt/actualbudget/.af-version",),
    "mumble": ("var/lib/aetherflow/mumble/.af-version",),
    "glance": ("opt/glance/.af-version",),
    "collabora": ("var/lib/collabora/.af-version",),
    "opengist": ("opt/opengist/.af-version",),
    "houndarr": ("opt/houndarr/.af-version",),
    "tuwunel": ("opt/tuwunel/.af-version",),
    "changedetection": ("opt/changedetection/.af-version",),
    "stirling-pdf": ("opt/stirling-pdf/.af-version",),
    "bitmagnet": ("opt/bitmagnet/.af-version",),
    "dagu": ("opt/dagu/.af-version",),
    "pufferpanel": ("etc/aetherflow-pufferpanel/.af-version",),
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
    "komga": (
        "var/lib/komga/operator-data.sentinel",
        "etc/komga/operator-data.sentinel",
    ),
    "copyparty": (
        "var/lib/copyparty/operator-data.sentinel",
        "var/lib/copyparty/files/operator-data.sentinel",
        "var/lib/copyparty/hist/operator-data.sentinel",
        "etc/copyparty/operator-data.sentinel",
    ),
    "readeck": (
        "var/lib/readeck/operator-data.sentinel",
        "etc/readeck/operator-data.sentinel",
    ),
    "olivetin": (
        "var/lib/olivetin/operator-data.sentinel",
        "var/lib/olivetin/logs/operator-data.sentinel",
        "etc/olivetin/operator-data.sentinel",
    ),
    "kapowarr": (
        "var/lib/kapowarr/operator-data.sentinel",
        "var/lib/kapowarr/temp_downloads/operator-data.sentinel",
        "var/lib/kapowarr/logs/operator-data.sentinel",
        "var/lib/kapowarr/db_staging/operator-data.sentinel",
        "etc/kapowarr/operator-data.sentinel",
    ),
    "homebox": (
        "var/lib/homebox/operator-data.sentinel",
        "var/lib/homebox/data/operator-data.sentinel",
        "etc/homebox/operator-data.sentinel",
    ),
    "actualbudget": (
        "var/lib/actualbudget/operator-data.sentinel",
        "var/lib/actualbudget/server-files/operator-data.sentinel",
        "var/lib/actualbudget/user-files/operator-data.sentinel",
        "etc/actualbudget/operator-data.sentinel",
    ),
    "mumble": (
        "var/lib/mumble-server/operator-data.sentinel",
        "var/log/mumble-server/operator-data.sentinel",
        "etc/mumble/operator-data.sentinel",
    ),
    "glance": (
        "var/lib/glance/operator-data.sentinel",
        "var/lib/glance/assets/operator-data.sentinel",
        "etc/glance/operator-data.sentinel",
    ),
    "collabora": (
        "var/lib/collabora/operator-data.sentinel",
        "etc/coolwsd/operator-data.sentinel",
    ),
    "opengist": (
        "var/lib/opengist/operator-data.sentinel",
        "var/lib/opengist/repos/operator-data.sentinel",
        "etc/opengist/operator-data.sentinel",
    ),
    "houndarr": (
        "var/lib/houndarr/operator-data.sentinel",
        "etc/houndarr/operator-data.sentinel",
    ),
    "tuwunel": (
        "var/lib/tuwunel/operator-data.sentinel",
        "var/lib/tuwunel/media/operator-data.sentinel",
        "etc/tuwunel/operator-data.sentinel",
    ),
    "changedetection": (
        "var/lib/changedetection/operator-data.sentinel",
        "etc/changedetection/operator-data.sentinel",
    ),
    "stirling-pdf": (
        "var/lib/stirling-pdf/operator-data.sentinel",
        "var/lib/stirling-pdf/configs/operator-data.sentinel",
        "etc/stirling-pdf/operator-data.sentinel",
    ),
    "bitmagnet": (
        "var/lib/bitmagnet/operator-data.sentinel",
        "etc/bitmagnet/operator-data.sentinel",
    ),
    "dagu": (
        "var/lib/dagu/operator-data.sentinel",
        "var/lib/dagu/dags/operator-data.sentinel",
        "etc/dagu/operator-data.sentinel",
    ),
    "pufferpanel": (
        "var/lib/pufferpanel/operator-data.sentinel",
        "etc/pufferpanel/operator-data.sentinel",
        "etc/aetherflow-pufferpanel/operator-data.sentinel",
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
        if app == 'collabora' and operation in ('start', 'restart') and any((root / ('masked-' + _cb_u)).exists() for _cb_u in names):
            sys.stderr.write('Failed to start/restart coolwsd.service: Unit coolwsd.service is masked.\n')
            sys.exit(1)
        if app == 'pufferpanel' and operation in ('start', 'restart') and any((root / ('masked-' + _pp_u)).exists() for _pp_u in names):
            sys.stderr.write('Failed to start/restart pufferpanel.service: Unit pufferpanel.service is masked.\n')
            sys.exit(1)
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
                if app == 'komga' and service_unit == 'af-komga.service':
                    _km_port = int(os.environ.get('AF_APP_PORT', '8450'))
                    _km_env_file = root / 'etc/komga/komga.env'
                    if _km_env_file.is_file():
                        for _km_line in _km_env_file.read_text(errors='replace').splitlines():
                            _km_s = _km_line.strip()
                            if _km_s.startswith('SERVER_PORT=') and _km_s.split('=', 1)[1].strip().isdigit():
                                _km_port = int(_km_s.split('=', 1)[1].strip())
                    _km_pdir = root / 'proc/123'
                    (_km_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_km_pdir / 'stat').write_text('123 (java) S 1 123 123 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                    _km_fd = _km_pdir / 'fd/7'
                    if _km_fd.is_symlink() or _km_fd.exists():
                        _km_fd.unlink()
                    _km_fd.symlink_to('socket:[84501]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    _km_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    (root / 'proc/net/tcp').write_text(_km_hdr + f'   0: 0100007F:{_km_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  1000        0 84501 1 0 100 0 0 10 0\n')
                    (root / 'proc/net/tcp6').write_text(_km_hdr)
                if app == 'copyparty' and service_unit == 'af-copyparty.service':
                    _cp_port = int(os.environ.get('AF_APP_PORT', '8454'))
                    _cp_cfg_file = root / 'etc/copyparty/copyparty.conf'
                    if _cp_cfg_file.is_file():
                        _cp_in_global = False
                        for _cp_line in _cp_cfg_file.read_text(errors='replace').splitlines():
                            _cp_s = _cp_line.split('  #', 1)[0].strip()
                            if _cp_s.startswith('[') and _cp_s.rstrip(':').endswith(']'):
                                _cp_in_global = _cp_s.rstrip(':')[1:-1].strip().lower() == 'global'
                            elif _cp_in_global and re.match(r'^-*p\s*:\s*[0-9]+', _cp_s):
                                _cp_p = _cp_s.split(':', 1)[1].split(',', 1)[0].strip()
                                if _cp_p.isdigit():
                                    _cp_port = int(_cp_p)
                    _cp_pdir = root / 'proc/123'
                    (_cp_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_cp_pdir / 'stat').write_text('123 (copyparty) S 1 123 123 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                    _cp_fd = _cp_pdir / 'fd/7'
                    if _cp_fd.is_symlink() or _cp_fd.exists():
                        _cp_fd.unlink()
                    _cp_fd.symlink_to('socket:[84541]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    _cp_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    (root / 'proc/net/tcp').write_text(_cp_hdr + f'   0: 0100007F:{_cp_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  1000        0 84541 1 0 100 0 0 10 0\n')
                    (root / 'proc/net/tcp6').write_text(_cp_hdr)
                if app == 'readeck' and service_unit == 'af-readeck.service':
                    _rd_port = int(os.environ.get('AF_APP_PORT', '8457'))
                    _rd_cfg = root / 'etc/readeck/readeck.toml'
                    if _rd_cfg.is_file():
                        import tomllib as _rd_tomllib
                        try:
                            _rd_data = _rd_tomllib.loads(_rd_cfg.read_text(errors='replace'))
                            _rd_srv = _rd_data.get('server')
                            if isinstance(_rd_srv, dict) and isinstance(_rd_srv.get('port'), int) and not isinstance(_rd_srv.get('port'), bool):
                                _rd_port = _rd_srv['port']
                        except Exception:
                            pass
                    _rd_pdir = root / 'proc/123'
                    (_rd_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_rd_pdir / 'stat').write_text('123 (readeck) S 1 123 123 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                    _rd_fd = _rd_pdir / 'fd/7'
                    if _rd_fd.is_symlink() or _rd_fd.exists():
                        _rd_fd.unlink()
                    _rd_fd.symlink_to('socket:[84571]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    _rd_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    (root / 'proc/net/tcp').write_text(_rd_hdr + f'   0: 0100007F:{_rd_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  1000        0 84571 1 0 100 0 0 10 0\n')
                    (root / 'proc/net/tcp6').write_text(_rd_hdr)
                if app == 'kapowarr' and service_unit == 'af-kapowarr.service':
                    _kp_port = int(os.environ.get('AF_APP_PORT', '8451'))
                    _kp_env_file = root / 'etc/kapowarr/kapowarr.env'
                    if _kp_env_file.is_file():
                        for _kp_line in _kp_env_file.read_text(errors='replace').splitlines():
                            _kp_s = _kp_line.strip()
                            if _kp_s.startswith('KAPOWARR_PORT=') and _kp_s.split('=', 1)[1].strip().isdigit():
                                _kp_port = int(_kp_s.split('=', 1)[1].strip())
                    _kp_pdir = root / 'proc/123'
                    (_kp_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_kp_pdir / 'stat').write_text('123 (python3) S 1 123 123 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                    _kp_fd = _kp_pdir / 'fd/7'
                    if _kp_fd.is_symlink() or _kp_fd.exists():
                        _kp_fd.unlink()
                    _kp_fd.symlink_to('socket:[84511]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    _kp_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    (root / 'proc/net/tcp').write_text(_kp_hdr + f'   0: 0100007F:{_kp_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  1000        0 84511 1 0 100 0 0 10 0\n')
                    (root / 'proc/net/tcp6').write_text(_kp_hdr)
                if app == 'homebox' and service_unit == 'af-homebox.service':
                    _hb_port = int(os.environ.get('AF_APP_PORT', '8459'))
                    _hb_env_file = root / 'etc/homebox/homebox.env'
                    if _hb_env_file.is_file():
                        for _hb_line in _hb_env_file.read_text(errors='replace').splitlines():
                            _hb_s = _hb_line.strip()
                            if _hb_s.startswith('HBOX_WEB_PORT='):
                                _hb_val = _hb_s.split('=', 1)[1].strip().strip('"\'')
                                if _hb_val.isdigit():
                                    _hb_port = int(_hb_val)
                    _hb_pdir = root / 'proc/123'
                    (_hb_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_hb_pdir / 'stat').write_text('123 (homebox) S 1 123 123 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                    _hb_fd = _hb_pdir / 'fd/7'
                    if _hb_fd.is_symlink() or _hb_fd.exists():
                        _hb_fd.unlink()
                    _hb_fd.symlink_to('socket:[84591]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    _hb_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    (root / 'proc/net/tcp').write_text(_hb_hdr + f'   0: 0100007F:{_hb_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  999        0 84591 1 0 100 0 0 10 0\n')
                    (root / 'proc/net/tcp6').write_text(_hb_hdr)
                if app == 'actualbudget' and service_unit == 'af-actualbudget.service':
                    _ab_port = int(os.environ.get('AF_APP_PORT', '8460'))
                    _ab_env_file = root / 'etc/actualbudget/actualbudget.env'
                    if _ab_env_file.is_file():
                        for _ab_line in _ab_env_file.read_text(errors='replace').splitlines():
                            _ab_s = _ab_line.strip()
                            if _ab_s.startswith('ACTUAL_PORT=') and _ab_s.split('=', 1)[1].strip().isdigit():
                                _ab_port = int(_ab_s.split('=', 1)[1].strip())
                    _ab_pdir = root / 'proc/123'
                    (_ab_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_ab_pdir / 'stat').write_text('123 (node) S 1 123 123 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                    _ab_fd = _ab_pdir / 'fd/7'
                    if _ab_fd.is_symlink() or _ab_fd.exists():
                        _ab_fd.unlink()
                    _ab_fd.symlink_to('socket:[84601]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    _ab_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    (root / 'proc/net/tcp').write_text(_ab_hdr + f'   0: 0100007F:{_ab_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  1000        0 84601 1 0 100 0 0 10 0\n')
                    (root / 'proc/net/tcp6').write_text(_ab_hdr)
                if app == 'glance' and service_unit == 'af-glance.service':
                    _gl_port = int(os.environ.get('AF_APP_PORT', '8464'))
                    _gl_cfg_file = root / 'etc/glance/glance.yml'
                    if _gl_cfg_file.is_file():
                        _gl_in_srv = False
                        for _gl_line in _gl_cfg_file.read_text(errors='replace').splitlines():
                            _gl_s = _gl_line.strip()
                            if not _gl_s or _gl_s.startswith('#'):
                                continue
                            if len(_gl_line) - len(_gl_line.lstrip(' ')) == 0:
                                _gl_in_srv = bool(re.match(r"^(?:server|\"server\"|'server')\s*:", _gl_line))
                                continue
                            if _gl_in_srv:
                                _gl_mp = re.match(r"^[ ]+(?:port|\"port\"|'port')\s*:\s*[\"']?([0-9]+)[\"']?", _gl_line)
                                if _gl_mp:
                                    _gl_port = int(_gl_mp.group(1))
                    _gl_pdir = root / 'proc/123'
                    (_gl_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_gl_pdir / 'stat').write_text('123 (glance) S 1 123 123 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                    _gl_fd = _gl_pdir / 'fd/7'
                    if _gl_fd.is_symlink() or _gl_fd.exists():
                        _gl_fd.unlink()
                    _gl_fd.symlink_to('socket:[84641]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    _gl_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    (root / 'proc/net/tcp').write_text(_gl_hdr + f'   0: 0100007F:{_gl_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  999        0 84641 1 0 100 0 0 10 0\n')
                    (root / 'proc/net/tcp6').write_text(_gl_hdr)
                if app == 'opengist' and service_unit == 'af-opengist.service':
                    _og_port = int(os.environ.get('AF_APP_PORT', '8458'))
                    _og_cfg_file = root / 'etc/opengist/config.yml'
                    if _og_cfg_file.is_file():
                        for _og_line in _og_cfg_file.read_text(errors='replace').splitlines():
                            _og_s = _og_line.strip()
                            if _og_s.startswith('http.port:'):
                                _og_val = _og_s.split(':', 1)[1].split('#', 1)[0].strip().strip('"\'')
                                if _og_val.isdigit():
                                    _og_port = int(_og_val)
                    _og_pdir = root / 'proc/123'
                    (_og_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_og_pdir / 'stat').write_text('123 (opengist) S 1 123 123 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                    _og_fd = _og_pdir / 'fd/7'
                    if _og_fd.is_symlink() or _og_fd.exists():
                        _og_fd.unlink()
                    _og_fd.symlink_to('socket:[84581]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    _og_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    (root / 'proc/net/tcp').write_text(_og_hdr + f'   0: 0100007F:{_og_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  999        0 84581 1 0 100 0 0 10 0\n')
                    (root / 'proc/net/tcp6').write_text(_og_hdr)
                if app == 'houndarr' and service_unit == 'af-houndarr.service':
                    _hd_port = int(os.environ.get('AF_APP_PORT', '8452'))
                    _hd_env_file = root / 'etc/houndarr/houndarr.env'
                    if _hd_env_file.is_file():
                        for _hd_line in _hd_env_file.read_text(errors='replace').splitlines():
                            _hd_s = _hd_line.strip()
                            if _hd_s.startswith('HOUNDARR_PORT='):
                                _hd_val = _hd_s.split('=', 1)[1].strip().strip('"\'')
                                if _hd_val.isdigit():
                                    _hd_port = int(_hd_val)
                    _hd_pdir = root / 'proc/123'
                    (_hd_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_hd_pdir / 'stat').write_text('123 (python3) S 1 123 123 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                    _hd_fd = _hd_pdir / 'fd/7'
                    if _hd_fd.is_symlink() or _hd_fd.exists():
                        _hd_fd.unlink()
                    _hd_fd.symlink_to('socket:[84521]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    _hd_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    (root / 'proc/net/tcp').write_text(_hd_hdr + f'   0: 0100007F:{_hd_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  998        0 84521 1 0 100 0 0 10 0\n')
                    (root / 'proc/net/tcp6').write_text(_hd_hdr)
                if app == 'changedetection' and service_unit == 'af-changedetection.service':
                    _cd_port = int(os.environ.get('AF_APP_PORT', '8461'))
                    _cd_host = '127.0.0.1'
                    _cd_env_file = root / 'etc/changedetection/changedetection.env'
                    if _cd_env_file.is_file():
                        for _cd_line in _cd_env_file.read_text(errors='replace').splitlines():
                            _cd_s = _cd_line.strip()
                            if not _cd_s or _cd_s.startswith('#') or '=' not in _cd_s:
                                continue
                            _cd_k, _cd_v = _cd_s.split('=', 1)
                            _cd_k, _cd_v = _cd_k.strip(), _cd_v.strip().strip('\'"')
                            if _cd_k == 'PORT' and _cd_v.isdigit():
                                _cd_port = int(_cd_v)
                            elif _cd_k == 'LISTEN_HOST' and _cd_v:
                                _cd_host = _cd_v
                    _cd_pdir = root / 'proc/123'
                    (_cd_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_cd_pdir / 'stat').write_text('123 (python3) S 1 123 123 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                    _cd_fd = _cd_pdir / 'fd/7'
                    if _cd_fd.is_symlink() or _cd_fd.exists():
                        _cd_fd.unlink()
                    _cd_fd.symlink_to('socket:[84611]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    _cd_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    if ':' in _cd_host:
                        (root / 'proc/net/tcp').write_text(_cd_hdr)
                        (root / 'proc/net/tcp6').write_text(_cd_hdr + f'   0: 00000000000000000000000001000000:{_cd_port:04X} 00000000000000000000000000000000:0000 0A 00000000:00000000 00000000 00000000  998        0 84611 1 0 100 0 0 10 0\n')
                    else:
                        (root / 'proc/net/tcp').write_text(_cd_hdr + f'   0: 0100007F:{_cd_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  998        0 84611 1 0 100 0 0 10 0\n')
                        (root / 'proc/net/tcp6').write_text(_cd_hdr)
                if app == 'stirling-pdf' and service_unit == 'af-stirling-pdf.service':
                    _sp_port = int(os.environ.get('AF_APP_PORT', '8455'))
                    _sp_env_file = root / 'etc/stirling-pdf/stirling-pdf.env'
                    if _sp_env_file.is_file():
                        for _sp_line in _sp_env_file.read_text(errors='replace').splitlines():
                            _sp_s = _sp_line.strip()
                            if _sp_s.startswith('SERVER_PORT='):
                                _sp_val = _sp_s.split('=', 1)[1].strip().strip('"\'')
                                if _sp_val.isdigit():
                                    _sp_port = int(_sp_val)
                    _sp_init_env = root / 'etc/stirling-pdf/initial-login.env'
                    if _sp_init_env.is_file() and not _sp_init_env.is_symlink():
                        _sp_vals = {}
                        for _sp_raw in _sp_init_env.read_text(encoding='utf-8', errors='replace').splitlines():
                            _sp_s = _sp_raw.strip()
                            if not _sp_s or _sp_s.startswith('#') or '=' not in _sp_s:
                                continue
                            _sp_k, _sp_v = _sp_s.split('=', 1)
                            _sp_v = _sp_v.strip()
                            if len(_sp_v) >= 2 and _sp_v[0] == '"' and _sp_v[-1] == '"':
                                _sp_v = re.sub(r'\\(.)', r'\1', _sp_v[1:-1])
                            _sp_vals[_sp_k.strip()] = _sp_v
                        _sp_su = _sp_vals.get('SECURITY_INITIALLOGIN_USERNAME', '')
                        _sp_sp = _sp_vals.get('SECURITY_INITIALLOGIN_PASSWORD', '')
                        if _sp_su and _sp_sp:
                            _sp_st_path = root / 'stirling-pdf-state.json'
                            _sp_st = json.loads(_sp_st_path.read_text()) if _sp_st_path.exists() else {}
                            _sp_st['seeded_user'] = _sp_su
                            _sp_st['seeded_pass_sha256'] = hashlib.sha256(_sp_sp.encode('utf-8')).hexdigest()
                            _sp_st_path.write_text(json.dumps(_sp_st, sort_keys=True))
                            _sp_cfg_dir = root / 'var/lib/stirling-pdf/configs'
                            if _sp_cfg_dir.is_dir() and not list(_sp_cfg_dir.glob('stirling-pdf-DB-*.mv.db')):
                                (_sp_cfg_dir / 'stirling-pdf-DB-2.3.232.mv.db').write_bytes(b'H2-bootstrapped-by-stirling-v3')
                    _sp_pdir = root / 'proc/123'
                    (_sp_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_sp_pdir / 'stat').write_text('123 (java) S 1 123 123 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                    _sp_fd = _sp_pdir / 'fd/7'
                    if _sp_fd.is_symlink() or _sp_fd.exists():
                        _sp_fd.unlink()
                    _sp_fd.symlink_to('socket:[84551]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    _sp_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    (root / 'proc/net/tcp').write_text(_sp_hdr + f'   0: 0100007F:{_sp_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  998        0 84551 1 0 100 0 0 10 0\n')
                    (root / 'proc/net/tcp6').write_text(_sp_hdr)
                if app == 'bitmagnet' and service_unit == 'af-bitmagnet.service':
                    _bm_port = int(os.environ.get('AF_APP_PORT', '8453'))
                    _bm_env_file = root / 'etc/bitmagnet/bitmagnet.env'
                    if _bm_env_file.is_file():
                        for _bm_line in _bm_env_file.read_text(errors='replace').splitlines():
                            _bm_s = _bm_line.strip()
                            if _bm_s.startswith('HTTP_SERVER_LOCAL_ADDRESS='):
                                _bm_val = _bm_s.split('=', 1)[1].strip().strip('"\'')
                                _bm_mp = re.search(r':([0-9]+)$', _bm_val)
                                if _bm_mp:
                                    _bm_port = int(_bm_mp.group(1))
                    _bm_pdir = root / 'proc/123'
                    (_bm_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_bm_pdir / 'stat').write_text('123 (bitmagnet) S 1 123 123 0 -1 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                    _bm_fd = _bm_pdir / 'fd/7'
                    if _bm_fd.is_symlink() or _bm_fd.exists():
                        _bm_fd.unlink()
                    _bm_fd.symlink_to('socket:[84531]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    _bm_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    (root / 'proc/net/tcp').write_text(_bm_hdr + f'   0: 0100007F:{_bm_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  999        0 84531 1 0 100 0 0 10 0\n')
                    (root / 'proc/net/tcp6').write_text(_bm_hdr)
                    _bm_svc_p = root / 'bitmagnet-svc-state.json'
                    _bm_svc = json.loads(_bm_svc_p.read_text()) if _bm_svc_p.exists() else {'mono': 1000000, 'enter': {}}
                    _bm_svc['mono'] = int(_bm_svc.get('mono', 1000000)) + 1000000
                    _bm_svc.setdefault('enter', {})[service_unit] = _bm_svc['mono']
                    _bm_svc_p.write_text(json.dumps(_bm_svc, sort_keys=True))
                if app == 'dagu' and service_unit == 'af-dagu.service':
                    import ipaddress as _dg_ip, struct as _dg_struct
                    _dg_uf = root / 'etc/systemd/system/af-dagu.service'
                    if _dg_uf.is_symlink() and os.readlink(_dg_uf) == '/dev/null':
                        (root / 'active-af-dagu.service').unlink(missing_ok=True)
                        sys.exit(1)
                    _dg_cfg = root / 'etc/dagu/config.yaml'
                    if _dg_uf.is_file():
                        _dg_mc = re.search(r'--config\s+(\S+)', _dg_uf.read_text(encoding='utf-8', errors='replace'))
                        if _dg_mc:
                            _dg_cfg = pathlib.Path(_dg_mc.group(1))
                    if not _dg_cfg.is_file():
                        (root / 'active-af-dagu.service').unlink(missing_ok=True)
                        sys.exit(1)
                    _dg_txt = _dg_cfg.read_text(encoding='utf-8', errors='replace')
                    _dg_m_host = re.search(r'(?m)^host\s*:\s*([^\r\n#]*)', _dg_txt)
                    _dg_m_port = re.search(r'(?m)^port\s*:\s*([^\r\n#]*)', _dg_txt)
                    _dg_m_bp = re.search(r'(?m)^base_path\s*:\s*([^\r\n#]*)', _dg_txt)
                    _dg_m_ap = re.search(r'(?m)^api_base_path\s*:\s*([^\r\n#]*)', _dg_txt)
                    _dg_m_au = re.search(r'(?m)^api_base_url\s*:\s*([^\r\n#]*)', _dg_txt)
                    _dg_m_hl = re.search(r'(?m)^headless\s*:\s*([^\r\n#]*)', _dg_txt)
                    _dg_host = _dg_m_host.group(1).strip().strip('"\'') if _dg_m_host else ''
                    _dg_port_s = _dg_m_port.group(1).strip().strip('"\'') if _dg_m_port else '8080'
                    _dg_port = int(_dg_port_s) if _dg_port_s.isdigit() else 8462
                    _dg_bp_s = _dg_m_bp.group(1).strip().strip('"\'') if _dg_m_bp else ''
                    _dg_ap_s = _dg_m_ap.group(1).strip().strip('"\'') if _dg_m_ap else ''
                    _dg_au_s = _dg_m_au.group(1).strip().strip('"\'') if _dg_m_au else ''
                    _dg_headless = (_dg_m_hl.group(1).strip().strip('"\'').lower() in ('true', '1', 'yes', 'on')) if _dg_m_hl else False
                    _dg_eff_api = _dg_au_s if _dg_au_s else (_dg_ap_s if _dg_ap_s else '/api/v1')
                    _dg_bp_segs = [s for s in _dg_bp_s.strip('/').split('/') if s]
                    _dg_ap_segs = [s for s in _dg_eff_api.strip('/').split('/') if s]
                    _dg_ui_base = ('/' + '/'.join(_dg_bp_segs)) if _dg_bp_segs else ''
                    _dg_api_mount = '/' + '/'.join(_dg_bp_segs + _dg_ap_segs)
                    _dg_auth_mode = 'builtin'
                    _dg_in_auth = False
                    for _dg_ln in _dg_txt.splitlines():
                        _dg_st = _dg_ln.strip()
                        if not _dg_in_auth:
                            if re.match(r'^auth\s*:\s*(?:#.*)?$', _dg_ln):
                                _dg_in_auth = True
                            continue
                        if not _dg_st or _dg_st.startswith('#'):
                            continue
                        if not _dg_ln[0].isspace():
                            break
                        _dg_mm = re.match(r'^[ \t]+mode\s*:\s*([^\r\n#]*)', _dg_ln)
                        if _dg_mm:
                            _dg_mv = _dg_mm.group(1).strip().strip('"\'')
                            if _dg_mv:
                                _dg_auth_mode = _dg_mv
                            break
                    _dg_has_ia, _dg_ia_user, _dg_ia_pf, _dg_in_ia, _dg_ia_ind = False, None, None, False, 0
                    for _dg_ln in _dg_txt.splitlines():
                        _dg_st = _dg_ln.strip()
                        if not _dg_in_ia:
                            _dg_mia = re.match(r'^([ \t]*)initial_admin\s*:\s*(?:#.*)?$', _dg_ln)
                            if _dg_mia:
                                _dg_in_ia, _dg_has_ia, _dg_ia_ind = True, True, len(_dg_mia.group(1))
                            continue
                        if not _dg_st or _dg_st.startswith('#'):
                            continue
                        if len(_dg_ln) - len(_dg_ln.lstrip(' \t')) <= _dg_ia_ind:
                            break
                        _dg_mu = re.match(r'^[ \t]+username\s*:\s*([^\r\n#]*)', _dg_ln)
                        _dg_mp = re.match(r'^[ \t]+password_file\s*:\s*([^\r\n#]*)', _dg_ln)
                        if _dg_mu:
                            _dg_ia_user = _dg_mu.group(1).strip().strip('"\'')
                        if _dg_mp:
                            _dg_ia_pf = _dg_mp.group(1).strip().strip('"\'')
                    _dg_in_paths = False
                    _dg_data_dir = str(root / 'var/lib/dagu/data')
                    _dg_users_dir_s = None
                    for _dg_ln in _dg_txt.splitlines():
                        _dg_st = _dg_ln.strip()
                        if not _dg_in_paths:
                            if re.match(r'^paths\s*:\s*(?:#.*)?$', _dg_ln):
                                _dg_in_paths = True
                            continue
                        if not _dg_st or _dg_st.startswith('#'):
                            continue
                        if not _dg_ln[0].isspace():
                            break
                        _dg_md = re.match(r'^[ \t]+data_dir\s*:\s*([^\r\n#]*)', _dg_ln)
                        _dg_mu2 = re.match(r'^[ \t]+users_dir\s*:\s*([^\r\n#]*)', _dg_ln)
                        if _dg_md:
                            _dg_data_dir = _dg_md.group(1).strip().strip('"\'')
                        if _dg_mu2:
                            _dg_users_dir_s = _dg_mu2.group(1).strip().strip('"\'')
                    _dg_m_fd = re.search(r'(?m)^data_dir\s*:\s*([^\r\n#]*)', _dg_txt)
                    if _dg_m_fd and _dg_m_fd.group(1).strip().strip('"\''):
                        _dg_data_dir = _dg_m_fd.group(1).strip().strip('"\'')
                    _dg_udir = pathlib.Path(_dg_users_dir_s) if _dg_users_dir_s else (pathlib.Path(_dg_data_dir) / 'users')
                    _dg_srv_file = root / 'dagu-server-state.json'
                    _dg_prev = json.loads(_dg_srv_file.read_text(encoding='utf-8')) if _dg_srv_file.exists() else {}
                    _dg_pass_sha = _dg_prev.get('admin_password_sha256')
                    _dg_admin_user = _dg_prev.get('admin_username')
                    _dg_pass_ok = False
                    if _dg_ia_pf:
                        _dg_pfp = pathlib.Path(_dg_ia_pf)
                        if not _dg_pfp.is_file():
                            (root / 'active-af-dagu.service').unlink(missing_ok=True)
                            sys.exit(1)
                        _dg_pass_ok = True
                        _dg_pass_sha = hashlib.sha256(_dg_pfp.read_text(encoding='utf-8').rstrip('\r\n').encode('utf-8')).hexdigest()
                        _dg_admin_user = _dg_ia_user
                    if _dg_auth_mode == 'builtin' and _dg_has_ia and _dg_ia_user and _dg_pass_ok:
                        _dg_udir.mkdir(parents=True, exist_ok=True)
                        _dg_existing_cnt = sum(1 for _p in _dg_udir.rglob('*.json') if _p.is_file() and not _p.is_symlink())
                        if _dg_existing_cnt == 0:
                            (_dg_udir / '00000000-0000-0000-0000-000000000001.json').write_text(json.dumps({
                                'id': '00000000-0000-0000-0000-000000000001',
                                'username': _dg_ia_user,
                                'role': 'admin',
                                'password_hash': '$2a$10$mockhash',
                            }), encoding='utf-8')
                    _dg_srv_file.write_text(json.dumps({
                        'host': _dg_host,
                        'port': _dg_port,
                        'auth_mode': _dg_auth_mode,
                        'headless': _dg_headless,
                        'ui_base_path': _dg_ui_base,
                        'api_mount_path': _dg_api_mount,
                        'users_dir': str(_dg_udir),
                        'admin_username': _dg_admin_user,
                        'admin_password_sha256': _dg_pass_sha,
                    }), encoding='utf-8')
                    _dg_pdir = root / 'proc/4321'
                    (_dg_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_dg_pdir / 'stat').write_text('4321 (dagu) S 1 4321 4321 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0\n')
                    _dg_fd = _dg_pdir / 'fd/3'
                    if _dg_fd.is_symlink() or _dg_fd.exists():
                        _dg_fd.unlink()
                    _dg_fd.symlink_to('socket:[84621]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    _dg_h4 = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    _dg_h6 = '  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    _dg_bh = _dg_host.strip('[]') if _dg_host else '127.0.0.1'
                    if _dg_bh in ('', '*', 'localhost'):
                        _dg_bh = '127.0.0.1'
                    try:
                        _dg_addr = _dg_ip.ip_address(_dg_bh)
                    except ValueError:
                        _dg_addr = _dg_ip.IPv4Address('127.0.0.1')
                    if isinstance(_dg_addr, _dg_ip.IPv4Address):
                        _dg_hex = f"{_dg_struct.unpack('=I', _dg_addr.packed)[0]:08X}"
                        (root / 'proc/net/tcp').write_text(_dg_h4 + f'   0: {_dg_hex}:{_dg_port:04X} 00000000:0000 0A 00000000:00000000 00000000 00000000  999        0 84621 1 0 100 0 0 10 0\n')
                        (root / 'proc/net/tcp6').write_text(_dg_h6)
                    else:
                        _dg_hex6 = ''.join(f'{_w:08X}' for _w in _dg_struct.unpack('=4I', _dg_addr.packed))
                        (root / 'proc/net/tcp').write_text(_dg_h4)
                        (root / 'proc/net/tcp6').write_text(_dg_h6 + f'   0: {_dg_hex6}:{_dg_port:04X} 00000000000000000000000000000000:0000 0A 00000000:00000000 00000000 00000000  999        0 84621 1 0 100 0 0 10 0\n')
                if app == 'pufferpanel' and service_unit == 'pufferpanel.service':
                    import ipaddress as _pp_ip, socket as _pp_sock, struct as _pp_struct
                    def _pp_fold(_o):
                        if isinstance(_o, dict): return {str(_k).lower(): _pp_fold(_v) for _k, _v in _o.items()}
                        if isinstance(_o, list): return [_pp_fold(_x) for _x in _o]
                        return _o
                    def _pp_split(_raw, _dh, _dp):
                        _v = str(_raw or '').strip()
                        if _v.startswith('[') and ']:' in _v:
                            _h, _p = _v[1:].split(']:', 1)
                            if _p.isdigit(): return _h, int(_p)
                        elif ':' in _v:
                            _h, _p = _v.rsplit(':', 1)
                            if _p.isdigit(): return _h, int(_p)
                        return _dh, _dp
                    def _pp_hex(_addr):
                        _c = (_addr or '127.0.0.1').strip().strip('[]')
                        if _c in ('', '*', '0.0.0.0', '::'): return 'tcp6', '0' * 32
                        if _c == 'localhost': _c = '127.0.0.1'
                        _ip = _pp_ip.ip_address(_c)
                        if _ip.version == 4:
                            return 'tcp', f"{_pp_struct.unpack('=I', _pp_sock.inet_pton(_pp_sock.AF_INET, str(_ip)))[0]:08X}"
                        return 'tcp6', ''.join(f'{_w:08X}' for _w in _pp_struct.unpack('=4I', _pp_sock.inet_pton(_pp_sock.AF_INET6, str(_ip))))
                    _pp_cfg_p = root / 'etc/pufferpanel/config.json'
                    _pp_cfg = _pp_fold(json.loads(_pp_cfg_p.read_text(encoding='utf-8'))) if _pp_cfg_p.is_file() else {}
                    _pp_wh_raw = _pp_cfg.get('web.host') if 'web.host' in _pp_cfg else _pp_cfg.get('web', {}).get('host')
                    _pp_wh, _pp_wp = _pp_split(_pp_wh_raw, '127.0.0.1', 8466)
                    _pp_daemon_on = _pp_cfg.get('daemon', {}).get('enable', True) is not False
                    _pp_sh, _pp_sp = _pp_split(_pp_cfg.get('daemon', {}).get('sftp', {}).get('host'), '127.0.0.1', 5657)
                    _pp_listeners = [(_pp_wh, _pp_wp, 50001)]
                    if _pp_daemon_on:
                        _pp_listeners.append((_pp_sh, _pp_sp, 50002))
                    _pp_pdir = root / 'proc/4242'
                    (_pp_pdir / 'fd').mkdir(parents=True, exist_ok=True)
                    (_pp_pdir / 'stat').write_text('4242 (pufferpanel) S 1 4242 4242 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 10 0 0\n', encoding='utf-8')
                    _pp_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                    _pp_v4, _pp_v6 = [_pp_hdr], [_pp_hdr]
                    _pp_i4 = _pp_i6 = 0
                    for _pp_la, _pp_lp, _pp_ino in _pp_listeners:
                        _pp_tbl, _pp_ih = _pp_hex(_pp_la)
                        _pp_ph = f'{int(_pp_lp):04X}'
                        if _pp_tbl == 'tcp':
                            _pp_v4.append(f'   {_pp_i4}: {_pp_ih}:{_pp_ph} 00000000:0000 0A 00000000:00000000 00:00000000 00000000  999        0 {_pp_ino} 1 0000000000000000 100 0 0 10 0\n')
                            _pp_i4 += 1
                        else:
                            _pp_v6.append(f'   {_pp_i6}: {_pp_ih}:{_pp_ph} 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  999        0 {_pp_ino} 1 0000000000000000 100 0 0 10 0\n')
                            _pp_i6 += 1
                        _pp_fd = _pp_pdir / f'fd/{3 + (_pp_ino % 100)}'
                        if _pp_fd.is_symlink() or _pp_fd.exists():
                            _pp_fd.unlink()
                        _pp_fd.symlink_to(f'socket:[{_pp_ino}]')
                    (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                    (root / 'proc/net/tcp').write_text(''.join(_pp_v4), encoding='utf-8')
                    (root / 'proc/net/tcp6').write_text(''.join(_pp_v6), encoding='utf-8')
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
            if app == 'komga' and unit == 'af-komga.service':
                shutil.rmtree(root / 'proc/123', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _km_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_km_hdr)
                (root / 'proc/net/tcp6').write_text(_km_hdr)
            if app == 'copyparty' and unit == 'af-copyparty.service':
                shutil.rmtree(root / 'proc/123', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _cp_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_cp_hdr)
                (root / 'proc/net/tcp6').write_text(_cp_hdr)
            if app == 'readeck' and unit == 'af-readeck.service':
                shutil.rmtree(root / 'proc/123', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _rd_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_rd_hdr)
                (root / 'proc/net/tcp6').write_text(_rd_hdr)
            if app == 'kapowarr' and unit == 'af-kapowarr.service':
                shutil.rmtree(root / 'proc/123', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _kp_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_kp_hdr)
                (root / 'proc/net/tcp6').write_text(_kp_hdr)
            if app == 'homebox' and unit == 'af-homebox.service':
                shutil.rmtree(root / 'proc/123', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _hb_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_hb_hdr)
                (root / 'proc/net/tcp6').write_text(_hb_hdr)
            if app == 'actualbudget' and unit == 'af-actualbudget.service':
                shutil.rmtree(root / 'proc/123', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _ab_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_ab_hdr)
                (root / 'proc/net/tcp6').write_text(_ab_hdr)
            if app == 'glance' and unit == 'af-glance.service':
                shutil.rmtree(root / 'proc/123', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _gl_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_gl_hdr)
                (root / 'proc/net/tcp6').write_text(_gl_hdr)
            if app == 'opengist' and unit == 'af-opengist.service':
                shutil.rmtree(root / 'proc/123', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _og_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_og_hdr)
                (root / 'proc/net/tcp6').write_text(_og_hdr)
            if app == 'houndarr' and unit == 'af-houndarr.service':
                shutil.rmtree(root / 'proc/123', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _hd_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_hd_hdr)
                (root / 'proc/net/tcp6').write_text(_hd_hdr)
            if app == 'changedetection' and unit == 'af-changedetection.service':
                shutil.rmtree(root / 'proc/123', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _cd_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_cd_hdr)
                (root / 'proc/net/tcp6').write_text(_cd_hdr)
            if app == 'stirling-pdf' and unit == 'af-stirling-pdf.service':
                shutil.rmtree(root / 'proc/123', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _sp_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_sp_hdr)
                (root / 'proc/net/tcp6').write_text(_sp_hdr)
            if app == 'bitmagnet' and unit == 'af-bitmagnet.service':
                shutil.rmtree(root / 'proc/123', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _bm_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_bm_hdr)
                (root / 'proc/net/tcp6').write_text(_bm_hdr)
            if app == 'dagu' and unit == 'af-dagu.service':
                shutil.rmtree(root / 'proc/4321', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _dg_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_dg_hdr)
                (root / 'proc/net/tcp6').write_text(_dg_hdr)
            if app == 'pufferpanel' and unit == 'pufferpanel.service':
                shutil.rmtree(root / 'proc/4242', ignore_errors=True)
                (root / 'proc/net').mkdir(parents=True, exist_ok=True)
                _pp_hdr = '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n'
                (root / 'proc/net/tcp').write_text(_pp_hdr, encoding='utf-8')
                (root / 'proc/net/tcp6').write_text(_pp_hdr, encoding='utf-8')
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
    elif app == 'dagu' and operation == 'mask':
        for unit in names:
            _dg_uf = root / 'etc/systemd/system' / unit
            if _dg_uf.is_symlink():
                _dg_uf.unlink()
            if not _dg_uf.exists():
                os.symlink('/dev/null', _dg_uf)
    elif app == 'dagu' and operation == 'unmask':
        for unit in names:
            _dg_uf = root / 'etc/systemd/system' / unit
            if _dg_uf.is_symlink() and os.readlink(_dg_uf) == '/dev/null':
                _dg_uf.unlink()
    elif app == 'pufferpanel' and operation == 'mask':
        for unit in names:
            (root / ('masked-' + unit)).touch()
    elif app == 'pufferpanel' and operation == 'unmask':
        for unit in names:
            (root / ('masked-' + unit)).unlink(missing_ok=True)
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
        if app == 'stirling-pdf' and names == ['af-stirling-pdf.service']:
            _sp_is_active = (root / 'active-af-stirling-pdf.service').exists()
            _sp_is_enabled = (root / 'enabled-af-stirling-pdf.service').exists()
            print('LoadState=loaded')
            print('ActiveState=' + ('active' if _sp_is_active else 'inactive'))
            print('MainPID=' + ('123' if _sp_is_active else '0'))
            print('ControlGroup=')
            print('NRestarts=0')
            print('UnitFileState=' + ('enabled' if _sp_is_enabled else 'disabled'))
            sys.exit(0)
        if app == 'bitmagnet':
            _bm_props = []
            for _bm_i, _bm_a in enumerate(arguments):
                if _bm_a == '-p' and _bm_i + 1 < len(arguments):
                    _bm_props.extend(_p.strip() for _p in arguments[_bm_i + 1].split(',') if _p.strip())
                elif _bm_a.startswith('--property='):
                    _bm_props.extend(_p.strip() for _p in _bm_a.split('=', 1)[1].split(',') if _p.strip())
            if 'DropInPaths' in _bm_props:
                print('DropInPaths=')
                sys.exit(0)
            if _bm_props and set(_bm_props) <= {'NRestarts', 'ActiveEnterTimestampMonotonic', 'ActiveState'}:
                _bm_u = names[0] if names else 'af-bitmagnet.service'
                _bm_svc_p = root / 'bitmagnet-svc-state.json'
                _bm_svc = json.loads(_bm_svc_p.read_text()) if _bm_svc_p.exists() else {}
                if 'NRestarts' in _bm_props:
                    print('NRestarts=0')
                if 'ActiveEnterTimestampMonotonic' in _bm_props:
                    print(f"ActiveEnterTimestampMonotonic={int(_bm_svc.get('enter', {}).get(_bm_u, 0))}")
                if 'ActiveState' in _bm_props:
                    print('ActiveState=' + ('active' if active else 'inactive'))
                sys.exit(0)
        if app == 'dagu' and names:
            _dg_u = names[0]
            if _dg_u == 'dagu.service':
                print('LoadState=not-found')
                print('ActiveState=inactive')
                print('MainPID=0')
                print('ControlGroup=/system.slice/dagu.service')
                print('NRestarts=0')
                print('UnitFileState=disabled')
                sys.exit(0)
            _dg_active = failure != 'readiness' and (root / ('active-' + _dg_u)).exists()
            _dg_enabled = (root / ('enabled-' + _dg_u)).exists()
            _dg_uf = root / 'etc/systemd/system' / _dg_u
            print('LoadState=' + ('loaded' if _dg_uf.exists() else 'not-found'))
            print('ActiveState=' + ('active' if _dg_active else 'inactive'))
            print('MainPID=' + ('4321' if _dg_active else '0'))
            print(f'ControlGroup=/system.slice/{_dg_u}')
            print('NRestarts=0')
            print('UnitFileState=' + ('enabled' if _dg_enabled else 'disabled'))
            sys.exit(0)
        if app == 'pufferpanel' and names:
            _pp_u = names[0]
            _pp_up = failure != 'readiness' and (root / ('active-' + _pp_u)).exists()
            _pp_en = (root / ('enabled-' + _pp_u)).exists()
            _pp_mk = (root / ('masked-' + _pp_u)).exists()
            print('LoadState=' + ('masked' if _pp_mk else 'loaded'))
            print('ActiveState=' + ('active' if _pp_up else 'inactive'))
            print('MainPID=' + ('4242' if _pp_up else '0'))
            print('ControlGroup=')
            print('UnitFileState=' + ('masked' if _pp_mk else ('enabled' if _pp_en else 'disabled')))
            print('KillMode=control-group')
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
    elif app == 'mumble' and operation == 'cat':
        if failure == 'missing-unit':
            sys.exit(4)
        _mb_unit = next((
            _p for _p in (
                root / 'etc/systemd/system/mumble-server.service',
                root / 'usr/lib/systemd/system/mumble-server.service',
            ) if _p.is_file() and not _p.is_symlink()
        ), None)
        if _mb_unit is not None:
            print(f'# {_mb_unit}')
            _mb_txt = _mb_unit.read_text(encoding='utf-8', errors='replace')
            sys.stdout.write(_mb_txt)
            if not _mb_txt.endswith('\n'):
                print('')
            for _mb_d in (
                root / 'usr/lib/systemd/system/mumble-server.service.d',
                root / 'etc/systemd/system/mumble-server.service.d',
            ):
                if _mb_d.is_dir() and not _mb_d.is_symlink():
                    for _mb_cf in sorted(_mb_d.glob('*.conf')):
                        if _mb_cf.is_file() and not _mb_cf.is_symlink():
                            print(f'# {_mb_cf}')
                            sys.stdout.write(_mb_cf.read_text(encoding='utf-8', errors='replace'))
            sys.exit(0)
        sys.exit(1)
    elif app == 'collabora' and operation == 'mask':
        for unit in names:
            (root / ('masked-' + unit)).touch()
    elif app == 'collabora' and operation == 'unmask':
        for unit in names:
            (root / ('masked-' + unit)).unlink(missing_ok=True)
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
    if app == 'copyparty':
        if arguments[:2] == ['-m', 'venv'] or arguments[:3] == ['-I', '-m', 'venv']:
            if failure == 'build': sys.exit(74)
            _cp_venv_dir = pathlib.Path(arguments[-1])
            _cp_bin_dir = _cp_venv_dir / 'bin'
            for _cp_name in ('python', 'python3', 'pip', 'pip3'):
                install_stub(_cp_bin_dir / _cp_name)
            write_file(_cp_bin_dir / 'activate', f'VIRTUAL_ENV="{_cp_venv_dir}"\nexport VIRTUAL_ENV\n')
            sys.exit(0)
        if '-c' in arguments:
            _cp_c_idx = arguments.index('-c')
            _cp_c_code = arguments[_cp_c_idx + 1] if _cp_c_idx + 1 < len(arguments) else ''
            if 'importlib.metadata' in _cp_c_code:
                _cp_ver_file = pathlib.Path(sys.argv[0]).resolve().parent.parent / '.copyparty_version'
                if _cp_ver_file.is_file():
                    print(_cp_ver_file.read_text().strip())
                    sys.exit(0)
                sys.exit(1)
            if 'import jinja2' in _cp_c_code or 'import argon2' in _cp_c_code:
                sys.exit(0)
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
    if app == 'readeck':
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
    if app == 'olivetin':
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
    if app == 'kapowarr':
        _kp_args = arguments[1:] if arguments[:1] == ['-I'] else arguments
        if _kp_args[:2] == ['-m', 'venv']:
            if failure == 'build': sys.exit(74)
            _kp_venv_dir = pathlib.Path(_kp_args[-1])
            _kp_bin_dir = _kp_venv_dir / 'bin'
            for _kp_name in ('python', 'python3', 'pip', 'pip3'):
                install_stub(_kp_bin_dir / _kp_name)
            write_file(_kp_bin_dir / 'activate', f'VIRTUAL_ENV="{_kp_venv_dir}"\nexport VIRTUAL_ENV\n')
            write_file(_kp_venv_dir / 'pyvenv.cfg', f'home = /usr/bin\ninclude-system-site-packages = false\ncommand = /usr/bin/python3 -m venv {_kp_venv_dir}\n')
            write_file(
                _kp_venv_dir / 'site-packages' / 'flask.py',
                'class _G:\n    pass\ng = _G()\n'
                'class _AppContext:\n'
                '    def __init__(self, app):\n        self.app = app\n'
                '    def __enter__(self):\n        return self\n'
                '    def __exit__(self, exc_type, exc_val, exc_tb):\n'
                '        for fn in self.app._teardowns:\n            fn(exc_val)\n'
                '        return False\n'
                'class Flask:\n'
                '    def __init__(self, name):\n        self.name = name\n        self._teardowns = []\n'
                '    def teardown_appcontext(self, fn):\n        self._teardowns.append(fn)\n'
                '    def app_context(self):\n        return _AppContext(self)\n',
            )
            sys.exit(0)
        if len(_kp_args) >= 2 and _kp_args[0] == '-c' and 'ensurepip' in _kp_args[1]:
            print('24.0')
            sys.exit(0)
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        _kp_venv_site = pathlib.Path(sys.argv[0]).resolve().parent.parent / 'site-packages'
        if _kp_venv_site.is_dir() and len(_kp_args) >= 2 and _kp_args[0] == '-c':
            _kp_code = f'import sys; sys.path.insert(0, {str(_kp_venv_site)!r})\n' + _kp_args[1]
            _kp_prefix = ['-I', '-c', _kp_code] if arguments[:1] == ['-I'] else ['-c', _kp_code]
            os.execv(real_python, [real_python, *_kp_prefix, *_kp_args[2:]])
        os.execv(real_python, [real_python, *arguments])
    if app == 'homebox':
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
    if app == 'actualbudget':
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
    if app == 'glance':
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
    if app == 'collabora':
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
    if app == 'opengist':
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
    if app == 'houndarr':
        _hd_args = arguments[1:] if arguments[:1] == ['-I'] else arguments
        if _hd_args[:2] == ['-m', 'venv']:
            if failure == 'build': sys.exit(74)
            _hd_venv_dir = pathlib.Path(_hd_args[-1])
            _hd_bin_dir = _hd_venv_dir / 'bin'
            for _hd_name in ('python', 'python3', 'pip', 'pip3'):
                install_stub(_hd_bin_dir / _hd_name)
            write_file(_hd_bin_dir / 'activate', f'VIRTUAL_ENV="{_hd_venv_dir}"\nexport VIRTUAL_ENV\n')
            write_file(_hd_venv_dir / 'pyvenv.cfg', f'home = /usr/bin\ninclude-system-site-packages = false\ncommand = /usr/bin/python3 -m venv {_hd_venv_dir}\n')
            sys.exit(0)
        _hd_self = str(pathlib.Path(sys.argv[0]).resolve())
        if '/python/bin/python' in _hd_self and len(_hd_args) >= 2 and _hd_args[0] == '-c' and 'sys.version_info.major' in _hd_args[1]:
            print('3.13.7' if 'micro' in _hd_args[1] else '3.13')
            sys.exit(0)
        real_python = next((p for p in ('/usr/bin/python3.14', '/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        if '-' in arguments and 'HOUNDARR_SETUP_CHECK_URL' in os.environ:
            _hd_prog = sys.stdin.read()
            if 'HOUNDARR_SETUP_CHECK_URL' in _hd_prog:
                _hd_shim = (
                    'import os as _hd_os, pathlib as _hd_pl, sqlite3 as _hd_sq, urllib.error as _hd_ue, urllib.request as _hd_ur\n'
                    f'_hd_root = _hd_pl.Path({str(root)!r})\n'
                    f'_hd_failure = {failure!r}\n'
                    'class _HdResp:\n'
                    '    def __init__(self, status, headers):\n'
                    '        self.status = status\n'
                    '        self.headers = headers\n'
                    '    def __enter__(self): return self\n'
                    '    def __exit__(self, *a): return False\n'
                    'class _HdOpener:\n'
                    '    def open(self, req, timeout=15):\n'
                    '        _u = req.full_url if hasattr(req, "full_url") else str(req)\n'
                    '        if _hd_failure == "readiness" or not (_hd_root / "active-af-houndarr.service").exists():\n'
                    '            raise _hd_ue.URLError("connection refused")\n'
                    '        _mode = _hd_os.environ.get("HOUNDARR_SETUP_AUTH_MODE", "builtin")\n'
                    '        _base = _hd_os.environ.get("HOUNDARR_SETUP_URL_BASE", "")\n'
                    '        if _mode == "proxy":\n'
                    '            raise _hd_ue.HTTPError(_u, 302, "Found", {"Location": f"{_base}/"}, None)\n'
                    '        _seeded = False\n'
                    '        _db = _hd_root / "var/lib/houndarr/houndarr.db"\n'
                    '        if _db.is_file():\n'
                    '            _c = _hd_sq.connect(str(_db))\n'
                    '            try:\n'
                    '                _row = _c.execute("SELECT value FROM settings WHERE key = ?", ("password_hash",)).fetchone()\n'
                    '                _seeded = bool(_row and _row[0])\n'
                    '            except _hd_sq.Error:\n'
                    '                _seeded = False\n'
                    '            finally:\n'
                    '                _c.close()\n'
                    '        if _seeded:\n'
                    '            raise _hd_ue.HTTPError(_u, 302, "Found", {"Location": f"{_base}/login"}, None)\n'
                    '        return _HdResp(200, {})\n'
                    '_hd_ur.build_opener = lambda *a, **kw: _HdOpener()\n'
                )
                sys.exit(subprocess.run([real_python, *arguments], input=_hd_shim + _hd_prog, text=True).returncode)
            sys.exit(subprocess.run([real_python, *arguments], input=_hd_prog, text=True).returncode)
        os.execv(real_python, [real_python, *arguments])
    if app == 'tuwunel':
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
    if app == 'changedetection':
        _cd_args = arguments[1:] if arguments[:1] == ['-I'] else arguments
        if _cd_args[:2] == ['-m', 'venv']:
            if failure == 'build': sys.exit(74)
            _cd_venv_dir = pathlib.Path(_cd_args[-1])
            _cd_bin_dir = _cd_venv_dir / 'bin'
            _cd_bin_dir.mkdir(parents=True, exist_ok=True)
            _cd_sp_dir = _cd_venv_dir / f'lib/python{sys.version_info.major}.{sys.version_info.minor}/site-packages'
            _cd_sp_dir.mkdir(parents=True, exist_ok=True)
            _cd_real_py = sys.executable
            for _cd_py_name in ('python', 'python3'):
                _cd_py_link = _cd_bin_dir / _cd_py_name
                if _cd_py_link.is_symlink() or _cd_py_link.exists():
                    _cd_py_link.unlink()
                _cd_py_link.symlink_to(_cd_real_py)
            for _cd_pip_name in ('pip', 'pip3'):
                install_stub(_cd_bin_dir / _cd_pip_name)
            write_file(_cd_bin_dir / 'activate', f'VIRTUAL_ENV="{_cd_venv_dir}"\nexport VIRTUAL_ENV\n')
            write_file(_cd_venv_dir / 'pyvenv.cfg', f'home = {os.path.dirname(_cd_real_py)}\ninclude-system-site-packages = false\ncommand = {_cd_real_py} -m venv {_cd_venv_dir}\n')
            sys.exit(0)
        if len(_cd_args) >= 2 and _cd_args[0] == '-c' and 'ensurepip' in _cd_args[1]:
            print('24.0')
            sys.exit(0)
        os.execv(sys.executable, [sys.executable, *arguments])
    if app == 'stirling-pdf':
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
    if app == 'bitmagnet':
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
    if app == 'dagu':
        real_python = next((p for p in ('/usr/bin/python3.13', '/usr/bin/python3.12', '/usr/bin/python3.11', '/usr/bin/python3') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/python3')
        os.execv(real_python, [real_python, *arguments])
    if app == 'pufferpanel':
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
    elif app == 'komga' and url.startswith('https://api.github.com/repos/gotson/komga/releases/'):
        if failure == 'download':
            sys.exit(22)
        import io, zipfile
        _km_bare = url.split('?', 1)[0]
        _km_ver = _km_bare.split('/releases/tags/', 1)[1] if '/releases/tags/' in _km_bare else version
        _km_buf = io.BytesIO()
        with zipfile.ZipFile(_km_buf, 'w', compression=zipfile.ZIP_STORED) as _km_zf:
            _km_zi = zipfile.ZipInfo('META-INF/MANIFEST.MF', date_time=(2026, 1, 1, 0, 0, 0))
            _km_zf.writestr(_km_zi, f'Manifest-Version: 1.0\nImplementation-Version: {_km_ver}\n')
        _km_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_km_buf.getvalue()).hexdigest()
        _km_jar_name = f'komga-{_km_ver}.jar'
        _km_jar_asset = {
            'name': _km_jar_name,
            'browser_download_url': f'https://github.com/gotson/komga/releases/download/{_km_ver}/{_km_jar_name}',
        }
        if failure not in ('checksum', 'missing-checksum'):
            _km_jar_asset['digest'] = 'sha256:' + _km_sha
        _km_payload = json.dumps({
            'tag_name': _km_ver,
            'draft': False,
            'prerelease': False,
            'assets': [
                _km_jar_asset,
                {'name': 'checksums_sha256.txt', 'browser_download_url': f'https://github.com/gotson/komga/releases/download/{_km_ver}/checksums_sha256.txt'},
            ],
        })
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(_km_payload)
        else:
            print(_km_payload)
    elif app == 'komga' and url.startswith('https://github.com/gotson/komga/releases/download/'):
        if failure == 'download':
            sys.exit(22)
        import io, zipfile
        _km_bare = url.split('?', 1)[0]
        _km_m = re.search(r'/releases/download/([^/]+)/', _km_bare)
        _km_ver = _km_m.group(1) if _km_m else version
        _km_buf = io.BytesIO()
        with zipfile.ZipFile(_km_buf, 'w', compression=zipfile.ZIP_STORED) as _km_zf:
            _km_zi = zipfile.ZipInfo('META-INF/MANIFEST.MF', date_time=(2026, 1, 1, 0, 0, 0))
            _km_zf.writestr(_km_zi, f'Manifest-Version: 1.0\nImplementation-Version: {_km_ver}\n')
        _km_jar_bytes = _km_buf.getvalue()
        if _km_bare.endswith('/checksums_sha256.txt'):
            if failure in ('checksum', 'missing-checksum'):
                sys.exit(22)
            _km_sha = '0' * 64 if failure == 'corrupt-checksum' else hashlib.sha256(_km_jar_bytes).hexdigest()
            _km_manifest = f'{_km_sha}  komga-{_km_ver}.jar\n'
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_text(_km_manifest)
            else:
                sys.stdout.write(_km_manifest)
        elif _km_bare.endswith('.jar'):
            _km_out = b'corrupt release' if failure == 'archive' else _km_jar_bytes
            if target and target != '/dev/null':
                publish(target, _km_out, url)
            else:
                sys.stdout.buffer.write(_km_out)
        else:
            sys.exit(22)
    elif app == 'komga' and ('://127.0.0.1' in url or '://[::1]' in url):
        _km_wo = ''
        _km_method = 'GET'
        _km_fail_http = False
        for _km_i, _km_a in enumerate(arguments):
            if _km_a in ('-w', '--write-out') and _km_i + 1 < len(arguments):
                _km_wo = arguments[_km_i + 1]
            elif _km_a in ('-X', '--request') and _km_i + 1 < len(arguments):
                _km_method = arguments[_km_i + 1].upper()
            elif _km_a == '--fail' or (_km_a.startswith('-') and not _km_a.startswith('--') and 'f' in _km_a[1:]):
                _km_fail_http = True
        def _km_emit(_code, _body):
            if target != '/dev/null':
                if target:
                    _dst = pathlib.Path(target)
                    _dst.parent.mkdir(parents=True, exist_ok=True)
                    _dst.write_text(_body)
                else:
                    sys.stdout.write(_body)
            if _km_wo:
                sys.stdout.write(_km_wo.replace('\\n', '\n').replace('%{http_code}', str(_code)))
            if _km_fail_http and _code >= 400:
                sys.exit(22)
            sys.exit(0)
        _km_host_and_path = url.split('://', 1)[1]
        _km_path = ('/' + _km_host_and_path.split('/', 1)[1]).split('?', 1)[0] if '/' in _km_host_and_path else '/'
        if not (root / 'active-af-komga.service').exists():
            sys.exit(22)
        if _km_path == '/actuator/health':
            if failure == 'readiness':
                sys.exit(22)
            _km_emit(200, '{"status":"UP"}')
        _km_state_path = root / 'komga-claim-state.json'
        _km_state = json.loads(_km_state_path.read_text()) if _km_state_path.exists() else {}
        _km_headers = {}
        _km_user = ''
        for _km_line in curl_config_text.splitlines():
            _km_line = _km_line.strip()
            _km_m = re.match(r'^([a-zA-Z0-9_-]+)\s*=\s*"(.*)"$', _km_line)
            if not _km_m:
                continue
            _km_k, _km_v = _km_m.group(1), _km_m.group(2)
            _km_v = re.sub(r'\\(.)', lambda _mm: {'"': '"', '\\': '\\', 'n': '\n', 'r': '\r'}.get(_mm.group(1), _mm.group(0)), _km_v)
            if _km_k == 'header' and ':' in _km_v:
                _km_hk, _km_hv = _km_v.split(':', 1)
                _km_headers[_km_hk.strip().lower()] = _km_hv.strip()
            elif _km_k == 'user':
                _km_user = _km_v
        if _km_path == '/api/v1/claim':
            _km_claimed = bool(_km_state.get('claimed', False)) and (root / 'var/lib/komga/database.sqlite').is_file()
            if _km_method == 'GET':
                _km_emit(200, json.dumps({'isClaimed': _km_claimed}))
            elif _km_method == 'POST':
                if _km_claimed:
                    _km_emit(400, '{"message":"This server has already been claimed"}')
                _km_email = _km_headers.get('x-komga-email', '')
                _km_pw = _km_headers.get('x-komga-password', '')
                if not _km_email or not _km_pw:
                    _km_emit(400, '{"error":"missing credentials"}')
                _km_state = {
                    'claimed': True,
                    'email': _km_email,
                    'creds_sha256': hashlib.sha256(f'{_km_email}:{_km_pw}'.encode('utf-8')).hexdigest(),
                }
                _km_state_path.write_text(json.dumps(_km_state))
                _km_db = root / 'var/lib/komga/database.sqlite'
                _km_db.parent.mkdir(parents=True, exist_ok=True)
                _km_db.write_bytes(b'fixture-komga-sqlite\n')
                _km_emit(200, json.dumps({'id': '1', 'email': _km_email}))
            else:
                _km_emit(405, '{"error":"method not allowed"}')
        elif _km_path == '/api/v2/users/me':
            _km_actual = hashlib.sha256(_km_user.encode('utf-8')).hexdigest() if _km_user else ''
            if not _km_state.get('creds_sha256') or _km_actual != _km_state.get('creds_sha256'):
                _km_emit(401, '{"error":"Unauthorized"}')
            _km_emit(200, json.dumps({'id': '1', 'email': _km_state.get('email', ''), 'roles': ['ADMIN', 'USER']}))
        else:
            sys.exit(22)
    elif app == 'copyparty' and url.startswith('https://pypi.org/pypi/copyparty/'):
        if failure == 'download':
            sys.exit(22)
        import io, zipfile
        _cp_bare = url.split('?', 1)[0]
        _cp_m = re.match(r'^https://pypi\.org/pypi/copyparty/([^/]+)/json$', _cp_bare)
        _cp_ver = _cp_m.group(1) if _cp_m else version
        _cp_dist = f'copyparty-{_cp_ver}.dist-info'
        _cp_buf = io.BytesIO()
        with zipfile.ZipFile(_cp_buf, 'w', compression=zipfile.ZIP_STORED) as _cp_zf:
            for _cp_zn, _cp_zb in (
                ('copyparty/__init__.py', f'__version__ = "{_cp_ver}"\n'),
                (f'{_cp_dist}/METADATA', f'Metadata-Version: 2.1\nName: copyparty\nVersion: {_cp_ver}\n'),
                (f'{_cp_dist}/WHEEL', 'Wheel-Version: 1.0\nGenerator: fixture\nRoot-Is-Purelib: true\nTag: py3-none-any\n'),
                (f'{_cp_dist}/RECORD', ''),
            ):
                _cp_zi = zipfile.ZipInfo(_cp_zn, date_time=(2026, 1, 1, 0, 0, 0))
                _cp_zf.writestr(_cp_zi, _cp_zb)
        _cp_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_cp_buf.getvalue()).hexdigest()
        _cp_digests = {} if failure in ('checksum', 'missing-checksum') else {'sha256': _cp_sha}
        _cp_whl_name = f'copyparty-{_cp_ver}-py3-none-any.whl'
        _cp_payload = json.dumps({
            'info': {'name': 'copyparty', 'version': _cp_ver},
            'urls': [{
                'filename': _cp_whl_name,
                'packagetype': 'bdist_wheel',
                'yanked': False,
                'url': f'https://files.pythonhosted.org/packages/fixture/{_cp_whl_name}',
                'digests': _cp_digests,
            }],
        }).encode()
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_bytes(_cp_payload)
        else:
            sys.stdout.buffer.write(_cp_payload)
    elif app == 'copyparty' and url.startswith('https://files.pythonhosted.org/'):
        if failure == 'download':
            sys.exit(22)
        import io, zipfile
        _cp_fname = url.split('?', 1)[0].rsplit('/', 1)[-1]
        _cp_m = re.match(r'^copyparty-([^-]+)-py3-none-any\.whl$', _cp_fname)
        _cp_ver = _cp_m.group(1) if _cp_m else version
        _cp_dist = f'copyparty-{_cp_ver}.dist-info'
        _cp_buf = io.BytesIO()
        with zipfile.ZipFile(_cp_buf, 'w', compression=zipfile.ZIP_STORED) as _cp_zf:
            for _cp_zn, _cp_zb in (
                ('copyparty/__init__.py', f'__version__ = "{_cp_ver}"\n'),
                (f'{_cp_dist}/METADATA', f'Metadata-Version: 2.1\nName: copyparty\nVersion: {_cp_ver}\n'),
                (f'{_cp_dist}/WHEEL', 'Wheel-Version: 1.0\nGenerator: fixture\nRoot-Is-Purelib: true\nTag: py3-none-any\n'),
                (f'{_cp_dist}/RECORD', ''),
            ):
                _cp_zi = zipfile.ZipInfo(_cp_zn, date_time=(2026, 1, 1, 0, 0, 0))
                _cp_zf.writestr(_cp_zi, _cp_zb)
        _cp_out = b'corrupt release' if failure == 'archive' else _cp_buf.getvalue()
        if target and target != '/dev/null':
            publish(target, _cp_out, url)
        else:
            sys.stdout.buffer.write(_cp_out)
    elif app == 'copyparty' and ('://127.0.0.1' in url or '://[::1]' in url):
        _cp_wo = ''
        _cp_fail_http = False
        for _cp_i, _cp_a in enumerate(arguments):
            if _cp_a in ('-w', '--write-out') and _cp_i + 1 < len(arguments):
                _cp_wo = arguments[_cp_i + 1]
            elif _cp_a == '--fail' or (_cp_a.startswith('-') and not _cp_a.startswith('--') and 'f' in _cp_a[1:]):
                _cp_fail_http = True
        if failure == 'readiness' or not (root / 'active-af-copyparty.service').exists():
            sys.exit(22)
        _cp_body = '<html><title>copyparty</title></html>\n'
        if target != '/dev/null':
            if target:
                _cp_dst = pathlib.Path(target)
                _cp_dst.parent.mkdir(parents=True, exist_ok=True)
                _cp_dst.write_text(_cp_body)
            else:
                sys.stdout.write(_cp_body)
        if _cp_wo:
            sys.stdout.write(_cp_wo.replace('\\n', '\n').replace('%{http_code}', '200'))
        sys.exit(0)
    elif app == 'readeck' and url.startswith('https://codeberg.org/api/v1/repos/readeck/readeck/releases'):
        if failure == 'download':
            sys.exit(22)
        _rd_bare = url.split('?', 1)[0]
        if '/releases/tags/' in _rd_bare:
            _rd_tag = _rd_bare.split('/releases/tags/', 1)[1]
            _rd_ver = _rd_tag.lstrip('vV')
        else:
            _rd_tag = version
            _rd_ver = version.lstrip('vV')
        _rd_assets = []
        for _rd_arch in ('linux-amd64', 'linux-arm64', 'linux-arm-5', 'linux-386'):
            _rd_bin = f'readeck-{_rd_ver}-{_rd_arch}'
            _rd_url = f'https://codeberg.org/readeck/readeck/releases/download/{_rd_tag}/{_rd_bin}'
            _rd_assets.append({'name': _rd_bin, 'browser_download_url': _rd_url})
            _rd_assets.append({'name': f'{_rd_bin}.sha256', 'browser_download_url': f'{_rd_url}.sha256'})
        _rd_rel = {'tag_name': _rd_tag, 'draft': False, 'prerelease': False, 'assets': _rd_assets}
        _rd_payload = json.dumps([_rd_rel] if _rd_bare.endswith('/releases') else _rd_rel)
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(_rd_payload)
        else:
            print(_rd_payload)
    elif app == 'readeck' and url.startswith('https://codeberg.org/readeck/readeck/releases/download/'):
        if failure == 'download':
            sys.exit(22)
        _rd_bare = url.split('?', 1)[0]
        _rd_bin_bytes = (root / 'host-command').read_bytes()
        if _rd_bare.endswith('.sha256'):
            if failure in ('checksum', 'missing-checksum'):
                sys.exit(22)
            _rd_asset = _rd_bare.rsplit('/', 1)[-1][:-len('.sha256')]
            _rd_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_rd_bin_bytes).hexdigest()
            _rd_manifest = f'{_rd_sha}  {_rd_asset}\n'
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_text(_rd_manifest)
            else:
                sys.stdout.write(_rd_manifest)
        else:
            _rd_out = b'corrupt release' if failure == 'archive' else _rd_bin_bytes
            if target and target != '/dev/null':
                publish(target, _rd_out, url)
            else:
                sys.stdout.buffer.write(_rd_out)
    elif app == 'readeck' and ('://127.0.0.1' in url or '://[::1]' in url):
        _rd_wo = ''
        _rd_fail_http = False
        for _rd_i, _rd_a in enumerate(arguments):
            if _rd_a in ('-w', '--write-out') and _rd_i + 1 < len(arguments):
                _rd_wo = arguments[_rd_i + 1]
            elif _rd_a == '--fail' or (_rd_a.startswith('-') and not _rd_a.startswith('--') and 'f' in _rd_a[1:]):
                _rd_fail_http = True
        def _rd_emit(_code, _body):
            if target != '/dev/null':
                if target:
                    _dst = pathlib.Path(target)
                    _dst.parent.mkdir(parents=True, exist_ok=True)
                    _dst.write_text(_body)
                else:
                    sys.stdout.write(_body)
            if _rd_wo:
                sys.stdout.write(_rd_wo.replace('\\n', '\n').replace('%{http_code}', str(_code)))
            if _rd_fail_http and _code >= 400:
                sys.exit(22)
            sys.exit(0)
        if not (root / 'active-af-readeck.service').exists():
            sys.exit(22)
        _rd_host_and_path = url.split('://', 1)[1]
        _rd_path = ('/' + _rd_host_and_path.split('/', 1)[1]).split('?', 1)[0] if '/' in _rd_host_and_path else '/'
        if _rd_path.endswith('/api/info'):
            if failure == 'readiness':
                sys.exit(22)
            _rd_emit(200, json.dumps({'version': {'canonical': version}}))
        elif _rd_path.endswith('/onboarding'):
            if failure == 'readiness':
                sys.exit(22)
            import tomllib as _rd_tomllib
            _rd_has_user = False
            _rd_cfg_path = root / 'etc/readeck/readeck.toml'
            if _rd_cfg_path.is_file():
                _rd_cfg = _rd_tomllib.loads(_rd_cfg_path.read_text(encoding='utf-8', errors='replace'))
                _rd_data_dir = (_rd_cfg.get('main') or {}).get('data_directory', '') or str(root / 'var/lib/readeck')
                _rd_db_src = (_rd_cfg.get('database') or {}).get('source', '')
                _rd_sq_path = None
                if not _rd_db_src:
                    _rd_sq_path = pathlib.Path(_rd_data_dir) / 'db.sqlite3'
                elif _rd_db_src.startswith(('sqlite3:', 'sqlite:')):
                    _rd_rest = _rd_db_src.split(':', 1)[1].split('?', 1)[0]
                    if _rd_rest.startswith('file:'):
                        _rd_rest = _rd_rest[5:]
                    if _rd_rest.startswith('///'):
                        _rd_sq_path = pathlib.Path('/' + _rd_rest.lstrip('/'))
                    elif os.path.isabs(_rd_rest):
                        _rd_sq_path = pathlib.Path(_rd_rest)
                    else:
                        _rd_sq_path = (root / 'var/lib/readeck') / _rd_rest
                if _rd_sq_path is not None and _rd_sq_path.is_file():
                    _rd_has_user = ':user=' in _rd_sq_path.read_text(encoding='utf-8', errors='replace')
            _rd_emit(303 if _rd_has_user else 200, '' if _rd_has_user else '<html>onboarding</html>')
        else:
            sys.exit(22)
    elif app == 'olivetin' and url.startswith('https://api.github.com/repos/OliveTin/OliveTin/releases/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _ot_bare = url.split('?', 1)[0]
        _ot_ver = _ot_bare.split('/releases/tags/', 1)[1] if '/releases/tags/' in _ot_bare else ('3000.24.1' if not version.startswith('3000.') else version)
        _ot_arch_root = 'OliveTin-linux-amd64'
        _ot_asset_name = _ot_arch_root + '.tar.gz'
        _ot_buf = io.BytesIO()
        with tarfile.open(fileobj=_ot_buf, mode='w') as _ot_tf:
            for _ot_d in (_ot_arch_root, _ot_arch_root + '/webui'):
                _ot_ti = tarfile.TarInfo(_ot_d)
                _ot_ti.type, _ot_ti.mode, _ot_ti.mtime = tarfile.DIRTYPE, 0o755, 0
                _ot_tf.addfile(_ot_ti)
            for _ot_n, _ot_b, _ot_m in (
                ('OliveTin', f'#!/bin/sh\necho OliveTin {_ot_ver}\n'.encode('utf-8'), 0o755),
                ('webui/index.html', f'<!doctype html><title>OliveTin {_ot_ver}</title>\n'.encode('utf-8'), 0o644),
                ('LICENSE', b'AGPL-3.0\n', 0o644),
                ('README.md', b'# OliveTin\n', 0o644),
            ):
                _ot_ti = tarfile.TarInfo(_ot_arch_root + '/' + _ot_n)
                _ot_ti.size, _ot_ti.mode, _ot_ti.mtime = len(_ot_b), _ot_m, 0
                _ot_tf.addfile(_ot_ti, io.BytesIO(_ot_b))
        _ot_tar = gzip.compress(_ot_buf.getvalue(), mtime=0)
        _ot_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_ot_tar).hexdigest()
        _ot_asset = {
            'name': _ot_asset_name,
            'browser_download_url': f'https://github.com/OliveTin/OliveTin/releases/download/{_ot_ver}/{_ot_asset_name}',
        }
        if failure not in ('checksum', 'missing-checksum'):
            _ot_asset['digest'] = 'sha256:' + _ot_sha
        _ot_payload = json.dumps({
            'tag_name': _ot_ver,
            'draft': False,
            'prerelease': False,
            'assets': [
                _ot_asset,
                {'name': 'checksums.txt', 'browser_download_url': f'https://github.com/OliveTin/OliveTin/releases/download/{_ot_ver}/checksums.txt'},
            ],
        })
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(_ot_payload)
        else:
            print(_ot_payload)
    elif app == 'olivetin' and url.startswith('https://github.com/OliveTin/OliveTin/releases/download/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _ot_bare = url.split('?', 1)[0]
        _ot_m = re.search(r'/releases/download/([^/]+)/([^/]+)$', _ot_bare)
        if not _ot_m:
            sys.exit(22)
        _ot_ver, _ot_fname = _ot_m.group(1), _ot_m.group(2)
        _ot_arch_root = _ot_fname[:-len('.tar.gz')] if _ot_fname.endswith('.tar.gz') else 'OliveTin-linux-amd64'
        _ot_buf = io.BytesIO()
        with tarfile.open(fileobj=_ot_buf, mode='w') as _ot_tf:
            for _ot_d in (_ot_arch_root, _ot_arch_root + '/webui'):
                _ot_ti = tarfile.TarInfo(_ot_d)
                _ot_ti.type, _ot_ti.mode, _ot_ti.mtime = tarfile.DIRTYPE, 0o755, 0
                _ot_tf.addfile(_ot_ti)
            for _ot_n, _ot_b, _ot_m in (
                ('OliveTin', f'#!/bin/sh\necho OliveTin {_ot_ver}\n'.encode('utf-8'), 0o755),
                ('webui/index.html', f'<!doctype html><title>OliveTin {_ot_ver}</title>\n'.encode('utf-8'), 0o644),
                ('LICENSE', b'AGPL-3.0\n', 0o644),
                ('README.md', b'# OliveTin\n', 0o644),
            ):
                _ot_ti = tarfile.TarInfo(_ot_arch_root + '/' + _ot_n)
                _ot_ti.size, _ot_ti.mode, _ot_ti.mtime = len(_ot_b), _ot_m, 0
                _ot_tf.addfile(_ot_ti, io.BytesIO(_ot_b))
        _ot_tar = gzip.compress(_ot_buf.getvalue(), mtime=0)
        if _ot_fname == 'checksums.txt':
            if failure in ('checksum', 'missing-checksum'):
                sys.exit(22)
            _ot_sha = '0' * 64 if failure == 'corrupt-checksum' else hashlib.sha256(_ot_tar).hexdigest()
            _ot_manifest = f'{_ot_sha}  {_ot_arch_root}.tar.gz\n'
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_text(_ot_manifest)
            else:
                sys.stdout.write(_ot_manifest)
        elif _ot_fname.endswith('.tar.gz'):
            _ot_out = b'corrupt release' if failure == 'archive' else _ot_tar
            if target and target != '/dev/null':
                _ot_dst = pathlib.Path(target)
                _ot_dst.parent.mkdir(parents=True, exist_ok=True)
                _ot_dst.write_bytes(_ot_out)
            else:
                sys.stdout.buffer.write(_ot_out)
        else:
            sys.exit(22)
    elif app == 'olivetin' and ('://127.0.0.1' in url or '://[::1]' in url):
        _ot_wo = ''
        for _ot_i, _ot_a in enumerate(arguments):
            if _ot_a in ('-w', '--write-out') and _ot_i + 1 < len(arguments):
                _ot_wo = arguments[_ot_i + 1]
        if failure == 'readiness' or not (root / 'active-af-olivetin.service').exists():
            sys.exit(22)
        _ot_hp = url.split('://', 1)[1]
        _ot_path = ('/' + _ot_hp.split('/', 1)[1]).split('?', 1)[0] if '/' in _ot_hp else '/'
        if _ot_path != '/readyz':
            sys.exit(22)
        _ot_body = 'OK. Single HTTP Frontend is ready.\n'
        if target != '/dev/null':
            if target:
                _ot_dst = pathlib.Path(target)
                _ot_dst.parent.mkdir(parents=True, exist_ok=True)
                _ot_dst.write_text(_ot_body)
            else:
                sys.stdout.write(_ot_body)
        if _ot_wo:
            sys.stdout.write(_ot_wo.replace('\\n', '\n').replace('%{http_code}', '200'))
        sys.exit(0)
    elif app == 'kapowarr':
        def _kp_release_zip_bytes(_ver):
            import io, zipfile
            _db_py = (
                'import os, sqlite3\n'
                'from flask import g\n'
                'class DBConnection:\n'
                '    default_file = ""\n'
                '    _inst = None\n'
                '    def __new__(cls):\n'
                '        if cls._inst is None or cls._inst._closed:\n'
                '            cls._inst = super().__new__(cls)\n'
                '            cls._inst._conn = sqlite3.connect(cls.default_file)\n'
                '            cls._inst._closed = False\n'
                '        return cls._inst\n'
                '    def cursor(self): return self._conn.cursor()\n'
                '    def commit(self): self._conn.commit()\n'
                '    def merge_wal_files(self): self._conn.execute("PRAGMA wal_checkpoint(TRUNCATE);")\n'
                '    def close(self):\n'
                '        if not self._closed:\n'
                '            self._conn.commit()\n'
                '            self._conn.close()\n'
                '            self._closed = True\n'
                'def set_db_location(db_folder):\n'
                '    os.makedirs(db_folder, exist_ok=True)\n'
                '    DBConnection.default_file = os.path.join(db_folder, "Kapowarr.db")\n'
                '    if DBConnection._inst is not None:\n'
                '        DBConnection._inst.close()\n'
                '        DBConnection._inst = None\n'
                'def get_db(): return DBConnection().cursor()\n'
                'def commit(): DBConnection().commit()\n'
                'def close_db(e=None):\n'
                '    if DBConnection._inst is not None:\n'
                '        DBConnection._inst.close()\n'
                '        DBConnection._inst = None\n'
                'def setup_db():\n'
                '    from backend.internals.settings import Settings\n'
                '    c = get_db()\n'
                '    c.execute("PRAGMA journal_mode = wal;")\n'
                '    c.execute("CREATE TABLE IF NOT EXISTS config (key VARCHAR(100) PRIMARY KEY, value BLOB);")\n'
                '    commit()\n'
                '    s = Settings()\n'
                '    if not s.get_settings().api_key:\n'
                '        s.generate_api_key()\n'
            )
            _settings_py = (
                'import base64, hashlib, os\n'
                'from dataclasses import dataclass\n'
                'from secrets import token_bytes\n'
                'from backend.internals.db import commit, get_db\n'
                'def hash_credential(salt, credential):\n'
                '    if isinstance(salt, str): salt = salt.encode("utf-8")\n'
                '    return base64.urlsafe_b64encode(hashlib.pbkdf2_hmac("sha256", credential.encode("utf-8"), salt, 100_000)).decode("ascii")\n'
                '@dataclass(frozen=True)\n'
                'class SettingsValues:\n'
                '    auth_username: str = ""\n'
                '    auth_password: str = ""\n'
                '    api_key: str = ""\n'
                '    host: str = "0.0.0.0"\n'
                '    port: int = 5656\n'
                '    url_base: str = ""\n'
                '    auth_salt: bytes = b""\n'
                'class Settings:\n'
                '    def __init__(self):\n'
                '        defaults = {"auth_username": "", "auth_password": "", "api_key": "", "host": "0.0.0.0", "port": 5656, "url_base": "", "auth_salt": token_bytes(32)}\n'
                '        get_db().executemany("INSERT OR IGNORE INTO config(key, value) VALUES (?, ?);", defaults.items())\n'
                '        commit()\n'
                '        self._cache = None\n'
                '    def clear_cache(self): self._cache = None\n'
                '    def get_settings(self):\n'
                '        if self._cache is not None: return self._cache\n'
                '        rows = dict(get_db().execute("SELECT key, value FROM config;").fetchall())\n'
                '        self._cache = SettingsValues(**{f: rows[f] for f in SettingsValues.__dataclass_fields__ if f in rows})\n'
                '        return self._cache\n'
                '    @property\n'
                '    def sv(self): return self.get_settings()\n'
                '    def update(self, data, from_public=False):\n'
                '        formatted = {}\n'
                '        for k, v in data.items():\n'
                '            if k in ("auth_username", "auth_password"):\n'
                '                formatted[k] = hash_credential(self.sv.auth_salt, v) if v else ""\n'
                '            elif k == "url_base":\n'
                '                formatted[k] = ("/" + v.lstrip("/")).rstrip("/") if v else ""\n'
                '            else:\n'
                '                formatted[k] = v\n'
                '        get_db().executemany("UPDATE config SET value = ? WHERE key = ?;", ((v, k) for k, v in formatted.items()))\n'
                '        self.clear_cache()\n'
                '    def generate_api_key(self):\n'
                '        self.update({"api_key": os.urandom(16).hex()}, from_public=False)\n'
                '        self.clear_cache()\n'
            )
            _buf = io.BytesIO()
            with zipfile.ZipFile(_buf, 'w', compression=zipfile.ZIP_STORED) as _zf:
                for _zn, _zb in (
                    ('Kapowarr.py', f'#!/usr/bin/env python3\n# Kapowarr {_ver}\n'),
                    ('pyproject.toml', f'[project]\nname = "Kapowarr"\nversion = "{_ver}"\n'),
                    ('requirements.txt', 'flask ~= 3.0\nwaitress ~= 3.0\ncryptography >= 46.0.5\n'),
                    ('backend/__init__.py', ''),
                    ('backend/internals/__init__.py', ''),
                    ('backend/internals/db.py', _db_py),
                    ('backend/internals/settings.py', _settings_py),
                    ('backend/lib/rar_linux_64', b'\x7fELFfixture-rar\n'),
                ):
                    _zi = zipfile.ZipInfo(_zn, date_time=(2026, 1, 1, 0, 0, 0))
                    _zf.writestr(_zi, _zb)
            return _buf.getvalue()
        _kp_bare = url.split('?', 1)[0]
        if url.startswith('https://api.github.com/repos/Casvt/Kapowarr/releases/'):
            if failure == 'download':
                sys.exit(22)
            _kp_tag = _kp_bare.split('/releases/tags/', 1)[1] if '/releases/tags/' in _kp_bare else f'V{version}'
            _kp_ver = _kp_tag.lstrip('vV')
            _kp_zip = _kp_release_zip_bytes(_kp_ver)
            _kp_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_kp_zip).hexdigest()
            _kp_asset = {
                'name': 'Kapowarr-release.zip',
                'browser_download_url': f'https://github.com/Casvt/Kapowarr/releases/download/{_kp_tag}/Kapowarr-release.zip',
            }
            if failure not in ('checksum', 'missing-checksum'):
                _kp_asset['digest'] = 'sha256:' + _kp_sha
            _kp_payload = json.dumps({'tag_name': _kp_tag, 'draft': False, 'prerelease': False, 'assets': [_kp_asset]})
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_text(_kp_payload)
            else:
                print(_kp_payload)
        elif url.startswith('https://github.com/Casvt/Kapowarr/releases/download/'):
            if failure == 'download':
                sys.exit(22)
            _kp_m = re.search(r'/releases/download/([^/]+)/', _kp_bare)
            _kp_tag = _kp_m.group(1) if _kp_m else f'V{version}'
            _kp_ver = _kp_tag.lstrip('vV')
            if not _kp_bare.endswith('/Kapowarr-release.zip'):
                sys.exit(22)
            _kp_out = b'corrupt release' if failure == 'archive' else _kp_release_zip_bytes(_kp_ver)
            if target and target != '/dev/null':
                publish(target, _kp_out, url)
            else:
                sys.stdout.buffer.write(_kp_out)
        elif url.startswith('https://pypi.org/pypi/') and _kp_bare.endswith('/json'):
            if failure == 'download':
                sys.exit(22)
            _kp_rel = _kp_bare[len('https://pypi.org/pypi/'):-len('/json')].split('/')
            _kp_catalog = {
                ('flask', '3.0.3'): ('flask-3.0.3-py3-none-any.whl', '1' * 64),
                ('waitress', '3.0.2'): ('waitress-3.0.2-py3-none-any.whl', '2' * 64),
                ('cryptography', '46.0.5'): ('cryptography-46.0.5-cp311-abi3-manylinux_2_28_x86_64.whl', '3' * 64),
            }
            if len(_kp_rel) != 2 or (_kp_rel[0], _kp_rel[1]) not in _kp_catalog:
                sys.exit(22)
            _kp_fn, _kp_sha = _kp_catalog[(_kp_rel[0], _kp_rel[1])]
            if failure in ('corrupt-checksum', 'corrupt-release-digest'):
                _kp_sha = '0' * 64
            _kp_digests = {} if failure in ('checksum', 'missing-checksum') else {'sha256': _kp_sha}
            _kp_payload = json.dumps({
                'info': {'name': _kp_rel[0], 'version': _kp_rel[1]},
                'urls': [{
                    'filename': _kp_fn,
                    'packagetype': 'bdist_wheel',
                    'yanked': False,
                    'url': f'https://files.pythonhosted.org/packages/fixture/{_kp_fn}',
                    'digests': _kp_digests,
                }],
            })
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_text(_kp_payload)
            else:
                sys.stdout.write(_kp_payload)
        elif '://127.0.0.1' in url or '://[::1]' in url:
            import sqlite3
            _kp_wo = ''
            _kp_method = 'GET'
            _kp_data = None
            _kp_fail_http = False
            for _kp_i, _kp_a in enumerate(arguments):
                if _kp_a in ('-w', '--write-out') and _kp_i + 1 < len(arguments):
                    _kp_wo = arguments[_kp_i + 1]
                elif _kp_a in ('-X', '--request') and _kp_i + 1 < len(arguments):
                    _kp_method = arguments[_kp_i + 1].upper()
                elif _kp_a in ('-d', '--data', '--data-binary') and _kp_i + 1 < len(arguments):
                    _kp_data = arguments[_kp_i + 1]
                elif _kp_a == '--fail' or (_kp_a.startswith('-') and not _kp_a.startswith('--') and 'f' in _kp_a[1:]):
                    _kp_fail_http = True
            def _kp_emit(_code, _body):
                if target != '/dev/null':
                    if target:
                        _dst = pathlib.Path(target)
                        _dst.parent.mkdir(parents=True, exist_ok=True)
                        _dst.write_text(_body)
                    else:
                        sys.stdout.write(_body)
                if _kp_wo:
                    sys.stdout.write(_kp_wo.replace('\\n', '\n').replace('%{http_code}', str(_code)))
                if _kp_fail_http and _code >= 400:
                    sys.exit(22)
                sys.exit(0)
            if failure == 'readiness' or not (root / 'active-af-kapowarr.service').exists():
                sys.exit(7)
            _kp_db_path = root / 'var/lib/kapowarr/Kapowarr.db'
            _kp_db_cfg = {}
            if _kp_db_path.is_file():
                _kp_conn = sqlite3.connect(str(_kp_db_path))
                try:
                    _kp_db_cfg = dict(_kp_conn.execute('SELECT key, value FROM config').fetchall())
                except sqlite3.Error:
                    _kp_db_cfg = {}
                finally:
                    _kp_conn.close()
            _kp_host_and_path = url.split('://', 1)[1]
            _kp_path = ('/' + _kp_host_and_path.split('/', 1)[1]).split('?', 1)[0] if '/' in _kp_host_and_path else '/'
            _kp_url_base = _kp_db_cfg.get('url_base') or ''
            if isinstance(_kp_url_base, bytes):
                _kp_url_base = _kp_url_base.decode('utf-8', errors='ignore')
            if _kp_path == f'{_kp_url_base}/api/public':
                _kp_has_u = bool(_kp_db_cfg.get('auth_username'))
                _kp_has_p = bool(_kp_db_cfg.get('auth_password'))
                _kp_am = 2 if (_kp_has_u and _kp_has_p) else (1 if _kp_has_p else 0)
                _kp_emit(200, json.dumps({'error': None, 'result': {'authentication_method': _kp_am}}))
            elif _kp_path == f'{_kp_url_base}/api/auth' and _kp_method == 'POST':
                _kp_req = {}
                if _kp_data and _kp_data.startswith('@'):
                    _kp_req = json.loads(pathlib.Path(_kp_data[1:]).read_text(encoding='utf-8'))
                elif _kp_data:
                    _kp_req = json.loads(_kp_data)
                _kp_salt = _kp_db_cfg.get('auth_salt') or b''
                if isinstance(_kp_salt, str):
                    _kp_salt = _kp_salt.encode('utf-8')
                _kp_uh = _kp_db_cfg.get('auth_username') or ''
                _kp_ph = _kp_db_cfg.get('auth_password') or ''
                _kp_gu = _kp_req.get('username') or ''
                _kp_gp = _kp_req.get('password') or ''
                def _kp_hash(_v):
                    return base64.urlsafe_b64encode(hashlib.pbkdf2_hmac('sha256', _v.encode('utf-8'), _kp_salt, 100_000)).decode('ascii')
                _kp_ok = True
                if _kp_ph:
                    if _kp_uh:
                        _kp_ok = _kp_ok and (_kp_hash(_kp_gu) == _kp_uh)
                    _kp_ok = _kp_ok and (_kp_hash(_kp_gp) == _kp_ph)
                if not _kp_ok:
                    _kp_emit(401, json.dumps({'error': 'PasswordInvalid', 'result': {}}))
                _kp_emit(200, json.dumps({'error': None, 'result': {'api_key': _kp_db_cfg.get('api_key') or ''}}))
            else:
                sys.exit(22)
        else:
            sys.exit(22)
    elif app == 'homebox' and '--unix-socket' in arguments:
        _hb_curl = next((p for p in ('/usr/bin/curl', '/bin/curl') if os.path.isfile(p) and os.access(p, os.X_OK)), '/usr/bin/curl')
        os.execv(_hb_curl, [_hb_curl, *arguments])
    elif app == 'homebox' and url.startswith('https://api.github.com/repos/sysadminsmedia/homebox/releases/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _hb_bare = url.split('?', 1)[0]
        _hb_tag = _hb_bare.split('/releases/tags/', 1)[1] if '/releases/tags/' in _hb_bare else f'v{version}'
        _hb_bin_bytes = (root / 'host-command').read_bytes()
        _hb_buf = io.BytesIO()
        with tarfile.open(fileobj=_hb_buf, mode='w') as _hb_tf:
            _hb_ti = tarfile.TarInfo('homebox')
            _hb_ti.size, _hb_ti.mode, _hb_ti.mtime = len(_hb_bin_bytes), 0o755, 0
            _hb_tf.addfile(_hb_ti, io.BytesIO(_hb_bin_bytes))
        _hb_tar = gzip.compress(_hb_buf.getvalue(), mtime=0)
        _hb_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_hb_tar).hexdigest()
        _hb_assets = []
        for _hb_arch in ('x86_64', 'arm64', 'riscv64'):
            _hb_name = f'homebox_Linux_{_hb_arch}.tar.gz'
            _hb_asset = {
                'name': _hb_name,
                'browser_download_url': f'https://github.com/sysadminsmedia/homebox/releases/download/{_hb_tag}/{_hb_name}',
            }
            if failure not in ('checksum', 'missing-checksum'):
                _hb_asset['digest'] = 'sha256:' + _hb_sha
            _hb_assets.append(_hb_asset)
        _hb_assets.append({
            'name': 'checksums.txt',
            'browser_download_url': f'https://github.com/sysadminsmedia/homebox/releases/download/{_hb_tag}/checksums.txt',
        })
        _hb_payload = json.dumps({
            'tag_name': _hb_tag,
            'draft': False,
            'prerelease': False,
            'assets': _hb_assets,
        })
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(_hb_payload)
        else:
            print(_hb_payload)
    elif app == 'homebox' and url.startswith('https://github.com/sysadminsmedia/homebox/releases/download/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _hb_bare = url.split('?', 1)[0]
        _hb_m = re.search(r'/releases/download/([^/]+)/([^/]+)$', _hb_bare)
        if not _hb_m:
            sys.exit(22)
        _hb_fname = _hb_m.group(2)
        _hb_bin_bytes = (root / 'host-command').read_bytes()
        _hb_buf = io.BytesIO()
        with tarfile.open(fileobj=_hb_buf, mode='w') as _hb_tf:
            _hb_ti = tarfile.TarInfo('homebox')
            _hb_ti.size, _hb_ti.mode, _hb_ti.mtime = len(_hb_bin_bytes), 0o755, 0
            _hb_tf.addfile(_hb_ti, io.BytesIO(_hb_bin_bytes))
        _hb_tar = gzip.compress(_hb_buf.getvalue(), mtime=0)
        if _hb_fname == 'checksums.txt':
            if failure in ('checksum', 'missing-checksum'):
                sys.exit(22)
            _hb_sha = '0' * 64 if failure == 'corrupt-checksum' else hashlib.sha256(_hb_tar).hexdigest()
            _hb_manifest = ''.join(f'{_hb_sha}  homebox_Linux_{_a}.tar.gz\n' for _a in ('x86_64', 'arm64', 'riscv64'))
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_text(_hb_manifest)
            else:
                sys.stdout.write(_hb_manifest)
        elif _hb_fname.endswith('.tar.gz'):
            _hb_out = b'corrupt release' if failure == 'archive' else _hb_tar
            if target and target != '/dev/null':
                _hb_dst = pathlib.Path(target)
                _hb_dst.parent.mkdir(parents=True, exist_ok=True)
                _hb_dst.write_bytes(_hb_out)
            else:
                sys.stdout.buffer.write(_hb_out)
        else:
            sys.exit(22)
    elif app == 'homebox' and ('://127.0.0.1' in url or '://[::1]' in url):
        _hb_wo = ''
        for _hb_i, _hb_a in enumerate(arguments):
            if _hb_a in ('-w', '--write-out') and _hb_i + 1 < len(arguments):
                _hb_wo = arguments[_hb_i + 1]
        if failure == 'readiness' or not (root / 'active-af-homebox.service').exists():
            sys.exit(22)
        _hb_hp = url.split('://', 1)[1]
        _hb_path = ('/' + _hb_hp.split('/', 1)[1]).split('?', 1)[0] if '/' in _hb_hp else '/'
        if _hb_path != '/api/v1/status':
            sys.exit(22)
        _hb_allow_reg = True
        _hb_env_file = root / 'etc/homebox/homebox.env'
        if _hb_env_file.is_file():
            for _hb_line in _hb_env_file.read_text(errors='replace').splitlines():
                _hb_s = _hb_line.strip()
                if _hb_s.startswith('HBOX_OPTIONS_ALLOW_REGISTRATION='):
                    _hb_rv = _hb_s.split('=', 1)[1].strip().strip('"\'')
                    if _hb_rv in ('0', 'f', 'F', 'FALSE', 'false', 'False'):
                        _hb_allow_reg = False
                    elif _hb_rv in ('1', 't', 'T', 'TRUE', 'true', 'True'):
                        _hb_allow_reg = True
        _hb_body = json.dumps({
            'health': True,
            'title': 'Homebox',
            'allowRegistration': _hb_allow_reg,
            'build': {'version': f'v{version}'},
        })
        if target != '/dev/null':
            if target:
                _hb_dst = pathlib.Path(target)
                _hb_dst.parent.mkdir(parents=True, exist_ok=True)
                _hb_dst.write_text(_hb_body)
            else:
                sys.stdout.write(_hb_body)
        if _hb_wo:
            sys.stdout.write(_hb_wo.replace('\\n', '\n').replace('%{http_code}', '200'))
        sys.exit(0)
    elif app == 'actualbudget' and url.split('?', 1)[0] == 'https://registry.npmjs.org/@actual-app/sync-server':
        if failure == 'download':
            sys.exit(22)
        _ab_times = {version: '2026-12-01T17:00:33.944Z', '26.12.0': '2026-12-01T17:00:33.944Z'}
        _ab_last = root / 'actualbudget-last-ver'
        if _ab_last.is_file():
            _ab_lv = _ab_last.read_text().strip()
            if _ab_lv:
                _ab_times[_ab_lv] = '2026-12-01T17:00:33.944Z'
        _ab_pack = json.dumps({'name': '@actual-app/sync-server', 'time': _ab_times})
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(_ab_pack)
        else:
            print(_ab_pack)
    elif app == 'actualbudget' and url.startswith('https://registry.npmjs.org/@actual-app/sync-server/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _ab_bare = url.split('?', 1)[0]
        def _ab_build_tgz(_v):
            _buf = io.BytesIO()
            with tarfile.open(fileobj=_buf, mode='w') as _tf:
                for _d in ('package', 'package/build', 'package/build/bin'):
                    _ti = tarfile.TarInfo(_d)
                    _ti.type, _ti.mode, _ti.mtime = tarfile.DIRTYPE, 0o755, 0
                    _tf.addfile(_ti)
                for _n, _b, _m in (
                    ('package/package.json', (json.dumps({'name': '@actual-app/sync-server', 'version': _v}) + '\n').encode('utf-8'), 0o644),
                    ('package/build/bin/actual-server.js', b"#!/usr/bin/env node\nconsole.log('actual');\n", 0o755),
                    ('package/build/app.js', b'export {};\n', 0o644),
                ):
                    _ti = tarfile.TarInfo(_n)
                    _ti.size, _ti.mode, _ti.mtime = len(_b), _m, 0
                    _tf.addfile(_ti, io.BytesIO(_b))
            return gzip.compress(_buf.getvalue(), mtime=0)
        if _ab_bare.startswith('https://registry.npmjs.org/@actual-app/sync-server/-/sync-server-') and _ab_bare.endswith('.tgz'):
            _ab_ver = _ab_bare[len('https://registry.npmjs.org/@actual-app/sync-server/-/sync-server-'):-len('.tgz')]
            _ab_out = b'corrupt release' if failure == 'archive' else _ab_build_tgz(_ab_ver)
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_bytes(_ab_out)
            else:
                sys.stdout.buffer.write(_ab_out)
        else:
            _ab_req = _ab_bare.rsplit('/', 1)[-1]
            _ab_ver = version if _ab_req == 'latest' else _ab_req
            (root / 'actualbudget-last-ver').write_text(_ab_ver + '\n')
            _ab_tgz = _ab_build_tgz(_ab_ver)
            _ab_dist = {'tarball': f'https://registry.npmjs.org/@actual-app/sync-server/-/sync-server-{_ab_ver}.tgz'}
            if failure in ('corrupt-checksum', 'corrupt-release-digest'):
                _ab_dist['integrity'] = 'sha512-' + ('A' * 86) + '=='
            elif failure not in ('checksum', 'missing-checksum'):
                _ab_dist['integrity'] = 'sha512-' + base64.b64encode(hashlib.sha512(_ab_tgz).digest()).decode('ascii')
            _ab_meta = json.dumps({
                'name': '@actual-app/sync-server',
                'version': _ab_ver,
                'engines': {'node': '>=22.19.0'},
                'dist': _ab_dist,
            })
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_text(_ab_meta)
            else:
                print(_ab_meta)
    elif app == 'actualbudget' and ('://127.0.0.1' in url or '://[::1]' in url):
        _ab_wo = ''
        _ab_fail_http = False
        for _ab_i, _ab_a in enumerate(arguments):
            if _ab_a in ('-w', '--write-out') and _ab_i + 1 < len(arguments):
                _ab_wo = arguments[_ab_i + 1]
            elif _ab_a == '--fail' or (_ab_a.startswith('-') and not _ab_a.startswith('--') and 'f' in _ab_a[1:]):
                _ab_fail_http = True
        def _ab_emit(_code, _body):
            if target != '/dev/null':
                if target:
                    _dst = pathlib.Path(target)
                    _dst.parent.mkdir(parents=True, exist_ok=True)
                    _dst.write_text(_body)
                else:
                    sys.stdout.write(_body)
            if _ab_wo:
                sys.stdout.write(_ab_wo.replace('\\n', '\n').replace('%{http_code}', str(_code)))
            if _ab_fail_http and _code >= 400:
                sys.exit(22)
            sys.exit(0)
        if not (root / 'active-af-actualbudget.service').exists():
            sys.exit(22)
        _ab_hp = url.split('://', 1)[1]
        _ab_path = ('/' + _ab_hp.split('/', 1)[1]).split('?', 1)[0] if '/' in _ab_hp else '/'
        _ab_state_path = root / 'actualbudget-auth-state.json'
        _ab_db_path = root / 'var/lib/actualbudget/server-files/account.sqlite'
        _ab_state = json.loads(_ab_state_path.read_text()) if _ab_state_path.exists() else {}
        _ab_bootstrapped = bool(_ab_state.get('bootstrapped', False)) and _ab_db_path.is_file()
        if _ab_path == '/health':
            if failure == 'readiness':
                sys.exit(22)
            _ab_emit(200, json.dumps({'status': 'UP'}))
        elif _ab_path == '/account/needs-bootstrap':
            _ab_emit(200, json.dumps({'status': 'ok', 'data': {'bootstrapped': _ab_bootstrapped}}))
        elif _ab_path == '/account/bootstrap':
            _ab_body = json.loads(sys.stdin.read() or '{}')
            _ab_pw = _ab_body.get('password', '')
            if not _ab_pw or _ab_bootstrapped:
                _ab_emit(400, json.dumps({'status': 'error', 'reason': 'already-bootstrapped' if _ab_bootstrapped else 'invalid-password'}))
            _ab_db_path.parent.mkdir(parents=True, exist_ok=True)
            _ab_db_path.write_bytes(b'fixture-actualbudget-account-sqlite\n')
            _ab_state = {'bootstrapped': True, 'pw_sha256': hashlib.sha256(_ab_pw.encode('utf-8')).hexdigest(), 'token': 'fixture-actual-token'}
            _ab_state_path.write_text(json.dumps(_ab_state))
            _ab_emit(200, json.dumps({'status': 'ok', 'data': {'token': 'fixture-actual-token'}}))
        elif _ab_path == '/account/login':
            _ab_body = json.loads(sys.stdin.read() or '{}')
            _ab_pw = _ab_body.get('password', '')
            if _ab_body.get('loginMethod') != 'password' or not _ab_bootstrapped or hashlib.sha256(_ab_pw.encode('utf-8')).hexdigest() != _ab_state.get('pw_sha256'):
                _ab_emit(401, json.dumps({'status': 'error', 'reason': 'invalid-password'}))
            _ab_emit(200, json.dumps({'status': 'ok', 'data': {'token': _ab_state.get('token', 'fixture-actual-token')}}))
        elif _ab_path == '/account/change-password':
            _ab_body = json.loads(sys.stdin.read() or '{}')
            if 'x-actual-token:' not in curl_config_text.lower() or not _ab_body.get('password'):
                _ab_emit(401, json.dumps({'status': 'error', 'reason': 'unauthorized'}))
            _ab_state['pw_sha256'] = hashlib.sha256(_ab_body['password'].encode('utf-8')).hexdigest()
            _ab_state_path.write_text(json.dumps(_ab_state))
            _ab_emit(200, json.dumps({'status': 'ok', 'data': {}}))
        else:
            sys.exit(22)
    elif app == 'glance' and url.startswith('https://api.github.com/repos/glanceapp/glance/releases/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _gl_bare = url.split('?', 1)[0]
        _gl_tag = _gl_bare.split('/releases/tags/', 1)[1] if '/releases/tags/' in _gl_bare else f'v{version}'
        _gl_bin_bytes = (root / 'host-command').read_bytes()
        _gl_buf = io.BytesIO()
        with tarfile.open(fileobj=_gl_buf, mode='w') as _gl_tf:
            _gl_ti = tarfile.TarInfo('glance')
            _gl_ti.size, _gl_ti.mode, _gl_ti.mtime = len(_gl_bin_bytes), 0o755, 0
            _gl_tf.addfile(_gl_ti, io.BytesIO(_gl_bin_bytes))
        _gl_tar = gzip.compress(_gl_buf.getvalue(), mtime=0)
        _gl_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_gl_tar).hexdigest()
        _gl_assets = []
        for _gl_arch in ('linux-amd64', 'linux-arm64', 'linux-armv7', 'linux-386'):
            _gl_name = f'glance-{_gl_arch}.tar.gz'
            _gl_asset = {
                'name': _gl_name,
                'browser_download_url': f'https://github.com/glanceapp/glance/releases/download/{_gl_tag}/{_gl_name}',
            }
            if failure not in ('checksum', 'missing-checksum'):
                _gl_asset['digest'] = 'sha256:' + _gl_sha
            _gl_assets.append(_gl_asset)
        _gl_payload = json.dumps({
            'tag_name': _gl_tag,
            'draft': False,
            'prerelease': False,
            'assets': _gl_assets,
        })
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(_gl_payload)
        else:
            print(_gl_payload)
    elif app == 'glance' and url.startswith('https://github.com/glanceapp/glance/releases/download/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _gl_bare = url.split('?', 1)[0]
        _gl_m = re.search(r'/releases/download/([^/]+)/([^/]+)$', _gl_bare)
        if not _gl_m or not _gl_m.group(2).endswith('.tar.gz'):
            sys.exit(22)
        _gl_bin_bytes = (root / 'host-command').read_bytes()
        _gl_buf = io.BytesIO()
        with tarfile.open(fileobj=_gl_buf, mode='w') as _gl_tf:
            _gl_ti = tarfile.TarInfo('glance')
            _gl_ti.size, _gl_ti.mode, _gl_ti.mtime = len(_gl_bin_bytes), 0o755, 0
            _gl_tf.addfile(_gl_ti, io.BytesIO(_gl_bin_bytes))
        _gl_tar = gzip.compress(_gl_buf.getvalue(), mtime=0)
        _gl_out = b'corrupt release' if failure == 'archive' else _gl_tar
        if target and target != '/dev/null':
            _gl_dst = pathlib.Path(target)
            _gl_dst.parent.mkdir(parents=True, exist_ok=True)
            _gl_dst.write_bytes(_gl_out)
        else:
            sys.stdout.buffer.write(_gl_out)
    elif app == 'glance' and ('://127.0.0.1' in url or '://[::1]' in url):
        _gl_wo = ''
        for _gl_i, _gl_a in enumerate(arguments):
            if _gl_a in ('-w', '--write-out') and _gl_i + 1 < len(arguments):
                _gl_wo = arguments[_gl_i + 1]
        if failure == 'readiness' or not (root / 'active-af-glance.service').exists():
            sys.exit(22)
        _gl_hp = url.split('://', 1)[1]
        _gl_path = ('/' + _gl_hp.split('/', 1)[1]).split('?', 1)[0] if '/' in _gl_hp else '/'
        if _gl_path != '/api/healthz':
            sys.exit(22)
        _gl_body = ''
        if target != '/dev/null':
            if target:
                _gl_dst = pathlib.Path(target)
                _gl_dst.parent.mkdir(parents=True, exist_ok=True)
                _gl_dst.write_text(_gl_body)
            else:
                sys.stdout.write(_gl_body)
        if _gl_wo:
            sys.stdout.write(_gl_wo.replace('\\n', '\n').replace('%{http_code}', '200'))
        sys.exit(0)
    elif app == 'collabora' and 'collaboraonline-release-keyring.gpg' in url:
        if failure == 'download':
            sys.exit(22)
        _cb_key_bytes = b'corrupt-collabora-keyring' if failure in ('corrupt-checksum', 'archive') else (root / 'fixture-keyring.gpg').read_bytes()
        if target and target != '/dev/null':
            _cb_dst = pathlib.Path(target)
            _cb_dst.parent.mkdir(parents=True, exist_ok=True)
            _cb_dst.write_bytes(_cb_key_bytes)
        elif target != '/dev/null':
            sys.stdout.buffer.write(_cb_key_bytes)
        sys.exit(0)
    elif app == 'collabora' and ('://127.0.0.1' in url or '://[::1]' in url):
        _cb_wo = ''
        for _cb_i, _cb_a in enumerate(arguments):
            if _cb_a in ('-w', '--write-out') and _cb_i + 1 < len(arguments):
                _cb_wo = arguments[_cb_i + 1]
        _cb_port = '9980'
        _cb_dropin = root / 'etc/systemd/system/coolwsd.service.d/20-aetherflow-port.conf'
        if _cb_dropin.is_file() and not _cb_dropin.is_symlink():
            for _cb_line in _cb_dropin.read_text(encoding='utf-8', errors='replace').splitlines():
                _cb_m = re.search(r'^\s*ExecStart=.*--port(?:=|\s+)([0-9]+)(?:\s|$)', _cb_line)
                if _cb_m:
                    _cb_port = _cb_m.group(1)
        _cb_bare = url.split('?', 1)[0]
        if failure == 'readiness' or not (root / 'active-coolwsd.service').exists() or _cb_bare != f'http://127.0.0.1:{_cb_port}/hosting/discovery':
            if _cb_wo:
                sys.stdout.write(_cb_wo.replace('\\n', '\n').replace('%{http_code}', '000'))
            sys.exit(7)
        _cb_xml = (root / 'fixture-discovery.xml').read_text(encoding='utf-8')
        if target and target != '/dev/null':
            _cb_dst = pathlib.Path(target)
            _cb_dst.parent.mkdir(parents=True, exist_ok=True)
            _cb_dst.write_text(_cb_xml, encoding='utf-8')
        elif target != '/dev/null':
            sys.stdout.write(_cb_xml)
        if _cb_wo:
            sys.stdout.write(_cb_wo.replace('\\n', '\n').replace('%{http_code}', '200'))
        sys.exit(0)
    elif app == 'opengist' and url.startswith('https://api.github.com/repos/thomiceli/opengist/releases/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _og_bare = url.split('?', 1)[0]
        _og_tag = _og_bare.split('/releases/tags/', 1)[1] if '/releases/tags/' in _og_bare else f'v{version}'
        _og_ver = _og_tag.lstrip('vV')
        _og_bin_bytes = (root / 'host-command').read_bytes()
        _og_buf = io.BytesIO()
        with tarfile.open(fileobj=_og_buf, mode='w') as _og_tf:
            _og_di = tarfile.TarInfo('opengist')
            _og_di.type, _og_di.mode, _og_di.mtime = tarfile.DIRTYPE, 0o755, 0
            _og_tf.addfile(_og_di)
            for _og_n, _og_b, _og_m in (
                ('opengist/opengist', _og_bin_bytes, 0o755),
                ('opengist/config.yml', b'# upstream sample config.yml\nhttp.port: 6157\n', 0o644),
                ('opengist/LICENSE', b'AGPL-3.0\n', 0o644),
                ('opengist/README.md', f'# Opengist {_og_ver}\n'.encode('utf-8'), 0o644),
            ):
                _og_ti = tarfile.TarInfo(_og_n)
                _og_ti.size, _og_ti.mode, _og_ti.mtime = len(_og_b), _og_m, 0
                _og_tf.addfile(_og_ti, io.BytesIO(_og_b))
        _og_tar = gzip.compress(_og_buf.getvalue(), mtime=0)
        _og_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_og_tar).hexdigest()
        _og_assets = []
        for _og_arch in ('linux-amd64', 'linux-arm64', 'linux-armv6', 'linux-armv7', 'linux-386'):
            _og_name = f'opengist{_og_ver}-{_og_arch}.tar.gz'
            _og_asset = {
                'name': _og_name,
                'browser_download_url': f'https://github.com/thomiceli/opengist/releases/download/{_og_tag}/{_og_name}',
            }
            if failure not in ('checksum', 'missing-checksum'):
                _og_asset['digest'] = 'sha256:' + _og_sha
            _og_assets.append(_og_asset)
        _og_assets.append({
            'name': 'checksums.txt',
            'browser_download_url': f'https://github.com/thomiceli/opengist/releases/download/{_og_tag}/checksums.txt',
        })
        _og_payload = json.dumps({
            'tag_name': _og_tag,
            'draft': False,
            'prerelease': False,
            'assets': _og_assets,
        })
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(_og_payload)
        else:
            print(_og_payload)
    elif app == 'opengist' and url.startswith('https://github.com/thomiceli/opengist/releases/download/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _og_bare = url.split('?', 1)[0]
        _og_m = re.search(r'/releases/download/([^/]+)/([^/]+)$', _og_bare)
        if not _og_m:
            sys.exit(22)
        _og_tag, _og_fname = _og_m.group(1), _og_m.group(2)
        _og_ver = _og_tag.lstrip('vV')
        _og_bin_bytes = (root / 'host-command').read_bytes()
        _og_buf = io.BytesIO()
        with tarfile.open(fileobj=_og_buf, mode='w') as _og_tf:
            _og_di = tarfile.TarInfo('opengist')
            _og_di.type, _og_di.mode, _og_di.mtime = tarfile.DIRTYPE, 0o755, 0
            _og_tf.addfile(_og_di)
            for _og_n, _og_b, _og_m2 in (
                ('opengist/opengist', _og_bin_bytes, 0o755),
                ('opengist/config.yml', b'# upstream sample config.yml\nhttp.port: 6157\n', 0o644),
                ('opengist/LICENSE', b'AGPL-3.0\n', 0o644),
                ('opengist/README.md', f'# Opengist {_og_ver}\n'.encode('utf-8'), 0o644),
            ):
                _og_ti = tarfile.TarInfo(_og_n)
                _og_ti.size, _og_ti.mode, _og_ti.mtime = len(_og_b), _og_m2, 0
                _og_tf.addfile(_og_ti, io.BytesIO(_og_b))
        _og_tar = gzip.compress(_og_buf.getvalue(), mtime=0)
        if _og_fname == 'checksums.txt':
            if failure in ('checksum', 'missing-checksum'):
                sys.exit(22)
            _og_sha = '0' * 64 if failure == 'corrupt-checksum' else hashlib.sha256(_og_tar).hexdigest()
            _og_manifest = ''.join(f'{_og_sha}  opengist{_og_ver}-{_a}.tar.gz\n' for _a in ('linux-amd64', 'linux-arm64', 'linux-armv6', 'linux-armv7', 'linux-386'))
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_text(_og_manifest)
            else:
                sys.stdout.write(_og_manifest)
        elif _og_fname.endswith('.tar.gz'):
            _og_out = b'corrupt release' if failure == 'archive' else _og_tar
            if target and target != '/dev/null':
                _og_dst = pathlib.Path(target)
                _og_dst.parent.mkdir(parents=True, exist_ok=True)
                _og_dst.write_bytes(_og_out)
            else:
                sys.stdout.buffer.write(_og_out)
        else:
            sys.exit(22)
    elif app == 'opengist' and ('://127.0.0.1' in url or '://[::1]' in url):
        _og_wo = ''
        for _og_i, _og_a in enumerate(arguments):
            if _og_a in ('-w', '--write-out') and _og_i + 1 < len(arguments):
                _og_wo = arguments[_og_i + 1]
        if failure == 'readiness' or not (root / 'active-af-opengist.service').exists():
            sys.exit(22)
        _og_hp = url.split('://', 1)[1]
        _og_path = ('/' + _og_hp.split('/', 1)[1]).split('?', 1)[0] if '/' in _og_hp else '/'
        if _og_path != '/healthcheck':
            sys.exit(22)
        _og_body = '{"opengist":"ok","database":"ok"}'
        if target != '/dev/null':
            if target:
                _og_dst = pathlib.Path(target)
                _og_dst.parent.mkdir(parents=True, exist_ok=True)
                _og_dst.write_text(_og_body)
            else:
                sys.stdout.write(_og_body)
        if _og_wo:
            sys.stdout.write(_og_wo.replace('\\n', '\n').replace('%{http_code}', '200'))
        sys.exit(0)
    elif app == 'houndarr' and url.startswith('https://nodejs.org/dist/latest-v24.x/'):
        if failure == 'download':
            sys.exit(22)
        import io, tarfile
        _hd_bare = url.split('?', 1)[0]
        _hd_node_ver = '24.23.0'
        _hd_node_bin = (root / 'host-command').read_bytes()
        _hd_buf = io.BytesIO()
        with tarfile.open(fileobj=_hd_buf, mode='w:xz') as _hd_tf:
            for _hd_bn in ('node', 'npm'):
                _hd_ti = tarfile.TarInfo(f'node-v{_hd_node_ver}-linux-x64/bin/{_hd_bn}')
                _hd_ti.size, _hd_ti.mode, _hd_ti.mtime = len(_hd_node_bin), 0o755, 0
                _hd_tf.addfile(_hd_ti, io.BytesIO(_hd_node_bin))
        _hd_node_xz = _hd_buf.getvalue()
        if _hd_bare.endswith('/SHASUMS256.txt'):
            if failure in ('checksum', 'missing-checksum'):
                sys.exit(22)
            _hd_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_hd_node_xz).hexdigest()
            _hd_manifest = (
                f'{_hd_sha}  node-v{_hd_node_ver}-linux-x64.tar.xz\n'
                f'{_hd_sha}  node-v{_hd_node_ver}-linux-arm64.tar.xz\n'
            )
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_text(_hd_manifest)
            else:
                sys.stdout.write(_hd_manifest)
        elif _hd_bare.endswith('.tar.xz'):
            _hd_out = b'corrupt release' if failure == 'archive' else _hd_node_xz
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_bytes(_hd_out)
            else:
                sys.stdout.buffer.write(_hd_out)
        else:
            sys.exit(22)
    elif app == 'houndarr' and url.startswith('https://api.github.com/repos/pnpm/pnpm/releases/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _hd_bare = url.split('?', 1)[0]
        _hd_tag = _hd_bare.split('/releases/tags/', 1)[1] if '/releases/tags/' in _hd_bare else 'v10.5.0'
        _hd_pnpm_bin = (root / 'host-command').read_bytes()
        _hd_buf = io.BytesIO()
        with tarfile.open(fileobj=_hd_buf, mode='w') as _hd_tf:
            _hd_ti = tarfile.TarInfo('pnpm')
            _hd_ti.size, _hd_ti.mode, _hd_ti.mtime = len(_hd_pnpm_bin), 0o755, 0
            _hd_tf.addfile(_hd_ti, io.BytesIO(_hd_pnpm_bin))
        _hd_tar = gzip.compress(_hd_buf.getvalue(), mtime=0)
        _hd_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_hd_tar).hexdigest()
        _hd_assets = []
        for _hd_arch in ('x64', 'arm64'):
            _hd_aname = f'pnpm-linux-{_hd_arch}.tar.gz'
            _hd_asset = {
                'name': _hd_aname,
                'browser_download_url': f'https://github.com/pnpm/pnpm/releases/download/{_hd_tag}/{_hd_aname}',
            }
            if failure not in ('checksum', 'missing-checksum'):
                _hd_asset['digest'] = 'sha256:' + _hd_sha
            _hd_assets.append(_hd_asset)
        _hd_payload = json.dumps({'tag_name': _hd_tag, 'draft': False, 'prerelease': False, 'assets': _hd_assets})
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(_hd_payload)
        else:
            print(_hd_payload)
    elif app == 'houndarr' and url.startswith('https://github.com/pnpm/pnpm/releases/download/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _hd_pnpm_bin = (root / 'host-command').read_bytes()
        _hd_buf = io.BytesIO()
        with tarfile.open(fileobj=_hd_buf, mode='w') as _hd_tf:
            _hd_ti = tarfile.TarInfo('pnpm')
            _hd_ti.size, _hd_ti.mode, _hd_ti.mtime = len(_hd_pnpm_bin), 0o755, 0
            _hd_tf.addfile(_hd_ti, io.BytesIO(_hd_pnpm_bin))
        _hd_out = b'corrupt release' if failure == 'archive' else gzip.compress(_hd_buf.getvalue(), mtime=0)
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_bytes(_hd_out)
        else:
            sys.stdout.buffer.write(_hd_out)
    elif app == 'houndarr' and url.startswith('https://api.github.com/repos/astral-sh/python-build-standalone/releases/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _hd_py_bin = (root / 'host-command').read_bytes()
        _hd_buf = io.BytesIO()
        with tarfile.open(fileobj=_hd_buf, mode='w') as _hd_tf:
            _hd_ti = tarfile.TarInfo('python/bin/python3')
            _hd_ti.size, _hd_ti.mode, _hd_ti.mtime = len(_hd_py_bin), 0o755, 0
            _hd_tf.addfile(_hd_ti, io.BytesIO(_hd_py_bin))
        _hd_tar = gzip.compress(_hd_buf.getvalue(), mtime=0)
        _hd_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_hd_tar).hexdigest()
        _hd_assets = []
        for _hd_arch in ('x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu'):
            _hd_aname = f'cpython-3.13.7+20260101-{_hd_arch}-install_only_stripped.tar.gz'
            _hd_asset = {
                'name': _hd_aname,
                'browser_download_url': f'https://github.com/astral-sh/python-build-standalone/releases/download/20260101/{_hd_aname}',
            }
            if failure not in ('checksum', 'missing-checksum'):
                _hd_asset['digest'] = 'sha256:' + _hd_sha
            _hd_assets.append(_hd_asset)
        _hd_payload = json.dumps({'tag_name': '20260101', 'draft': False, 'prerelease': False, 'assets': _hd_assets})
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(_hd_payload)
        else:
            print(_hd_payload)
    elif app == 'houndarr' and url.startswith('https://github.com/astral-sh/python-build-standalone/releases/download/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _hd_py_bin = (root / 'host-command').read_bytes()
        _hd_buf = io.BytesIO()
        with tarfile.open(fileobj=_hd_buf, mode='w') as _hd_tf:
            _hd_ti = tarfile.TarInfo('python/bin/python3')
            _hd_ti.size, _hd_ti.mode, _hd_ti.mtime = len(_hd_py_bin), 0o755, 0
            _hd_tf.addfile(_hd_ti, io.BytesIO(_hd_py_bin))
        _hd_out = b'corrupt release' if failure == 'archive' else gzip.compress(_hd_buf.getvalue(), mtime=0)
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_bytes(_hd_out)
        else:
            sys.stdout.buffer.write(_hd_out)
    elif app == 'houndarr' and ('://127.0.0.1' in url or '://[::1]' in url):
        _hd_wo = ''
        for _hd_i, _hd_a in enumerate(arguments):
            if _hd_a in ('-w', '--write-out') and _hd_i + 1 < len(arguments):
                _hd_wo = arguments[_hd_i + 1]
        if failure == 'readiness' or not (root / 'active-af-houndarr.service').exists():
            sys.exit(22)
        _hd_hp = url.split('://', 1)[1]
        _hd_path = ('/' + _hd_hp.split('/', 1)[1]).split('?', 1)[0] if '/' in _hd_hp else '/'
        if _hd_path != '/api/health':
            sys.exit(22)
        _hd_body = json.dumps({'status': 'ok', 'version': version}) + '\n'
        if target != '/dev/null':
            if target:
                _hd_dst = pathlib.Path(target)
                _hd_dst.parent.mkdir(parents=True, exist_ok=True)
                _hd_dst.write_text(_hd_body)
            else:
                sys.stdout.write(_hd_body)
        if _hd_wo:
            sys.stdout.write(_hd_wo.replace('\\n', '\n').replace('%{http_code}', '200'))
        sys.exit(0)
    elif app == 'tuwunel' and url == 'https://apt.tuwunel.chat/tuwunel-release-key.asc':
        if failure == 'download':
            sys.exit(22)
        _tw_key_bytes = b'corrupt-tuwunel-gpg-key' if failure in ('corrupt-checksum', 'corrupt-key') else (root / 'tuwunel-release-key.asc').read_bytes()
        if target and target != '/dev/null':
            _tw_dst = pathlib.Path(target)
            _tw_dst.parent.mkdir(parents=True, exist_ok=True)
            _tw_dst.write_bytes(_tw_key_bytes)
        else:
            sys.stdout.buffer.write(_tw_key_bytes)
    elif app == 'tuwunel' and url.startswith('https://api.github.com/repos/matrix-construct/tuwunel/releases/'):
        if failure == 'download':
            sys.exit(22)
        _tw_bare = url.split('?', 1)[0]
        _tw_tag = _tw_bare.split('/releases/tags/', 1)[1] if '/releases/tags/' in _tw_bare else f'v{version}'
        _tw_ver = _tw_tag.lstrip('vV')
        _tw_zst_bytes = (root / 'tuwunel.zst').read_bytes()
        _tw_zst_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_tw_zst_bytes).hexdigest()
        _tw_targets = ('x86_64-v1-linux-gnu', 'aarch64-v8-linux-gnu')
        _tw_sums_bytes = ''.join(f'{_tw_zst_sha}  v{_tw_ver}-release-default-{_t}-tuwunel.zst\n' for _t in _tw_targets).encode('utf-8')
        _tw_sums_sha = hashlib.sha256(_tw_sums_bytes).hexdigest()
        _tw_key_info = json.loads((root / 'tuwunel-release-key.asc').read_text(encoding='utf-8'))
        _tw_sig = hashlib.sha256((_tw_key_info['key_secret'] + ':').encode('utf-8') + _tw_sums_bytes).hexdigest()
        _tw_asc_bytes = f"MOCKSIG:{_tw_key_info['primary_fpr']}:{_tw_sig}\n".encode('utf-8')
        _tw_asc_sha = hashlib.sha256(_tw_asc_bytes).hexdigest()
        _tw_dl_base = f'https://github.com/matrix-construct/tuwunel/releases/download/{_tw_tag}'
        _tw_assets = [
            {
                'name': 'SHA256SUMS',
                'browser_download_url': f'{_tw_dl_base}/SHA256SUMS',
                'digest': 'sha256:' + _tw_sums_sha,
            },
            {
                'name': 'SHA256SUMS.asc',
                'browser_download_url': f'{_tw_dl_base}/SHA256SUMS.asc',
                'digest': 'sha256:' + _tw_asc_sha,
            },
        ]
        for _tw_t in _tw_targets:
            _tw_aname = f'v{_tw_ver}-release-default-{_tw_t}-tuwunel.zst'
            _tw_asset = {
                'name': _tw_aname,
                'browser_download_url': f'{_tw_dl_base}/{_tw_aname}',
            }
            if failure not in ('checksum', 'missing-checksum'):
                _tw_asset['digest'] = 'sha256:' + _tw_zst_sha
            _tw_assets.append(_tw_asset)
        _tw_payload = json.dumps({
            'tag_name': _tw_tag,
            'draft': False,
            'prerelease': False,
            'assets': _tw_assets,
        })
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(_tw_payload)
        else:
            print(_tw_payload)
    elif app == 'tuwunel' and url.startswith('https://github.com/matrix-construct/tuwunel/releases/download/'):
        if failure == 'download':
            sys.exit(22)
        _tw_bare = url.split('?', 1)[0]
        _tw_m = re.search(r'/releases/download/([^/]+)/([^/]+)$', _tw_bare)
        if not _tw_m:
            sys.exit(22)
        _tw_tag, _tw_fname = _tw_m.group(1), _tw_m.group(2)
        _tw_ver = _tw_tag.lstrip('vV')
        _tw_zst_bytes = (root / 'tuwunel.zst').read_bytes()
        _tw_zst_sha = '0' * 64 if failure == 'corrupt-checksum' else hashlib.sha256(_tw_zst_bytes).hexdigest()
        _tw_targets = ('x86_64-v1-linux-gnu', 'aarch64-v8-linux-gnu')
        _tw_sums_bytes = ''.join(f'{_tw_zst_sha}  v{_tw_ver}-release-default-{_t}-tuwunel.zst\n' for _t in _tw_targets).encode('utf-8')
        _tw_key_info = json.loads((root / 'tuwunel-release-key.asc').read_text(encoding='utf-8'))
        _tw_sig = hashlib.sha256((_tw_key_info['key_secret'] + ':').encode('utf-8') + _tw_sums_bytes).hexdigest()
        _tw_asc_bytes = f"MOCKSIG:{_tw_key_info['primary_fpr']}:{_tw_sig}\n".encode('utf-8')
        if _tw_fname == 'SHA256SUMS':
            if failure in ('checksum', 'missing-checksum'):
                sys.exit(22)
            _tw_out = _tw_sums_bytes
        elif _tw_fname == 'SHA256SUMS.asc':
            if failure in ('checksum', 'missing-checksum'):
                sys.exit(22)
            _tw_out = _tw_asc_bytes
        elif _tw_fname.endswith('.zst'):
            _tw_out = b'corrupt release' if failure == 'archive' else _tw_zst_bytes
        else:
            sys.exit(22)
        if target and target != '/dev/null':
            _tw_dst = pathlib.Path(target)
            _tw_dst.parent.mkdir(parents=True, exist_ok=True)
            _tw_dst.write_bytes(_tw_out)
        else:
            sys.stdout.buffer.write(_tw_out)
    elif app == 'tuwunel' and ('://127.0.0.1' in url or '://[::1]' in url):
        _tw_wo = ''
        for _tw_i, _tw_a in enumerate(arguments):
            if _tw_a in ('-w', '--write-out') and _tw_i + 1 < len(arguments):
                _tw_wo = arguments[_tw_i + 1]
        if failure == 'readiness' or not (root / 'active-af-tuwunel.service').exists():
            sys.exit(22)
        _tw_hp = url.split('://', 1)[1]
        _tw_path = ('/' + _tw_hp.split('/', 1)[1]).split('?', 1)[0] if '/' in _tw_hp else '/'
        if _tw_path != '/_matrix/client/versions':
            sys.exit(22)
        _tw_body = '{"versions":["r0.6.1","v1.1","v1.11"]}'
        if target != '/dev/null':
            if target:
                _tw_dst = pathlib.Path(target)
                _tw_dst.parent.mkdir(parents=True, exist_ok=True)
                _tw_dst.write_text(_tw_body)
            else:
                sys.stdout.write(_tw_body)
        if _tw_wo:
            sys.stdout.write(_tw_wo.replace('\\n', '\n').replace('%{http_code}', '200'))
        sys.exit(0)
    elif app == 'changedetection':
        import gzip, io, tarfile, zipfile
        def _cd_wheel_bytes(_name, _ver, _reqs=()):
            _dist = re.sub(r'[-_.]+', '_', _name).lower()
            _dinfo = f'{_dist}-{_ver}.dist-info'
            _mlines = ['Metadata-Version: 2.1', f'Name: {_name}', f'Version: {_ver}'] + [f'Requires-Dist: {_r}' for _r in _reqs]
            _buf = io.BytesIO()
            with zipfile.ZipFile(_buf, 'w', compression=zipfile.ZIP_DEFLATED) as _zf:
                for _rel, _pl in (
                    (f'{_dist}/__init__.py', f'__version__ = "{_ver}"\n'.encode('utf-8')),
                    (f'{_dinfo}/METADATA', ('\n'.join(_mlines) + '\n').encode('utf-8')),
                    (f'{_dinfo}/WHEEL', b'Wheel-Version: 1.0\nGenerator: fixture\nRoot-Is-Purelib: true\nTag: py3-none-any\n'),
                    (f'{_dinfo}/RECORD', b''),
                ):
                    _zi = zipfile.ZipInfo(_rel, date_time=(2026, 1, 1, 0, 0, 0))
                    _zi.compress_type = zipfile.ZIP_DEFLATED
                    _zf.writestr(_zi, _pl)
            return _buf.getvalue()
        def _cd_sdist_bytes(_name, _ver):
            _top = f'{_name}-{_ver}'
            _buf = io.BytesIO()
            with gzip.GzipFile(filename='', mode='wb', fileobj=_buf, mtime=0) as _gz:
                with tarfile.open(fileobj=_gz, mode='w') as _tf:
                    def _add(_rel, _pl):
                        _ti = tarfile.TarInfo(name=f'{_top}/{_rel}')
                        _ti.size, _ti.mode, _ti.mtime = len(_pl), 0o644, 1700000000
                        _tf.addfile(_ti, io.BytesIO(_pl))
                    _pi = f'Metadata-Version: 2.1\nName: {_name}\nVersion: {_ver}\n'.encode('utf-8')
                    _add('PKG-INFO', _pi)
                    _add('setup.py', f'from setuptools import setup\nsetup(name={_name!r}, version={_ver!r})\n'.encode('utf-8'))
                    _add('feedgen.egg-info/PKG-INFO', _pi)
                    _add('feedgen.egg-info/requires.txt', b'werkzeug\n')
                    _add('license.bsd', b'FreeBSD License\n')
                    _add('feedgen/__init__.py', b"__version__ = '1.0.0'\n")
                    _add('feedgen/feed.py', b'class FeedGenerator:\n    pass\n')
            return _buf.getvalue()
        _cd_bare = url.split('?', 1)[0]
        if _cd_bare == 'https://pypi.org/pypi/changedetection.io/json':
            if failure == 'download':
                sys.exit(22)
            _cd_payload = json.dumps({
                'info': {'name': 'changedetection.io', 'version': version, 'requires_python': '>=3.11', 'yanked': False},
            }).encode('utf-8')
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_bytes(_cd_payload)
            else:
                sys.stdout.buffer.write(_cd_payload)
        elif _cd_bare.startswith('https://pypi.org/pypi/') and _cd_bare.endswith('/json'):
            if failure == 'download':
                sys.exit(22)
            _cd_parts = _cd_bare[len('https://pypi.org/pypi/'):-len('/json')].split('/')
            if len(_cd_parts) != 2:
                sys.exit(22)
            _cd_pkg, _cd_ver = _cd_parts[0], _cd_parts[1]
            _cd_bt = {
                ('setuptools', '84.2.1'): ('setuptools-84.2.1-py3-none-any.whl', '4' * 64),
                ('wheel', '0.48.0'): ('wheel-0.48.0-py3-none-any.whl', '5' * 64),
                ('packaging', '26.4'): ('packaging-26.4-py3-none-any.whl', '6' * 64),
            }
            if (_cd_pkg, _cd_ver) in _cd_bt:
                _cd_fn, _cd_sha = _cd_bt[(_cd_pkg, _cd_ver)]
                _cd_pt = 'bdist_wheel'
            elif _cd_pkg == 'changedetection.io':
                _cd_fn = f'changedetection_io-{_cd_ver}-py3-none-any.whl'
                _cd_sha = hashlib.sha256(_cd_wheel_bytes('changedetection.io', _cd_ver, ('flask>=3.1', 'werkzeug==3.1.9', 'feedgen~=1.0'))).hexdigest()
                _cd_pt = 'bdist_wheel'
            elif (_cd_pkg, _cd_ver) == ('flask', '3.1.0'):
                _cd_fn = 'flask-3.1.0-py3-none-any.whl'
                _cd_sha = hashlib.sha256(_cd_wheel_bytes('flask', '3.1.0', ('werkzeug>=3.1',))).hexdigest()
                _cd_pt = 'bdist_wheel'
            elif (_cd_pkg, _cd_ver) == ('werkzeug', '3.1.9'):
                _cd_fn = 'werkzeug-3.1.9-py3-none-any.whl'
                _cd_sha = hashlib.sha256(_cd_wheel_bytes('werkzeug', '3.1.9', ())).hexdigest()
                _cd_pt = 'bdist_wheel'
            elif (_cd_pkg, _cd_ver) == ('feedgen', '1.0.0'):
                _cd_fn = 'feedgen-1.0.0.tar.gz'
                _cd_sha = hashlib.sha256(_cd_sdist_bytes('feedgen', '1.0.0')).hexdigest()
                _cd_pt = 'sdist'
            else:
                sys.exit(22)
            if failure in ('corrupt-checksum', 'corrupt-release-digest'):
                _cd_sha = '0' * 64
            _cd_digests = {} if failure in ('checksum', 'missing-checksum') else {'sha256': _cd_sha}
            _cd_payload = json.dumps({
                'info': {'name': _cd_pkg, 'version': _cd_ver, 'requires_python': '>=3.11', 'yanked': False},
                'urls': [{
                    'filename': _cd_fn,
                    'packagetype': _cd_pt,
                    'yanked': False,
                    'url': f'https://files.pythonhosted.org/packages/fixture/{_cd_fn}',
                    'digests': _cd_digests,
                }],
            }).encode('utf-8')
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_bytes(_cd_payload)
            else:
                sys.stdout.buffer.write(_cd_payload)
        elif _cd_bare.startswith('https://files.pythonhosted.org/'):
            if failure == 'download':
                sys.exit(22)
            _cd_fn = _cd_bare.rsplit('/', 1)[-1]
            if _cd_fn != 'feedgen-1.0.0.tar.gz':
                sys.exit(22)
            _cd_out = b'corrupt release' if failure == 'archive' else _cd_sdist_bytes('feedgen', '1.0.0')
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_bytes(_cd_out)
            else:
                sys.stdout.buffer.write(_cd_out)
        elif '://127.0.0.1' in url or '://[::1]' in url:
            if failure == 'readiness' or not (root / 'active-af-changedetection.service').exists():
                sys.exit(7)
            _cd_wo = ''
            _cd_hdr_file = ''
            for _cd_i, _cd_a in enumerate(arguments):
                if _cd_a in ('-w', '--write-out') and _cd_i + 1 < len(arguments):
                    _cd_wo = arguments[_cd_i + 1]
                elif _cd_a in ('-D', '--dump-header') and _cd_i + 1 < len(arguments):
                    _cd_hdr_file = arguments[_cd_i + 1]
            _cd_hp = _cd_bare.split('://', 1)[1]
            _cd_path = ('/' + _cd_hp.split('/', 1)[1]) if '/' in _cd_hp else '/'
            if _cd_path == '/login':
                _cd_body = '<html><body>Login</body></html>\n'
                if target != '/dev/null':
                    if target:
                        pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                        pathlib.Path(target).write_text(_cd_body)
                    else:
                        sys.stdout.write(_cd_body)
                if _cd_wo:
                    sys.stdout.write(_cd_wo.replace('\\n', '\n').replace('%{http_code}', '200'))
                sys.exit(0)
            elif _cd_path == '/':
                _cd_pw_set = False
                _cd_env_p = root / 'etc/changedetection/changedetection.env'
                if _cd_env_p.is_file():
                    for _cd_l in _cd_env_p.read_text(errors='replace').splitlines():
                        _cd_s = _cd_l.strip()
                        if _cd_s.startswith('SALTED_PASS=') and _cd_s.split('=', 1)[1].strip().strip('\'"'):
                            _cd_pw_set = True
                _cd_json_p = root / 'var/lib/changedetection/changedetection.json'
                if not _cd_pw_set and _cd_json_p.is_file():
                    try:
                        _cd_doc = json.loads(_cd_json_p.read_text(encoding='utf-8'))
                        _cd_pw = _cd_doc.get('settings', {}).get('application', {}).get('password', False)
                        _cd_pw_set = isinstance(_cd_pw, str) and bool(_cd_pw.strip())
                    except Exception:
                        _cd_pw_set = False
                if _cd_pw_set:
                    if _cd_hdr_file:
                        pathlib.Path(_cd_hdr_file).parent.mkdir(parents=True, exist_ok=True)
                        pathlib.Path(_cd_hdr_file).write_text('HTTP/1.1 302 FOUND\r\nLocation: /login?redirect=/\r\n\r\n')
                    if _cd_wo:
                        sys.stdout.write(_cd_wo.replace('\\n', '\n').replace('%{http_code}', '302'))
                else:
                    if _cd_hdr_file:
                        pathlib.Path(_cd_hdr_file).parent.mkdir(parents=True, exist_ok=True)
                        pathlib.Path(_cd_hdr_file).write_text('HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n')
                    if _cd_wo:
                        sys.stdout.write(_cd_wo.replace('\\n', '\n').replace('%{http_code}', '200'))
                sys.exit(0)
            else:
                sys.exit(22)
        else:
            sys.exit(22)
    elif app == 'stirling-pdf' and url.startswith('https://packages.adoptium.net/artifactory/deb/dists/') and url.split('?', 1)[0].endswith('/InRelease'):
        if failure == 'download':
            sys.exit(22)
        sys.exit(0)
    elif app == 'stirling-pdf' and url.split('?', 1)[0] == 'https://packages.adoptium.net/artifactory/api/gpg/key/public':
        if failure == 'download':
            sys.exit(22)
        _sp_key_bytes = b'corrupt-adoptium-key' if failure in ('corrupt-checksum', 'corrupt-key') else (root / 'fixture-adoptium.asc').read_bytes()
        if target and target != '/dev/null':
            _sp_dst = pathlib.Path(target)
            _sp_dst.parent.mkdir(parents=True, exist_ok=True)
            _sp_dst.write_bytes(_sp_key_bytes)
        elif target != '/dev/null':
            sys.stdout.buffer.write(_sp_key_bytes)
        sys.exit(0)
    elif app == 'stirling-pdf' and url.startswith('https://api.github.com/repos/Stirling-Tools/Stirling-PDF/releases/'):
        if failure == 'download':
            sys.exit(22)
        import io, zipfile
        _sp_bare = url.split('?', 1)[0]
        _sp_tag = _sp_bare.split('/releases/tags/', 1)[1] if '/releases/tags/' in _sp_bare else f'v{version}'
        _sp_ver = _sp_tag.lstrip('vV')
        _sp_buf = io.BytesIO()
        with zipfile.ZipFile(_sp_buf, 'w', compression=zipfile.ZIP_STORED) as _sp_zf:
            _sp_zi1 = zipfile.ZipInfo('META-INF/MANIFEST.MF', date_time=(2026, 1, 1, 0, 0, 0))
            _sp_zf.writestr(_sp_zi1, f'Manifest-Version: 1.0\nImplementation-Version: {_sp_ver}\n')
            _sp_zi2 = zipfile.ZipInfo('BOOT-INF/classes/version.properties', date_time=(2026, 1, 1, 0, 0, 0))
            _sp_zf.writestr(_sp_zi2, f'version={_sp_ver}\n')
        _sp_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_sp_buf.getvalue()).hexdigest()
        _sp_jar_asset = {
            'name': 'Stirling-PDF-with-login.jar',
            'browser_download_url': f'https://github.com/Stirling-Tools/Stirling-PDF/releases/download/{_sp_tag}/Stirling-PDF-with-login.jar',
        }
        if failure not in ('checksum', 'missing-checksum'):
            _sp_jar_asset['digest'] = 'sha256:' + _sp_sha
        _sp_payload = json.dumps({
            'tag_name': _sp_tag,
            'draft': False,
            'prerelease': False,
            'assets': [_sp_jar_asset],
        })
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(_sp_payload)
        else:
            print(_sp_payload)
    elif app == 'stirling-pdf' and url.startswith('https://github.com/Stirling-Tools/Stirling-PDF/releases/download/'):
        if failure == 'download':
            sys.exit(22)
        import io, zipfile
        _sp_bare = url.split('?', 1)[0]
        _sp_m = re.search(r'/releases/download/([^/]+)/([^/]+)$', _sp_bare)
        if not _sp_m or _sp_m.group(2) != 'Stirling-PDF-with-login.jar':
            sys.exit(22)
        _sp_ver = _sp_m.group(1).lstrip('vV')
        _sp_buf = io.BytesIO()
        with zipfile.ZipFile(_sp_buf, 'w', compression=zipfile.ZIP_STORED) as _sp_zf:
            _sp_zi1 = zipfile.ZipInfo('META-INF/MANIFEST.MF', date_time=(2026, 1, 1, 0, 0, 0))
            _sp_zf.writestr(_sp_zi1, f'Manifest-Version: 1.0\nImplementation-Version: {_sp_ver}\n')
            _sp_zi2 = zipfile.ZipInfo('BOOT-INF/classes/version.properties', date_time=(2026, 1, 1, 0, 0, 0))
            _sp_zf.writestr(_sp_zi2, f'version={_sp_ver}\n')
        _sp_out = b'corrupt release' if failure == 'archive' else _sp_buf.getvalue()
        if target and target != '/dev/null':
            _sp_dst = pathlib.Path(target)
            _sp_dst.parent.mkdir(parents=True, exist_ok=True)
            _sp_dst.write_bytes(_sp_out)
        elif target != '/dev/null':
            sys.stdout.buffer.write(_sp_out)
    elif app == 'stirling-pdf' and ('://127.0.0.1' in url or '://[::1]' in url):
        _sp_wo = ''
        _sp_data_bin = ''
        _sp_fail_http = False
        for _sp_i, _sp_a in enumerate(arguments):
            if _sp_a in ('-w', '--write-out') and _sp_i + 1 < len(arguments):
                _sp_wo = arguments[_sp_i + 1]
            elif _sp_a == '--data-binary' and _sp_i + 1 < len(arguments):
                _sp_data_bin = arguments[_sp_i + 1]
            elif _sp_a.startswith('--data-binary='):
                _sp_data_bin = _sp_a.split('=', 1)[1]
            elif _sp_a == '--fail' or (_sp_a.startswith('-') and not _sp_a.startswith('--') and 'f' in _sp_a[1:]):
                _sp_fail_http = True
        def _sp_emit(_code, _body):
            if target != '/dev/null':
                if target:
                    _dst = pathlib.Path(target)
                    _dst.parent.mkdir(parents=True, exist_ok=True)
                    _dst.write_text(_body)
                else:
                    sys.stdout.write(_body)
            if _sp_wo:
                sys.stdout.write(_sp_wo.replace('\\n', '\n').replace('%{http_code}', str(_code)))
            if _sp_fail_http and _code >= 400:
                sys.exit(22)
            sys.exit(0)
        if not (root / 'active-af-stirling-pdf.service').exists():
            if _sp_wo:
                sys.stdout.write(_sp_wo.replace('\\n', '\n').replace('%{http_code}', '000'))
            sys.exit(7)
        _sp_hp = url.split('://', 1)[1]
        _sp_path = ('/' + _sp_hp.split('/', 1)[1]).split('?', 1)[0] if '/' in _sp_hp else '/'
        if _sp_path == '/api/v1/info/status':
            if failure == 'readiness':
                sys.exit(7)
            _sp_emit(200, json.dumps({'status': 'UP', 'version': version}))
        elif _sp_path == '/api/v1/auth/login':
            _sp_raw_body = ''
            if _sp_data_bin == '@-':
                _sp_raw_body = sys.stdin.read()
            elif _sp_data_bin.startswith('@'):
                _sp_raw_body = pathlib.Path(_sp_data_bin[1:]).read_text(encoding='utf-8')
            _sp_req = json.loads(_sp_raw_body) if _sp_raw_body.strip() else {}
            _sp_u = _sp_req.get('username', '')
            _sp_p = _sp_req.get('password', '')
            if _sp_u == 'admin' and _sp_p == 'stirling':
                _sp_emit(401, json.dumps({'error': 'Invalid username or password'}))
            _sp_st_path = root / 'stirling-pdf-state.json'
            _sp_st = json.loads(_sp_st_path.read_text()) if _sp_st_path.exists() else {}
            _sp_psha = hashlib.sha256(_sp_p.encode('utf-8')).hexdigest() if _sp_p else ''
            if _sp_u and _sp_u == _sp_st.get('seeded_user') and _sp_psha == _sp_st.get('seeded_pass_sha256'):
                _sp_emit(200, json.dumps({'user': {'username': _sp_u}, 'session': {'access_token': 'fixture-jwt-token', 'expires_in': 86400}}))
            _sp_emit(401, json.dumps({'error': 'Invalid username or password'}))
        else:
            sys.exit(22)
    elif app == 'bitmagnet' and url.startswith('https://api.github.com/repos/bitmagnet-io/bitmagnet/releases/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _bm_bare = url.split('?', 1)[0]
        _bm_tag = _bm_bare.split('/releases/tags/', 1)[1] if '/releases/tags/' in _bm_bare else f'v{version}'
        _bm_ver = _bm_tag.lstrip('vV')
        _bm_bin_bytes = (root / 'host-command').read_bytes()
        _bm_buf = io.BytesIO()
        with tarfile.open(fileobj=_bm_buf, mode='w') as _bm_tf:
            for _bm_n, _bm_b, _bm_m in (
                ('bitmagnet', _bm_bin_bytes, 0o755),
                ('LICENSE', b'MIT License\n', 0o644),
            ):
                _bm_ti = tarfile.TarInfo(_bm_n)
                _bm_ti.size, _bm_ti.mode, _bm_ti.mtime = len(_bm_b), _bm_m, 0
                _bm_tf.addfile(_bm_ti, io.BytesIO(_bm_b))
        _bm_tar = gzip.compress(_bm_buf.getvalue(), mtime=0)
        _bm_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_bm_tar).hexdigest()
        _bm_assets = []
        for _bm_arch in ('x86_64', 'arm64', 'arm'):
            _bm_name = f'bitmagnet_{_bm_ver}_linux_{_bm_arch}.tar.gz'
            _bm_asset = {
                'name': _bm_name,
                'browser_download_url': f'https://github.com/bitmagnet-io/bitmagnet/releases/download/{_bm_tag}/{_bm_name}',
            }
            if failure not in ('checksum', 'missing-checksum'):
                _bm_asset['digest'] = 'sha256:' + _bm_sha
            _bm_assets.append(_bm_asset)
        _bm_assets.append({
            'name': f'bitmagnet_{_bm_ver}_checksums.txt',
            'browser_download_url': f'https://github.com/bitmagnet-io/bitmagnet/releases/download/{_bm_tag}/bitmagnet_{_bm_ver}_checksums.txt',
        })
        _bm_payload = json.dumps({
            'tag_name': _bm_tag,
            'draft': False,
            'prerelease': False,
            'assets': _bm_assets,
        })
        if target and target != '/dev/null':
            pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
            pathlib.Path(target).write_text(_bm_payload)
        else:
            print(_bm_payload)
    elif app == 'bitmagnet' and url.startswith('https://github.com/bitmagnet-io/bitmagnet/releases/download/'):
        if failure == 'download':
            sys.exit(22)
        import gzip, io, tarfile
        _bm_bare = url.split('?', 1)[0]
        _bm_m = re.search(r'/releases/download/([^/]+)/([^/]+)$', _bm_bare)
        if not _bm_m:
            sys.exit(22)
        _bm_tag, _bm_fname = _bm_m.group(1), _bm_m.group(2)
        _bm_ver = _bm_tag.lstrip('vV')
        _bm_bin_bytes = (root / 'host-command').read_bytes()
        _bm_buf = io.BytesIO()
        with tarfile.open(fileobj=_bm_buf, mode='w') as _bm_tf:
            for _bm_n, _bm_b, _bm_m2 in (
                ('bitmagnet', _bm_bin_bytes, 0o755),
                ('LICENSE', b'MIT License\n', 0o644),
            ):
                _bm_ti = tarfile.TarInfo(_bm_n)
                _bm_ti.size, _bm_ti.mode, _bm_ti.mtime = len(_bm_b), _bm_m2, 0
                _bm_tf.addfile(_bm_ti, io.BytesIO(_bm_b))
        _bm_tar = gzip.compress(_bm_buf.getvalue(), mtime=0)
        if _bm_fname == f'bitmagnet_{_bm_ver}_checksums.txt':
            if failure in ('checksum', 'missing-checksum'):
                sys.exit(22)
            _bm_sha = '0' * 64 if failure == 'corrupt-checksum' else hashlib.sha256(_bm_tar).hexdigest()
            _bm_manifest = ''.join(f'{_bm_sha}  bitmagnet_{_bm_ver}_linux_{_a}.tar.gz\n' for _a in ('x86_64', 'arm64', 'arm'))
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_text(_bm_manifest)
            else:
                sys.stdout.write(_bm_manifest)
        elif _bm_fname.endswith('.tar.gz'):
            _bm_out = b'corrupt release' if failure == 'archive' else _bm_tar
            if target and target != '/dev/null':
                _bm_dst = pathlib.Path(target)
                _bm_dst.parent.mkdir(parents=True, exist_ok=True)
                _bm_dst.write_bytes(_bm_out)
            else:
                sys.stdout.buffer.write(_bm_out)
        else:
            sys.exit(22)
    elif app == 'bitmagnet' and ('://127.0.0.1' in url or '://[::1]' in url):
        _bm_wo = ''
        for _bm_i, _bm_a in enumerate(arguments):
            if _bm_a in ('-w', '--write-out') and _bm_i + 1 < len(arguments):
                _bm_wo = arguments[_bm_i + 1]
        if failure == 'readiness' or not (root / 'active-af-bitmagnet.service').exists():
            sys.exit(22)
        _bm_hp = url.split('://', 1)[1]
        _bm_path = ('/' + _bm_hp.split('/', 1)[1]).split('?', 1)[0] if '/' in _bm_hp else '/'
        if _bm_path != '/webui/':
            sys.exit(22)
        _bm_body = '<!doctype html><html><title>bitmagnet</title></html>'
        if target != '/dev/null':
            if target:
                _bm_dst = pathlib.Path(target)
                _bm_dst.parent.mkdir(parents=True, exist_ok=True)
                _bm_dst.write_text(_bm_body)
            else:
                sys.stdout.write(_bm_body)
        if _bm_wo:
            sys.stdout.write(_bm_wo.replace('\\n', '\n').replace('%{http_code}', '200'))
        sys.exit(0)
    elif app == 'dagu':
        import gzip, io, tarfile, urllib.parse as _dg_up
        def _dg_release_tar(_ver):
            _buf = io.BytesIO()
            _bin = (root / 'host-command').read_bytes()
            with tarfile.open(fileobj=_buf, mode='w') as _tf:
                for _fn, _pl, _md in (
                    ('dagu', _bin, 0o755),
                    ('LICENSE', b'GPL-3.0-or-later\n', 0o644),
                    ('README.md', f'# Dagu {_ver}\n'.encode('utf-8'), 0o644),
                    ('THIRD-PARTY-NOTICES.txt', b'notices\n', 0o644),
                ):
                    _ti = tarfile.TarInfo(_fn)
                    _ti.size, _ti.mode, _ti.mtime = len(_pl), _md, 0
                    _tf.addfile(_ti, io.BytesIO(_pl))
            return gzip.compress(_buf.getvalue(), mtime=0)
        _dg_arches = ('linux_amd64', 'linux_arm64', 'linux_armv7', 'linux_armv6', 'linux_386', 'linux_ppc64le', 'linux_s390x')
        _dg_bare = url.split('?', 1)[0]
        _dg_wo = ''
        _dg_dbin = None
        for _dg_i, _dg_a in enumerate(arguments):
            if _dg_a in ('-w', '--write-out') and _dg_i + 1 < len(arguments):
                _dg_wo = arguments[_dg_i + 1]
            elif _dg_a == '--data-binary' and _dg_i + 1 < len(arguments):
                _dg_dbin = arguments[_dg_i + 1]
        if _dg_bare == 'https://github.com/dagucloud/dagu/releases/latest':
            if failure == 'download':
                sys.exit(22)
            if _dg_wo:
                sys.stdout.write(_dg_wo.replace('%{url_effective}', f'https://github.com/dagucloud/dagu/releases/tag/v{version}'))
            sys.exit(0)
        elif _dg_bare.startswith('https://api.github.com/repos/dagucloud/dagu/releases/'):
            if failure == 'download':
                sys.exit(22)
            _dg_tag = _dg_bare.split('/releases/tags/', 1)[1] if '/releases/tags/' in _dg_bare else f'v{version}'
            _dg_ver = _dg_tag.lstrip('vV')
            _dg_tar = _dg_release_tar(_dg_ver)
            _dg_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_dg_tar).hexdigest()
            _dg_assets = []
            for _dg_ar in _dg_arches:
                _dg_an = f'dagu_{_dg_ver}_{_dg_ar}.tar.gz'
                _dg_item = {
                    'name': _dg_an,
                    'browser_download_url': f'https://github.com/dagucloud/dagu/releases/download/{_dg_tag}/{_dg_an}',
                }
                if failure not in ('checksum', 'missing-checksum'):
                    _dg_item['digest'] = 'sha256:' + _dg_sha
                _dg_assets.append(_dg_item)
            _dg_assets.append({
                'name': 'checksums.txt',
                'browser_download_url': f'https://github.com/dagucloud/dagu/releases/download/{_dg_tag}/checksums.txt',
            })
            _dg_pl = json.dumps({'tag_name': _dg_tag, 'draft': False, 'prerelease': False, 'assets': _dg_assets})
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_text(_dg_pl)
            else:
                print(_dg_pl)
            sys.exit(0)
        elif _dg_bare.startswith('https://github.com/dagucloud/dagu/releases/download/'):
            if failure == 'download':
                sys.exit(22)
            _dg_m = re.search(r'/releases/download/([^/]+)/([^/]+)$', _dg_bare)
            if not _dg_m:
                sys.exit(22)
            _dg_tag, _dg_fn = _dg_m.group(1), _dg_m.group(2)
            _dg_ver = _dg_tag.lstrip('vV')
            _dg_tar = _dg_release_tar(_dg_ver)
            if _dg_fn == 'checksums.txt':
                if failure in ('checksum', 'missing-checksum'):
                    sys.exit(22)
                _dg_sha = '0' * 64 if failure == 'corrupt-checksum' else hashlib.sha256(_dg_tar).hexdigest()
                _dg_out = ''.join(f'{_dg_sha}  dagu_{_dg_ver}_{_ar}.tar.gz\n' for _ar in _dg_arches).encode('utf-8')
            elif _dg_fn.endswith('.tar.gz'):
                _dg_out = b'corrupt release' if failure == 'archive' else _dg_tar
            else:
                sys.exit(22)
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_bytes(_dg_out)
            else:
                sys.stdout.buffer.write(_dg_out)
            sys.exit(0)
        elif url.startswith('http://'):
            if failure == 'readiness' or not (root / 'active-af-dagu.service').exists():
                sys.exit(7)
            _dg_srv_p = root / 'dagu-server-state.json'
            _dg_srv = json.loads(_dg_srv_p.read_text(encoding='utf-8')) if _dg_srv_p.exists() else {}
            _dg_mount = _dg_srv.get('api_mount_path', '/api/v1')
            _dg_ui_base = _dg_srv.get('ui_base_path', '')
            _dg_upath = _dg_up.urlparse(url).path
            def _dg_read_body():
                if _dg_dbin == '@-':
                    return sys.stdin.read()
                if _dg_dbin and _dg_dbin.startswith('@'):
                    return pathlib.Path(_dg_dbin[1:]).read_text(encoding='utf-8')
                return _dg_dbin or ''
            def _dg_count_users(_ud):
                if not _ud.is_dir():
                    return 0
                _c = 0
                for _dp, _dns, _fns in os.walk(_ud, followlinks=False):
                    _dns[:] = [_d for _d in _dns if _d not in ('.dagu_record_locks', '.dagu_lock') and not _d.startswith('.dagu_lock.releasing.')]
                    for _f in sorted(_fns):
                        if not _f.endswith('.json'):
                            continue
                        _fp = pathlib.Path(_dp) / _f
                        if _fp.is_symlink() or not _fp.is_file():
                            continue
                        try:
                            _doc = json.loads(_fp.read_text(encoding='utf-8'))
                        except Exception:
                            continue
                        if _doc is None or isinstance(_doc, dict):
                            _c += 1
                return _c
            def _dg_emit(_code, _body):
                if target != '/dev/null':
                    if target:
                        pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                        pathlib.Path(target).write_text(_body, encoding='utf-8')
                    else:
                        sys.stdout.write(_body)
                if _dg_wo:
                    sys.stdout.write(_dg_wo.replace('\\n', '\n').replace('%{http_code}', str(_code)))
                sys.exit(0)
            if _dg_upath.endswith('/health'):
                if _dg_upath != f'{_dg_mount}/health':
                    sys.exit(22)
                _dg_emit(200, json.dumps({'status': 'healthy', 'version': version}))
            elif _dg_upath.endswith('/auth/login'):
                _dg_rb = _dg_read_body()
                _dg_pd = json.loads(_dg_rb) if _dg_rb else {}
                _dg_pws = hashlib.sha256(_dg_pd.get('password', '').encode('utf-8')).hexdigest()
                if _dg_upath != f'{_dg_mount}/auth/login':
                    _dg_emit(404, json.dumps({'code': 'not_found', 'message': 'Wrong base path'}))
                elif _dg_pd.get('username') == _dg_srv.get('admin_username') and _dg_pws == _dg_srv.get('admin_password_sha256'):
                    _dg_emit(200, json.dumps({
                        'token': 'fixture.dagu.jwt.token.1234567890',
                        'expiresAt': '2026-12-31T00:00:00Z',
                        'user': {'id': '00000000-0000-0000-0000-000000000001', 'username': _dg_pd.get('username'), 'role': 'admin'},
                    }))
                else:
                    _dg_emit(401, json.dumps({'code': 'unauthorized', 'message': 'Invalid username or password'}))
            elif _dg_upath.endswith('/auth/change-password'):
                _dg_rb = _dg_read_body()
                _dg_pd = json.loads(_dg_rb) if _dg_rb else {}
                _dg_tok_ok = 'Authorization: Bearer fixture.dagu.jwt.token.1234567890' in curl_config_text
                _dg_cur = hashlib.sha256(_dg_pd.get('currentPassword', '').encode('utf-8')).hexdigest()
                _dg_npw = _dg_pd.get('newPassword', '')
                if _dg_upath != f'{_dg_mount}/auth/change-password':
                    _dg_emit(404, json.dumps({'code': 'not_found', 'message': 'Wrong base path'}))
                elif not _dg_tok_ok or _dg_cur != _dg_srv.get('admin_password_sha256'):
                    _dg_emit(401, json.dumps({'code': 'unauthorized', 'message': 'Unauthorized'}))
                elif len(_dg_npw) < 8:
                    _dg_emit(400, json.dumps({'code': 'bad_request', 'message': 'New password too short'}))
                else:
                    _dg_srv['admin_password_sha256'] = hashlib.sha256(_dg_npw.encode('utf-8')).hexdigest()
                    _dg_srv_p.write_text(json.dumps(_dg_srv), encoding='utf-8')
                    _dg_emit(200, json.dumps({'message': 'Password changed successfully'}))
            elif _dg_upath.endswith('/auth/setup'):
                _dg_rb = _dg_read_body()
                _dg_pd = json.loads(_dg_rb) if _dg_rb else {}
                _dg_ud = pathlib.Path(_dg_srv.get('users_dir', str(root / 'var/lib/dagu/data/users')))
                _dg_am = _dg_srv.get('auth_mode', 'builtin')
                _dg_un = _dg_pd.get('username', '') if isinstance(_dg_pd, dict) else ''
                _dg_pw = _dg_pd.get('password', '') if isinstance(_dg_pd, dict) else ''
                if _dg_upath != f'{_dg_mount}/auth/setup':
                    _dg_emit(404, json.dumps({'code': 'not_found', 'message': 'Wrong base path'}))
                elif not isinstance(_dg_un, str) or len(_dg_un) < 1 or not isinstance(_dg_pw, str) or len(_dg_pw) < 8:
                    _dg_emit(400, json.dumps({'code': 'bad_request', 'message': 'Invalid setup payload'}))
                elif _dg_am != 'builtin':
                    _dg_emit(403, json.dumps({'code': 'forbidden', 'message': 'Authentication is not enabled'}))
                elif _dg_count_users(_dg_ud) > 0:
                    _dg_emit(403, json.dumps({'code': 'forbidden', 'message': 'Setup has already been completed'}))
                elif len(_dg_pw.encode('utf-8')) > 72:
                    _dg_emit(500, json.dumps({'code': 'internal_error', 'message': 'bcrypt: password length exceeds 72 bytes'}))
                else:
                    _dg_ud.mkdir(parents=True, exist_ok=True)
                    _dg_doc = {'id': '00000000-0000-0000-0000-000000000099', 'username': _dg_un, 'role': 'admin'}
                    (_dg_ud / '00000000-0000-0000-0000-000000000099.json').write_text(json.dumps(_dg_doc), encoding='utf-8')
                    _dg_emit(200, json.dumps({'token': 'fixture.dagu.jwt.token.999', 'user': _dg_doc}))
            else:
                if _dg_srv.get('headless'):
                    _dg_emit(404, '404 page not found\n')
                _dg_ud = pathlib.Path(_dg_srv.get('users_dir', str(root / 'var/lib/dagu/data/users')))
                _dg_am = _dg_srv.get('auth_mode', 'builtin')
                _dg_sr = 'true' if (_dg_am == 'builtin' and _dg_count_users(_dg_ud) == 0) else 'false'
                _dg_html = (
                    '<!DOCTYPE html>\n<html lang="en"><head><script>\n'
                    'function getConfig() {\n'
                    '  return {\n'
                    f'    authMode: "{_dg_am}",\n'
                    f'    setupRequired: "{_dg_sr}" === "true",\n'
                    '  };\n'
                    '}\n</script></head><body><div id="root"></div></body></html>\n'
                )
                _dg_emit(200, _dg_html)
        else:
            sys.exit(22)
    elif app == 'pufferpanel':
        _pp_bare = url.split('?', 1)[0]
        _pp_wo = ''
        for _pp_i, _pp_a in enumerate(arguments):
            if _pp_a in ('-w', '--write-out') and _pp_i + 1 < len(arguments):
                _pp_wo = arguments[_pp_i + 1]
        def _pp_deb_bytes(_ver, _arch):
            return json.dumps({'Package': 'pufferpanel', 'Version': _ver, 'Architecture': _arch}, sort_keys=True).encode('utf-8')
        if _pp_bare.startswith('https://api.github.com/repos/pufferpanel/pufferpanel/releases/'):
            if failure == 'download':
                sys.exit(22)
            _pp_tag = _pp_bare.split('/releases/tags/', 1)[1] if '/releases/tags/' in _pp_bare else f'v{version}'
            _pp_ver = _pp_tag.lstrip('vV')
            _pp_assets = []
            for _pp_arch in ('amd64', 'arm64'):
                _pp_db = _pp_deb_bytes(_pp_ver, _pp_arch)
                _pp_sha = '0' * 64 if failure in ('corrupt-checksum', 'corrupt-release-digest') else hashlib.sha256(_pp_db).hexdigest()
                _pp_name = f'pufferpanel_{_pp_ver}_{_pp_arch}.deb'
                _pp_item = {
                    'name': _pp_name,
                    'browser_download_url': f'https://github.com/pufferpanel/pufferpanel/releases/download/{_pp_tag}/{_pp_name}',
                }
                if failure not in ('checksum', 'missing-checksum'):
                    _pp_item['digest'] = 'sha256:' + _pp_sha
                _pp_assets.append(_pp_item)
            _pp_pl = json.dumps({'tag_name': _pp_tag, 'draft': False, 'prerelease': False, 'assets': _pp_assets})
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_text(_pp_pl, encoding='utf-8')
            else:
                print(_pp_pl)
            sys.exit(0)
        elif _pp_bare.startswith('https://github.com/pufferpanel/pufferpanel/releases/download/'):
            if failure == 'download':
                sys.exit(22)
            _pp_m = re.search(r'/releases/download/([^/]+)/pufferpanel_([^/_]+)_(amd64|arm64)\.deb$', _pp_bare)
            if not _pp_m:
                sys.exit(22)
            _pp_out = b'corrupt deb' if failure == 'archive' else _pp_deb_bytes(_pp_m.group(2), _pp_m.group(3))
            if target and target != '/dev/null':
                pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                pathlib.Path(target).write_bytes(_pp_out)
            else:
                sys.stdout.buffer.write(_pp_out)
            sys.exit(0)
        elif '/api/config' in _pp_bare and url.startswith('http://'):
            if failure == 'readiness' or not (root / 'active-pufferpanel.service').exists():
                if _pp_wo:
                    sys.stdout.write(_pp_wo.replace('\\n', '\n').replace('%{http_code}', '000'))
                sys.exit(7)
            def _pp_fold(_o):
                if isinstance(_o, dict): return {str(_k).lower(): _pp_fold(_v) for _k, _v in _o.items()}
                if isinstance(_o, list): return [_pp_fold(_x) for _x in _o]
                return _o
            _pp_cfg_p = root / 'etc/pufferpanel/config.json'
            _pp_cfg = _pp_fold(json.loads(_pp_cfg_p.read_text(encoding='utf-8'))) if _pp_cfg_p.is_file() else {}
            _pp_wh = str(_pp_cfg.get('web.host') if 'web.host' in _pp_cfg else _pp_cfg.get('web', {}).get('host', ''))
            _pp_ep = _pp_wh.rsplit(':', 1)[-1] if ':' in _pp_wh else ''
            if _pp_ep and f':{_pp_ep}/api/config' not in _pp_bare:
                if _pp_wo:
                    sys.stdout.write(_pp_wo.replace('\\n', '\n').replace('%{http_code}', '000'))
                sys.exit(7)
            _pp_reg = bool(_pp_cfg.get('panel', {}).get('registrationenabled', False))
            _pp_body = json.dumps({
                'branding': {'name': 'PufferPanel'},
                'registrationEnabled': _pp_reg,
                'themes': {'active': 'PufferPanel', 'available': [], 'settings': '{}'},
            })
            if target != '/dev/null':
                if target:
                    pathlib.Path(target).parent.mkdir(parents=True, exist_ok=True)
                    pathlib.Path(target).write_text(_pp_body, encoding='utf-8')
                else:
                    sys.stdout.write(_pp_body)
            if _pp_wo:
                sys.stdout.write(_pp_wo.replace('\\n', '\n').replace('%{http_code}', '200'))
            sys.exit(0)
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
elif command == 'git' and app == 'houndarr':
    _hd_sha = hashlib.sha1(f'houndarr-v{version}'.encode()).hexdigest()
    _hd_cdir = pathlib.Path(arguments[arguments.index('-C') + 1]) if '-C' in arguments and arguments.index('-C') + 1 < len(arguments) else pathlib.Path.cwd()
    if 'ls-remote' in arguments:
        if failure == 'download':
            sys.exit(22)
        print(f'{_hd_sha}\trefs/tags/v{version}')
    elif 'clone' in arguments:
        if failure in ('clone', 'build'):
            sys.exit(76)
        _hd_dest = pathlib.Path(arguments[-1])
        _hd_dest.mkdir(parents=True, exist_ok=True)
        write_file(_hd_dest / '.af-git-sha', _hd_sha + '\n')
    elif 'rev-parse' in arguments:
        print(_hd_sha)
    elif 'fetch' in arguments:
        sys.exit(0)
    elif 'checkout' in arguments:
        _hd_sri_1 = 'sha512-' + base64.b64encode(b'1' * 64).decode('ascii')
        _hd_sri_2 = 'sha512-' + base64.b64encode(b'2' * 64).decode('ascii')
        _hd_uv_lock = (
            'version = 1\nrevision = 5\nrequires-python = ">=3.13"\n\n'
            '[[package]]\nname = "houndarr"\nsource = { editable = "." }\n'
            'dependencies = [\n    { name = "fastapi" },\n    { name = "uvicorn", extra = ["standard"] },\n]\n\n'
            '[[package]]\nname = "fastapi"\nversion = "0.165.0"\nsource = { registry = "https://pypi.org/simple" }\n'
            f'wheels = [{{ url = "https://files.pythonhosted.org/fastapi-0.165.0-py3-none-any.whl", hash = "sha256:{"a" * 64}" }}]\n\n'
            '[[package]]\nname = "uvicorn"\nversion = "0.47.0"\nsource = { registry = "https://pypi.org/simple" }\n'
            f'wheels = [{{ url = "https://files.pythonhosted.org/uvicorn-0.47.0-py3-none-any.whl", hash = "sha256:{"b" * 64}" }}]\n\n'
            '[package.optional-dependencies]\nstandard = [\n    { name = "uvloop", marker = "sys_platform != \'win32\'" },\n]\n\n'
            '[[package]]\nname = "uvloop"\nversion = "0.22.1"\nsource = { registry = "https://pypi.org/simple" }\n'
            f'wheels = [{{ url = "https://files.pythonhosted.org/uvloop-0.22.1-cp313-cp313-manylinux_2_17_x86_64.whl", hash = "sha256:{"c" * 64}" }}]\n'
        )
        _hd_pnpm_lock = (
            "lockfileVersion: '9.0'\n\npackages:\n\n"
            f"  '@tailwindcss/cli@4.2.4':\n    resolution: {{integrity: {_hd_sri_1}}}\n\n"
            f"  tailwindcss@4.2.4:\n    resolution: {{integrity: {_hd_sri_2}}}\n"
        )
        _hd_bootstrap_py = (
            'import os, pathlib, sqlite3\n'
            'from houndarr.database import set_db_path\n'
            'def bootstrap_non_web(data_dir: str, **overrides):\n'
            '    os.environ["HOUNDARR_DATA_DIR"] = data_dir\n'
            '    base = pathlib.Path(data_dir)\n'
            '    base.mkdir(parents=True, exist_ok=True)\n'
            '    kp = base / "houndarr.masterkey"\n'
            '    if not kp.exists():\n'
            '        fd = os.open(str(kp), os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)\n'
            '        try:\n'
            '            os.write(fd, b"mock-fernet-master-key-32-bytes-seed==")\n'
            '        finally:\n'
            '            os.close(fd)\n'
            '    dbp = base / "houndarr.db"\n'
            '    set_db_path(str(dbp))\n'
            '    conn = sqlite3.connect(str(dbp))\n'
            '    try:\n'
            '        conn.execute("CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")\n'
            '        conn.commit()\n'
            '    finally:\n'
            '        conn.close()\n'
            '    return {"data_dir": data_dir}, dbp, kp.read_bytes()\n'
        )
        _hd_database_py = (
            'import os, pathlib\n'
            '_DB_PATH = None\n'
            'def set_db_path(path: str) -> None:\n'
            '    global _DB_PATH\n'
            '    _DB_PATH = path\n'
            'def get_db_path() -> str:\n'
            '    if _DB_PATH:\n'
            '        return _DB_PATH\n'
            '    return str(pathlib.Path(os.environ.get("HOUNDARR_DATA_DIR", "/var/lib/houndarr")) / "houndarr.db")\n'
            'async def close_all_pools() -> None:\n'
            '    return None\n'
        )
        _hd_settings_py = (
            'import sqlite3\n'
            'from houndarr.database import get_db_path\n'
            'async def get_setting(key: str):\n'
            '    conn = sqlite3.connect(get_db_path())\n'
            '    try:\n'
            '        row = conn.execute("SELECT value FROM settings WHERE key = ?", (key,)).fetchone()\n'
            '        return str(row[0]) if row else None\n'
            '    finally:\n'
            '        conn.close()\n'
            'async def set_setting(key: str, value: str) -> None:\n'
            '    conn = sqlite3.connect(get_db_path())\n'
            '    try:\n'
            '        conn.execute("INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value", (key, value))\n'
            '        conn.commit()\n'
            '    finally:\n'
            '        conn.close()\n'
        )
        _hd_setup_py = (
            'import hashlib, hmac, os, re\n'
            'from houndarr.repositories.settings import get_setting, set_setting\n'
            'def normalize_username(u: str) -> str: return u.strip().lower()\n'
            'def validate_username(u: str):\n'
            '    n = normalize_username(u)\n'
            '    if not n or len(n) < 3 or len(n) > 32 or re.fullmatch(r"[a-z0-9_.-]+", n) is None:\n'
            '        return "Invalid username"\n'
            '    return None\n'
            'def _hpw(p: str) -> str: return "mock-bcrypt$" + hashlib.sha256(p.encode("utf-8")).hexdigest()\n'
            'async def is_setup_complete() -> bool: return (await get_setting("password_hash")) is not None\n'
            'async def set_username(u: str) -> None: await set_setting("username", normalize_username(u))\n'
            'async def set_password(p: str) -> None: await set_setting("password_hash", _hpw(p))\n'
            'async def check_password(p: str) -> bool:\n'
            '    h = await get_setting("password_hash")\n'
            '    return bool(h) and hmac.compare_digest(_hpw(p), h)\n'
            'async def rotate_session_secret() -> None: await set_setting("session_secret", os.urandom(32).hex())\n'
            'async def check_credentials(u: str, p: str) -> bool:\n'
            '    h = await get_setting("password_hash")\n'
            '    su = await get_setting("username")\n'
            '    return bool(h and su) and hmac.compare_digest(normalize_username(u), normalize_username(su)) and hmac.compare_digest(_hpw(p), h)\n'
        )
        _hd_files = {
            'VERSION': f'{version}\n',
            'CHANGELOG.md': f'# Changelog\n\n## {version}\n- Fixture release\n',
            'pyproject.toml': f'[project]\nname = "houndarr"\nversion = "{version}"\nrequires-python = ">=3.13"\n',
            'uv.lock': _hd_uv_lock,
            'package.json': json.dumps({
                'name': 'houndarr',
                'version': version,
                'packageManager': 'pnpm@10.5.0',
                'scripts': {'build-css': 'tailwindcss -i src/houndarr/static/css/app.css -o src/houndarr/static/css/app.built.css'},
            }) + '\n',
            'pnpm-lock.yaml': _hd_pnpm_lock,
            'src/houndarr/__init__.py': f'__version__ = "{version}"\n',
            'src/houndarr/__main__.py': 'print("houndarr fixture")\n',
            'src/houndarr/bootstrap.py': _hd_bootstrap_py,
            'src/houndarr/database.py': _hd_database_py,
            'src/houndarr/repositories/__init__.py': '',
            'src/houndarr/repositories/settings.py': _hd_settings_py,
            'src/houndarr/auth/__init__.py': '',
            'src/houndarr/auth/setup.py': _hd_setup_py,
            'src/houndarr/static/css/app.css': '/* houndarr input css */\n',
            'src/houndarr/templates/base.html': '<!doctype html><html><body>Houndarr</body></html>\n',
        }
        for _hd_rel, _hd_txt in _hd_files.items():
            write_file(_hd_cdir / _hd_rel, _hd_txt)
    else:
        print('v' + version)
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
elif command in ('npm', 'yarn', 'pnpm') and app == 'actualbudget':
    if failure == 'build':
        sys.exit(74)
    _ab_ucfg = os.environ.get('NPM_CONFIG_USERCONFIG') or os.environ.get('npm_config_userconfig') or ''
    _ab_gcfg = os.environ.get('NPM_CONFIG_GLOBALCONFIG') or os.environ.get('npm_config_globalconfig') or ''
    if _ab_ucfg and _ab_gcfg and os.path.realpath(_ab_ucfg) == os.path.realpath(_ab_gcfg):
        sys.stderr.write('npm error double-loading config\n')
        sys.exit(1)
    _ab_prefix = pathlib.Path(arguments[arguments.index('--prefix') + 1]) if '--prefix' in arguments else pathlib.Path.cwd()
    _ab_ver = version
    _ab_pkg_json = _ab_prefix / 'package.json'
    if _ab_pkg_json.is_file():
        _ab_deps = json.loads(_ab_pkg_json.read_text()).get('dependencies') or {}
        if isinstance(_ab_deps.get('@actual-app/sync-server'), str) and _ab_deps['@actual-app/sync-server']:
            _ab_ver = _ab_deps['@actual-app/sync-server']
    if arguments and arguments[0] == 'install' and '--package-lock-only' in arguments:
        import gzip, io, tarfile
        _buf = io.BytesIO()
        with tarfile.open(fileobj=_buf, mode='w') as _tf:
            for _d in ('package', 'package/build', 'package/build/bin'):
                _ti = tarfile.TarInfo(_d)
                _ti.type, _ti.mode, _ti.mtime = tarfile.DIRTYPE, 0o755, 0
                _tf.addfile(_ti)
            for _n, _b, _m in (
                ('package/package.json', (json.dumps({'name': '@actual-app/sync-server', 'version': _ab_ver}) + '\n').encode('utf-8'), 0o644),
                ('package/build/bin/actual-server.js', b"#!/usr/bin/env node\nconsole.log('actual');\n", 0o755),
                ('package/build/app.js', b'export {};\n', 0o644),
            ):
                _ti = tarfile.TarInfo(_n)
                _ti.size, _ti.mode, _ti.mtime = len(_b), _m, 0
                _tf.addfile(_ti, io.BytesIO(_b))
        _ab_tgz = gzip.compress(_buf.getvalue(), mtime=0)
        _ab_integ = 'sha512-' + base64.b64encode(hashlib.sha512(_ab_tgz).digest()).decode('ascii')
        write_file(_ab_prefix / 'package-lock.json', json.dumps({
            'name': 'aetherflow-actualbudget-runtime',
            'lockfileVersion': 3,
            'requires': True,
            'packages': {
                '': {
                    'name': 'aetherflow-actualbudget-runtime',
                    'dependencies': {'@actual-app/sync-server': _ab_ver},
                },
                'node_modules/@actual-app/sync-server': {
                    'version': _ab_ver,
                    'resolved': f'https://registry.npmjs.org/@actual-app/sync-server/-/sync-server-{_ab_ver}.tgz',
                    'integrity': _ab_integ,
                },
                'node_modules/better-sqlite3': {
                    'version': '13.2.0',
                    'resolved': 'https://registry.npmjs.org/better-sqlite3/-/better-sqlite3-13.2.0.tgz',
                    'integrity': 'sha512-' + ('A' * 86) + '==',
                },
            },
        }, indent=2) + '\n')
        sys.exit(0)
    elif arguments and arguments[0] == 'ci':
        if not (_ab_prefix / 'package-lock.json').is_file():
            sys.stderr.write('Missing package-lock.json for npm ci\n')
            sys.exit(1)
        _ab_pkg = _ab_prefix / 'node_modules/@actual-app/sync-server'
        write_file(_ab_pkg / 'package.json', json.dumps({'name': '@actual-app/sync-server', 'version': _ab_ver}) + '\n')
        write_file(_ab_pkg / 'build/bin/actual-server.js', "#!/usr/bin/env node\nconsole.log('actual');\n", True)
        write_file(_ab_pkg / 'build/app.js', 'export {};\n')
        write_file(_ab_prefix / 'node_modules/better-sqlite3/package.json', json.dumps({'name': 'better-sqlite3', 'version': '13.2.0', 'gypfile': False}) + '\n')
        sys.exit(0)
    sys.exit(0)
elif command in ('npm', 'yarn', 'pnpm') and app == 'houndarr':
    if failure == 'build': sys.exit(74)
    if arguments[:1] == ['install']:
        if '--frozen-lockfile' not in arguments or '--ignore-scripts' not in arguments:
            sys.stderr.write('houndarr pnpm install must pass --frozen-lockfile --ignore-scripts\n')
            sys.exit(74)
        write_file(pathlib.Path.cwd() / 'node_modules/.modules.yaml', 'layoutVersion: 5\n')
    elif arguments[:2] == ['run', 'build-css']:
        write_file(pathlib.Path.cwd() / 'src/houndarr/static/css/app.built.css', '/* houndarr fixture built css */\nbody{margin:0}\n')
    sys.exit(0)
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
elif command == 'node' and app == 'actualbudget':
    if '-v' in arguments or '--version' in arguments:
        print('v22.24.0')
        sys.exit(0)
    if len(arguments) >= 2 and arguments[0] == '-e':
        _ab_code = arguments[1]
        _ab_argv = arguments[2:]
        if 'process.stdout.write' in _ab_code and 'process.versions.node' in _ab_code:
            sys.stdout.write('22.24.0')
            sys.exit(0)
        _ab_m = re.search(r"Number\(process\.versions\.node\.split\('\.'\)\[0\]\)\s*!==\s*(\d+)", _ab_code)
        if _ab_m:
            sys.exit(0 if int(_ab_m.group(1), 10) == 22 else 1)
        for _ab_dep in ('better-sqlite3', 'argon2', 'bcrypt'):
            if f'"{_ab_dep}"' in _ab_code or f"'{_ab_dep}'" in _ab_code:
                if not _ab_argv or not _ab_argv[0].endswith('/node_modules/@actual-app/sync-server'):
                    sys.exit(94)
                if _ab_dep == 'better-sqlite3' and (':memory:' not in _ab_code or '.prepare(' not in _ab_code):
                    sys.exit(95)
                sys.exit(0)
    sys.exit(0)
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
elif command in ('sudo', 'runuser', 'su') and app == 'copyparty' and '--ah-gen' in arguments:
    _cp_secret = sys.stdin.readline().rstrip('\r\n')
    _cp_conf = arguments[arguments.index('-c') + 1] if '-c' in arguments and arguments.index('-c') + 1 < len(arguments) else ''
    _cp_alg, _cp_salt = '', ''
    if _cp_conf and pathlib.Path(_cp_conf).is_file():
        for _cp_line in pathlib.Path(_cp_conf).read_text(errors='replace').splitlines():
            _cp_s = _cp_line.strip()
            if _cp_s.startswith('ah-alg:'):
                _cp_alg = _cp_s.split(':', 1)[1].strip()
            elif _cp_s.startswith('ah-salt:'):
                _cp_salt = _cp_s.split(':', 1)[1].strip()
    if not _cp_secret or not _cp_alg or _cp_alg == 'none' or not _cp_salt:
        sys.exit(1)
    _cp_digest = hashlib.sha512((_cp_alg + ':' + _cp_salt + ':' + _cp_secret).encode('utf-8')).digest()[:24]
    print('+' + base64.urlsafe_b64encode(_cp_digest).decode('ascii'))
    sys.exit(0)
elif command in ('sudo', 'runuser', 'su') and app == 'readeck':
    if '--' in arguments:
        _rd_inner = arguments[arguments.index('--') + 1:]
        if _rd_inner:
            os.execvp(_rd_inner[0], _rd_inner)
    sys.exit(1)
elif command in ('sudo', 'runuser', 'su') and app == 'actualbudget':
    if '--' in arguments:
        _ab_inner = arguments[arguments.index('--') + 1:]
        if _ab_inner:
            os.execvp(_ab_inner[0], _ab_inner)
    sys.exit(0)
elif command in ('sudo', 'runuser', 'su') and app == 'mumble':
    if '--' in arguments:
        _mb_inner = arguments[arguments.index('--') + 1:]
        if _mb_inner and pathlib.Path(_mb_inner[0]).name == 'env':
            _mb_inner = _mb_inner[1:]
            while _mb_inner and (_mb_inner[0].startswith('-') or '=' in _mb_inner[0]):
                _mb_inner = _mb_inner[1:]
        if _mb_inner:
            os.execvp(_mb_inner[0], _mb_inner)
    sys.exit(1)
elif command in ('sudo', 'runuser', 'su') and app == 'glance':
    if '--' in arguments:
        _gl_inner = arguments[arguments.index('--') + 1:]
        if _gl_inner:
            os.execvp(_gl_inner[0], _gl_inner)
    sys.exit(0)
elif app == 'opengist' and command == 'runuser':
    _og_sub = arguments[arguments.index('--') + 1:] if '--' in arguments else []
    if not _og_sub:
        sys.exit(1)
    os.execvp(_og_sub[0], _og_sub)
elif command in ('sudo', 'runuser', 'su') and app == 'houndarr':
    if '--' in arguments:
        _hd_inner = arguments[arguments.index('--') + 1:]
        if _hd_inner:
            os.execvp(_hd_inner[0], _hd_inner)
    sys.exit(0)
elif command in ('sudo', 'runuser', 'su') and app == 'changedetection':
    if '--' in arguments:
        _cd_inner = arguments[arguments.index('--') + 1:]
        if not _cd_inner or pathlib.Path(_cd_inner[0]).name == 'kill':
            sys.exit(0)
        _cd_env = None
        if pathlib.Path(_cd_inner[0]).name == 'env':
            _cd_rest = _cd_inner[1:]
            _cd_scrub = False
            if _cd_rest and _cd_rest[0] == '-i':
                _cd_scrub = True
                _cd_rest = _cd_rest[1:]
            _cd_env = {} if _cd_scrub else dict(os.environ)
            while _cd_rest and '=' in _cd_rest[0] and not _cd_rest[0].startswith('/'):
                _cd_ek, _cd_ev = _cd_rest[0].split('=', 1)
                _cd_env[_cd_ek] = _cd_ev
                _cd_rest = _cd_rest[1:]
            _cd_inner = _cd_rest
        if not _cd_inner or pathlib.Path(_cd_inner[0]).name == 'kill':
            sys.exit(0)
        if _cd_env is not None:
            os.execvpe(_cd_inner[0], _cd_inner, _cd_env)
        os.execvp(_cd_inner[0], _cd_inner)
    sys.exit(0)
elif app == 'bitmagnet' and command in ('sudo', 'runuser', 'su'):
    _bm_user = arguments[arguments.index('-u') + 1] if '-u' in arguments and arguments.index('-u') + 1 < len(arguments) else ''
    _bm_inner = arguments[arguments.index('--') + 1:] if '--' in arguments else []
    if _bm_inner and pathlib.Path(_bm_inner[0]).name == 'env':
        _bm_inner = _bm_inner[1:]
        while _bm_inner and (_bm_inner[0].startswith('-') or '=' in _bm_inner[0]):
            _bm_inner = _bm_inner[1:]
    if _bm_user == 'postgres' and _bm_inner and pathlib.Path(_bm_inner[0]).name == 'psql':
        _bm_joined = ' '.join(_bm_inner)
        _bm_stdin = '' if ('-c' in _bm_inner or any(_a.startswith('--command=') for _a in _bm_inner)) else sys.stdin.read()
        _bm_pg_path = root / 'bitmagnet-pg-state.json'
        _bm_pg = json.loads(_bm_pg_path.read_text()) if _bm_pg_path.exists() else {'databases': {}, 'roles': {}}
        if 'SELECT 1' in _bm_joined and 'FROM ' not in _bm_joined:
            if not (root / 'active-postgresql.service').exists():
                sys.stderr.write('psql: server not accepting connections\n')
                sys.exit(2)
            print('1')
            sys.exit(0)
        if 'SHOW port' in _bm_joined:
            print('5432')
            sys.exit(0)
        if 'SHOW server_version_num' in _bm_joined:
            print('160004')
            sys.exit(0)
        if 'SHOW data_directory' in _bm_joined:
            print(str(root / 'var/lib/postgresql/16/main'))
            sys.exit(0)
        if 'SHOW max_wal_size' in _bm_joined:
            print('1GB')
            sys.exit(0)
        if 'FROM pg_roles' in _bm_joined and "rolname = 'bitmagnet'" in _bm_joined:
            if 'bitmagnet' in _bm_pg['roles']:
                print('1')
            sys.exit(0)
        if 'FROM pg_database' in _bm_joined and "datname = 'bitmagnet'" in _bm_joined:
            if 'bitmagnet' in _bm_pg['databases']:
                print('1')
            sys.exit(0)
        if 'SELECT COALESCE((SELECT r.rolname FROM pg_database d JOIN pg_roles r ON d.datdba = r.oid' in _bm_stdin:
            _bm_mo = re.search(r"d\.datname = '([A-Za-z0-9_]+)'.*rolname = '([A-Za-z0-9_]+)'", _bm_stdin, re.S)
            _bm_dn = _bm_mo.group(1) if _bm_mo else 'bitmagnet'
            _bm_rn = _bm_mo.group(2) if _bm_mo else 'bitmagnet'
            _bm_de = _bm_pg['databases'].get(_bm_dn)
            _bm_own = _bm_de['owner'] if _bm_de else ''
            _bm_dc = 1 if _bm_de else 0
            _bm_rc = 1 if _bm_rn in _bm_pg['roles'] else 0
            _bm_od = sum(1 for _k, _v in _bm_pg['databases'].items() if _k != _bm_dn and _v.get('owner') == _bm_rn)
            print(f'{_bm_own}|{_bm_dc}|{_bm_rc}|{_bm_od}')
            sys.exit(0)
        if 'SELECT (SELECT count(*) FROM pg_database' in _bm_stdin:
            _bm_mc = re.search(r"datname = '([A-Za-z0-9_]+)'.*rolname = '([A-Za-z0-9_]+)'", _bm_stdin)
            _bm_dn = _bm_mc.group(1) if _bm_mc else 'bitmagnet'
            _bm_rn = _bm_mc.group(2) if _bm_mc else 'bitmagnet'
            print(str((1 if _bm_dn in _bm_pg['databases'] else 0) + (1 if _bm_rn in _bm_pg['roles'] else 0)))
            sys.exit(0)
        _bm_mr = re.search(r"CREATE ROLE ([A-Za-z0-9_]+) LOGIN PASSWORD '([^']+)'", _bm_stdin)
        if _bm_mr:
            _bm_rn, _bm_rp = _bm_mr.group(1), _bm_mr.group(2)
            if _bm_rn in _bm_pg['roles']:
                sys.stderr.write(f'ERROR: role "{_bm_rn}" already exists\n')
                sys.exit(1)
            _bm_pg['roles'][_bm_rn] = {'password': _bm_rp}
        _bm_md = re.search(r'CREATE DATABASE ([A-Za-z0-9_]+) OWNER ([A-Za-z0-9_]+)', _bm_stdin)
        if _bm_md:
            _bm_dn, _bm_own = _bm_md.group(1), _bm_md.group(2)
            if _bm_dn in _bm_pg['databases']:
                sys.stderr.write(f'ERROR: database "{_bm_dn}" already exists\n')
                sys.exit(1)
            _bm_pg['databases'][_bm_dn] = {'owner': _bm_own, 'data': 'fresh-empty', 'schema_version': '20250217000000'}
        _bm_mdd = re.search(r'DROP DATABASE IF EXISTS ([A-Za-z0-9_]+)( WITH \(FORCE\))?;', _bm_stdin)
        if _bm_mdd:
            _bm_pg['databases'].pop(_bm_mdd.group(1), None)
        _bm_mdr = re.search(r'DROP ROLE IF EXISTS ([A-Za-z0-9_]+);', _bm_stdin)
        if _bm_mdr:
            _bm_pg['roles'].pop(_bm_mdr.group(1), None)
        _bm_pg_path.write_text(json.dumps(_bm_pg, sort_keys=True))
        sys.exit(0)
    if _bm_inner:
        os.execvp(_bm_inner[0], _bm_inner)
    sys.exit(0)
elif app == 'pufferpanel' and command in ('sudo', 'runuser', 'su', 'setpriv'):
    if '--' in arguments:
        _pp_sub = arguments[arguments.index('--') + 1:]
        if not _pp_sub:
            sys.exit(1)
        _pp_chk = _pp_sub
        if pathlib.Path(_pp_chk[0]).name == 'env':
            _pp_chk = _pp_chk[1:]
            while _pp_chk and (_pp_chk[0].startswith('-') or '=' in _pp_chk[0]):
                _pp_chk = _pp_chk[1:]
        if (_pp_chk and pathlib.Path(_pp_chk[0]).name == 'kill') or ('os.kill(-1' in ' '.join(_pp_sub)):
            sys.exit(0)
        os.execvp(_pp_sub[0], _pp_sub)
    sys.exit(1)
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
elif app == 'mumble' and command == 'apt-get':
    _mb_sub = next((_a for _a in arguments if _a in ('update', 'install', 'remove', 'purge')), '')
    if failure == 'apt':
        sys.exit(100)
    if _mb_sub == 'update':
        sys.exit(0)
    _mb_pkgs = []
    _mb_skip = False
    for _mb_a in arguments:
        if _mb_skip:
            _mb_skip = False
            continue
        if _mb_a in ('-o', '--option', '-t', '--target-release', '--default-release', '-c', '--config-file'):
            _mb_skip = True
            continue
        if _mb_a.startswith('-') or _mb_a == _mb_sub:
            continue
        _mb_pkgs.append(_mb_a)
    _mb_state_path = root / 'mumble-apt-state.json'
    _mb_state = json.loads(_mb_state_path.read_text()) if _mb_state_path.exists() else {}
    if _mb_sub == 'install':
        _mb_force_confmiss = any('--force-confmiss' in _a for _a in arguments)
        for _mb_spec in _mb_pkgs:
            _mb_pkg, _mb_sep, _mb_req = _mb_spec.partition('=')
            if _mb_pkg != 'mumble-server':
                continue
            _mb_ver = _mb_req if _mb_sep else version
            _mb_prev = _mb_state.get('status', '')
            _mb_unpack_ini = (_mb_prev == '') or _mb_force_confmiss
            (root / 'var/lib/mumble-server').mkdir(parents=True, exist_ok=True)
            (root / 'var/log/mumble-server').mkdir(parents=True, exist_ok=True)
            _mb_acc_path = root / 'mumble-accounts.json'
            _mb_acc = json.loads(_mb_acc_path.read_text()) if _mb_acc_path.exists() else {'users': {}, 'groups': {}}
            _mb_acc['groups'].setdefault('mumble-server', {'gid': 999})
            _mb_acc['users'].setdefault('mumble-server', {'uid': 999, 'gid': 999, 'group': 'mumble-server', 'home': str(root / 'var/lib/mumble-server')})
            _mb_acc_path.write_text(json.dumps(_mb_acc, sort_keys=True))
            _mb_ini = root / 'etc/mumble/mumble-server.ini'
            _mb_ini.parent.mkdir(parents=True, exist_ok=True)
            if not _mb_ini.exists() and _mb_unpack_ini:
                write_file(
                    _mb_ini,
                    '; Mumble Server 1.5 configuration (fixture Debian 13 layout)\n'
                    'database=\n'
                    ';dbus=session\n'
                    'ice="tcp -h 127.0.0.1 -p 6502"\n'
                    ';icesecretread=\n'
                    'icesecretwrite=\n'
                    ';grpc="127.0.0.1:50051"\n'
                    ';logfile=mumble-server.log\n'
                    ';pidfile=/run/mumble-server/mumble-server.pid\n'
                    'welcometext="<br />Welcome to this server running <b>Mumble</b>.<br />Enjoy your stay!<br />"\n'
                    'port=64738\n'
                    ';host=\n'
                    'serverpassword=\n'
                    'users=100\n'
                    'allowping=true\n'
                    ';uname=\n\n'
                    '[Ice]\n'
                    'Ice.Warn.UnknownProperties=1\n'
                    'Ice.MessageSizeMax=65536\n',
                )
                _mb_ini.chmod(0o640)
            _mb_unit = root / 'usr/lib/systemd/system/mumble-server.service'
            _mb_bin = root / 'usr/bin/mumble-server'
            write_file(
                _mb_unit,
                '[Unit]\nDescription=Mumble server\n[Service]\n'
                f'ExecStart={_mb_bin} -ini {_mb_ini} -fg\n'
                'User=mumble-server\nGroup=mumble-server\n'
                '[Install]\nWantedBy=multi-user.target\n',
            )
            install_stub(_mb_bin)
            _mb_state = {'status': 'installed', 'version': _mb_ver, 'files': [str(_mb_ini), str(_mb_unit), str(_mb_bin)]}
            _mb_state_path.write_text(json.dumps(_mb_state, sort_keys=True))
            (root / 'active-mumble-server.service').touch()
            (root / 'enabled-mumble-server.service').touch()
    elif _mb_sub in ('remove', 'purge'):
        for _mb_spec in _mb_pkgs:
            if _mb_spec.partition('=')[0] != 'mumble-server':
                continue
            for _mb_rel in ('usr/bin/mumble-server', 'usr/sbin/murmurd', 'usr/lib/systemd/system/mumble-server.service'):
                (root / _mb_rel).unlink(missing_ok=True)
            if _mb_sub == 'purge':
                _mb_state_path.unlink(missing_ok=True)
            elif _mb_state.get('status'):
                _mb_state['status'] = 'config-files'
                _mb_state_path.write_text(json.dumps(_mb_state, sort_keys=True))
    sys.exit(0)
elif app == 'collabora' and command == 'apt-get':
    if failure == 'apt':
        sys.exit(100)
    _cb_sub = next((_a for _a in arguments if _a in ('update', 'install', 'remove', 'purge')), '')
    if _cb_sub == 'update':
        sys.exit(0)
    _cb_dpkg_opts = []
    _cb_pkgs = []
    _cb_sim = False
    _cb_i = 0
    while _cb_i < len(arguments):
        _cb_a = arguments[_cb_i]
        if _cb_a in ('-s', '--simulate', '--just-print', '--dry-run', '--recon', '--no-act'):
            _cb_sim = True
            _cb_i += 1
            continue
        if _cb_a in ('-o', '--option', '-t', '--target-release', '--default-release', '-c', '--config-file') and _cb_i + 1 < len(arguments):
            _cb_dpkg_opts.append(arguments[_cb_i + 1])
            _cb_i += 2
            continue
        if _cb_a.startswith('-o'):
            _cb_dpkg_opts.append(_cb_a[2:])
            _cb_i += 1
            continue
        if _cb_a.startswith('-') or _cb_a == _cb_sub:
            _cb_i += 1
            continue
        _cb_pkgs.append(_cb_a)
        _cb_i += 1
    _cb_state_path = root / 'collabora-apt-state.json'
    _cb_state = json.loads(_cb_state_path.read_text()) if _cb_state_path.exists() else {'packages': {}}
    _cb_deps = (
        ('collaboraoffice', 'collaboraofficebasis-core, collaboraoffice-ure'),
        ('collaboraofficebasis-core', 'collaboraoffice-ure'),
        ('collaboraoffice-ure', ''),
    )
    if _cb_sub == 'install':
        _cb_is_cool = any(_s.split('=', 1)[0] in ('coolwsd', 'code-brand') for _s in _cb_pkgs)
        if _cb_sim:
            if _cb_is_cool:
                _cb_explicit = {_s.split('=', 1)[0] for _s in _cb_pkgs}
                _cb_cool_ver = next((_s.split('=', 1)[1] for _s in _cb_pkgs if _s.startswith('coolwsd=')), version)
                for _cb_dn, _cb_dd in _cb_deps:
                    if _cb_dn not in _cb_explicit and _cb_state['packages'].get(_cb_dn, {}).get('status') != 'installed':
                        print(f'Inst {_cb_dn} ({_cb_cool_ver} Collabora CODE)')
                print(f'Inst coolwsd ({_cb_cool_ver} Collabora CODE)')
                if 'code-brand' in _cb_explicit:
                    _cb_bv = next((_s.split('=', 1)[1] for _s in _cb_pkgs if _s.startswith('code-brand=')), version)
                    print(f'Inst code-brand ({_cb_bv} Collabora CODE)')
            sys.exit(0)
        _cb_force_confmiss = any('Dpkg::Options::=--force-confmiss' in _o for _o in _cb_dpkg_opts)
        _cb_explicit = {_s.split('=', 1)[0] for _s in _cb_pkgs}
        for _cb_spec in _cb_pkgs:
            _cb_pkg, _cb_sep, _cb_req = _cb_spec.partition('=')
            _cb_ver = _cb_req if _cb_sep else version
            if _cb_pkg == 'coolwsd':
                _cb_prev_st = _cb_state['packages'].get('coolwsd', {}).get('status', 'not-installed')
                _cb_cfg = root / 'etc/coolwsd/coolwsd.xml'
                _cb_cfg.parent.mkdir(parents=True, exist_ok=True)
                _cb_cfg.parent.chmod(0o755)
                if not _cb_cfg.exists() and (_cb_prev_st != 'config-files' or _cb_force_confmiss):
                    _cb_cfg.write_text((root / 'fixture-vendor-coolwsd.xml').read_text(encoding='utf-8'), encoding='utf-8')
                    _cb_cfg.chmod(0o640)
                _cb_pk = root / 'etc/coolwsd/proof_key'
                if not _cb_pk.exists():
                    _cb_pk.write_text('-----BEGIN RSA PRIVATE KEY-----\nMOCK\n-----END RSA PRIVATE KEY-----\n', encoding='utf-8')
                    _cb_pk.chmod(0o600)
                for _cb_rel in ('opt/cool/child-roots', 'opt/cool/cache', 'opt/cool/systemplate', 'var/cache/coolwsd', 'var/log/coolwsd', 'etc/apt/apt.conf.d'):
                    (root / _cb_rel).mkdir(parents=True, exist_ok=True)
                (root / 'etc/apt/apt.conf.d/25coolwsd').write_text('// coolwsd systemplate hook\n', encoding='utf-8')
                _cb_aa = root / 'etc/apparmor.d/local/usr.bin.coolwsd'
                if not _cb_aa.exists():
                    _cb_aa.parent.mkdir(parents=True, exist_ok=True)
                    _cb_aa.write_text('', encoding='utf-8')
                    _cb_aa.chmod(0o644)
                _cb_unit = root / 'usr/lib/systemd/system/coolwsd.service'
                write_file(
                    _cb_unit,
                    '[Unit]\nDescription=Collabora Online WebSocket Daemon\n'
                    '[Service]\n'
                    'ExecStart=/usr/bin/coolwsd --version --o:sys_template_path=/opt/cool/systemplate '
                    '--o:child_root_path=/opt/cool/child-roots --o:file_server_root_path=/usr/share/coolwsd '
                    '--o:cache_files.path=/opt/cool/cache\n'
                    'User=cool\n[Install]\nWantedBy=multi-user.target\n',
                )
                _cb_acc_path = root / 'collabora-accounts.json'
                _cb_acc = json.loads(_cb_acc_path.read_text()) if _cb_acc_path.exists() else {'users': {}, 'groups': {}}
                _cb_acc['groups'].setdefault('cool', {'gid': 998})
                _cb_acc['users'].setdefault('cool', {'uid': 998, 'gid': 998, 'group': 'cool', 'home': str(root / 'opt/cool')})
                _cb_acc_path.write_text(json.dumps(_cb_acc, sort_keys=True))
                _cb_state['packages']['coolwsd'] = {
                    'status': 'installed',
                    'version': _cb_ver,
                    'depends': 'collaboraoffice, collaboraofficebasis-core',
                    'auto': False,
                }
                for _cb_dn, _cb_dd in _cb_deps:
                    if _cb_dn in _cb_explicit:
                        continue
                    _cb_prev_d = _cb_state['packages'].get(_cb_dn)
                    if _cb_prev_d is None or _cb_prev_d.get('status') != 'installed':
                        _cb_state['packages'][_cb_dn] = {'status': 'installed', 'version': _cb_ver, 'depends': _cb_dd, 'auto': True}
                if not (root / 'masked-coolwsd.service').exists():
                    (root / 'active-coolwsd.service').touch()
                (root / 'enabled-coolwsd.service').touch()
            elif _cb_pkg == 'code-brand':
                _cb_state['packages']['code-brand'] = {'status': 'installed', 'version': _cb_ver, 'depends': 'coolwsd', 'auto': False}
            elif _cb_pkg.startswith(('collaboraoffice', 'coolwsd-')):
                _cb_ex = _cb_state['packages'].get(_cb_pkg, {})
                _cb_ex.update({'status': 'installed', 'version': _cb_ver, 'auto': False})
                _cb_state['packages'][_cb_pkg] = _cb_ex
        _cb_state_path.write_text(json.dumps(_cb_state, sort_keys=True))
    elif _cb_sub in ('remove', 'purge'):
        for _cb_spec in _cb_pkgs:
            _cb_pkg = _cb_spec.split('=', 1)[0]
            if _cb_pkg not in _cb_state['packages']:
                sys.stderr.write(f'E: Unable to locate package {_cb_pkg}\n')
                sys.exit(100)
        for _cb_spec in _cb_pkgs:
            _cb_pkg = _cb_spec.split('=', 1)[0]
            if _cb_pkg == 'coolwsd':
                (root / 'usr/lib/systemd/system/coolwsd.service').unlink(missing_ok=True)
            if _cb_sub == 'purge':
                _cb_state['packages'].pop(_cb_pkg, None)
                if _cb_pkg == 'coolwsd':
                    shutil.rmtree(root / 'etc/coolwsd', ignore_errors=True)
            else:
                if _cb_pkg == 'coolwsd':
                    _cb_state['packages']['coolwsd']['status'] = 'config-files'
                else:
                    _cb_state['packages'].pop(_cb_pkg, None)
        _cb_state_path.write_text(json.dumps(_cb_state, sort_keys=True))
    sys.exit(0)
elif app == 'stirling-pdf' and command == 'apt-get':
    if failure == 'apt':
        sys.exit(100)
    _sp_st_path = root / 'stirling-pdf-state.json'
    _sp_st = json.loads(_sp_st_path.read_text()) if _sp_st_path.exists() else {}
    if 'install' in arguments:
        if 'tesseract-ocr' in arguments:
            _sp_td = root / 'usr/share/tesseract-ocr/5/tessdata'
            _sp_td.mkdir(parents=True, exist_ok=True)
            for _sp_d in (root / 'usr', root / 'usr/share', root / 'usr/share/tesseract-ocr', root / 'usr/share/tesseract-ocr/5', _sp_td):
                _sp_d.chmod(0o755)
        if 'temurin-25-jre' in arguments:
            _sp_st['installed_jre_pkg'] = 'temurin-25-jre'
            _sp_st_path.write_text(json.dumps(_sp_st, sort_keys=True))
            _sp_java = root / 'usr/lib/jvm/temurin-25-jre-amd64/bin/java'
            _sp_java.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(root / 'host-command', _sp_java)
            _sp_java.chmod(0o755)
            for _sp_d in (
                root,
                root / 'usr',
                root / 'usr/bin',
                root / 'usr/lib',
                root / 'usr/lib/jvm',
                root / 'usr/lib/jvm/temurin-25-jre-amd64',
                root / 'usr/lib/jvm/temurin-25-jre-amd64/bin',
            ):
                _sp_d.mkdir(parents=True, exist_ok=True)
                _sp_d.chmod(0o755)
            _sp_sys_java = root / 'usr/bin/java'
            if _sp_sys_java.exists() or _sp_sys_java.is_symlink():
                _sp_sys_java.unlink()
            _sp_sys_java.symlink_to(_sp_java)
    elif 'purge' in arguments and 'temurin-25-jre' in arguments:
        if any(_a in ('-s', '--simulate', '--dry-run') for _a in arguments):
            print('NOTE: This is only a simulation!')
            print('The following packages will be REMOVED:')
            print('  temurin-25-jre*')
            print('Purg temurin-25-jre [25.0.1+8-1]')
            sys.exit(0)
        _sp_st.pop('installed_jre_pkg', None)
        _sp_st_path.write_text(json.dumps(_sp_st, sort_keys=True))
    sys.exit(0)
elif app == 'bitmagnet' and command == 'apt-get':
    if failure == 'apt':
        sys.exit(100)
    _bm_sub = next((_a for _a in arguments if _a in ('update', 'install', 'remove', 'purge')), '')
    if _bm_sub == 'update':
        sys.exit(0)
    _bm_pkgs = []
    _bm_skip = False
    for _bm_a in arguments:
        if _bm_skip:
            _bm_skip = False
            continue
        if _bm_a in ('-o', '--option', '-t', '--target-release', '--default-release', '-c', '--config-file'):
            _bm_skip = True
            continue
        if _bm_a.startswith('-') or _bm_a == _bm_sub:
            continue
        _bm_pkgs.append(_bm_a.split('=', 1)[0])
    _bm_apt_path = root / 'bitmagnet-apt-state.json'
    _bm_apt = json.loads(_bm_apt_path.read_text()) if _bm_apt_path.exists() else {'packages': {}}
    if _bm_sub == 'install':
        for _bm_p in _bm_pkgs:
            _bm_ver = '6.0-1' if _bm_p == 'python3-yaml' else ('16+257' if _bm_p.startswith('postgresql') else '1.0-1')
            _bm_apt['packages'][_bm_p] = {'status': 'installed', 'version': _bm_ver}
            if _bm_p == 'postgresql':
                _bm_apt['packages']['postgresql-16'] = {'status': 'installed', 'version': '16.4-1'}
        _bm_apt_path.write_text(json.dumps(_bm_apt, sort_keys=True))
    elif _bm_sub in ('remove', 'purge'):
        for _bm_p in _bm_pkgs:
            _bm_apt['packages'].pop(_bm_p, None)
        _bm_apt_path.write_text(json.dumps(_bm_apt, sort_keys=True))
    sys.exit(0)
elif app == 'pufferpanel' and command == 'apt-get':
    import sqlite3 as _pp_sql
    if failure == 'apt':
        sys.exit(100)
    _pp_sub = next((_a for _a in arguments if _a in ('update', 'install', 'remove', 'purge')), '')
    if _pp_sub == 'update':
        sys.exit(0)
    _pp_dp_path = root / 'pufferpanel-dpkg-state.json'
    _pp_dpkg = json.loads(_pp_dp_path.read_text(encoding='utf-8')) if _pp_dp_path.exists() else {}
    if _pp_sub == 'install':
        _pp_debs = [_a for _a in arguments if _a.endswith('.deb')]
        sys.path.insert(0, '__AF_TESTS_DIR__')
        from installer_test_helpers import dpkg_compare_versions_exit_code as _pp_cmp
        for _pp_deb in _pp_debs:
            _pp_meta = json.loads(pathlib.Path(_pp_deb).read_text(encoding='utf-8'))
            _pp_pkg, _pp_ver = _pp_meta['Package'], _pp_meta['Version']
            _pp_prev = _pp_dpkg.get(_pp_pkg)
            if _pp_prev and _pp_prev.get('status') == 'installed' and _pp_prev.get('version'):
                _pp_pv = _pp_prev['version']
                if _pp_cmp(['--compare-versions', _pp_ver, 'eq', _pp_pv]) == 0 and '--reinstall' not in arguments:
                    sys.stderr.write(f'E: Package {_pp_pkg} ({_pp_ver}) is already installed without --reinstall.\n')
                    sys.exit(1)
                if _pp_cmp(['--compare-versions', _pp_ver, 'lt', _pp_pv]) == 0 and '--allow-downgrades' not in arguments:
                    sys.stderr.write(f'E: Downgrade ({_pp_pv} -> {_pp_ver}) without --allow-downgrades.\n')
                    sys.exit(1)
            for _pp_d in ('etc/pufferpanel', 'var/lib/pufferpanel', 'var/log/pufferpanel', 'var/www/pufferpanel'):
                (root / _pp_d).mkdir(parents=True, exist_ok=True)
            _pp_cfg_f = root / 'etc/pufferpanel/config.json'
            if not _pp_cfg_f.exists():
                _pp_cfg_f.write_text(json.dumps({'web': {'host': '0.0.0.0:8080'}}), encoding='utf-8')
            install_stub(root / 'usr/sbin/pufferpanel')
            write_file(
                root / 'usr/lib/systemd/system/pufferpanel.service',
                '[Unit]\nDescription=PufferPanel\n[Service]\nUser=pufferpanel\nGroup=pufferpanel\n'
                f'ExecStart={root / "usr/sbin/pufferpanel"} run\n[Install]\nWantedBy=multi-user.target\n',
            )
            _pp_db = root / 'var/lib/pufferpanel/database.db'
            _pp_db.parent.mkdir(parents=True, exist_ok=True)
            if os.environ.get('PUFFER_PANEL_ENABLE', '').strip().lower() == 'false':
                if not _pp_db.exists():
                    _pp_db.touch()
            else:
                _pp_c = _pp_sql.connect(str(_pp_db))
                _pp_c.executescript(
                    'CREATE TABLE IF NOT EXISTS users (id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL UNIQUE, email TEXT NOT NULL UNIQUE, password TEXT NOT NULL, otp_secret TEXT DEFAULT "", otp_active INTEGER NOT NULL DEFAULT 0, allow_passwordless_login INTEGER NOT NULL DEFAULT 1, created_at TEXT, updated_at TEXT);'
                    'CREATE TABLE IF NOT EXISTS permissions (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER, client_id INTEGER, server_identifier TEXT, scopes TEXT NOT NULL DEFAULT "");'
                    'CREATE TABLE IF NOT EXISTS sessions (id INTEGER PRIMARY KEY AUTOINCREMENT, token TEXT NOT NULL UNIQUE, expiration_time TEXT NOT NULL, user_id INTEGER, client_id INTEGER, server_identifier TEXT);'
                    'CREATE TABLE IF NOT EXISTS schema_meta (key TEXT PRIMARY KEY, value TEXT);'
                )
                _pp_c.execute("INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('ver', ?)", (_pp_ver,))
                _pp_c.commit()
                _pp_c.close()
            _pp_dpkg[_pp_pkg] = {'status': 'installed', 'version': _pp_ver}
            _pp_dp_path.write_text(json.dumps(_pp_dpkg, sort_keys=True), encoding='utf-8')
        sys.exit(0)
    elif _pp_sub in ('remove', 'purge'):
        if 'pufferpanel' in arguments and 'pufferpanel' in _pp_dpkg:
            (root / 'usr/sbin/pufferpanel').unlink(missing_ok=True)
            (root / 'usr/lib/systemd/system/pufferpanel.service').unlink(missing_ok=True)
            if _pp_sub == 'purge':
                _pp_dpkg.pop('pufferpanel', None)
                for _pp_d in ('etc/pufferpanel', 'var/log/pufferpanel', 'var/lib/pufferpanel', 'var/www/pufferpanel'):
                    _pp_t = root / _pp_d
                    if _pp_t.is_symlink():
                        _pp_t.unlink()
                    elif _pp_t.exists():
                        shutil.rmtree(_pp_t, ignore_errors=True)
                _pp_ap = root / 'pufferpanel-accounts.json'
                if _pp_ap.exists():
                    _pp_ac = json.loads(_pp_ap.read_text(encoding='utf-8'))
                    _pp_ac.get('users', {}).pop('pufferpanel', None)
                    _pp_ac.get('groups', {}).pop('pufferpanel', None)
                    _pp_ap.write_text(json.dumps(_pp_ac, sort_keys=True), encoding='utf-8')
            else:
                _pp_dpkg['pufferpanel']['status'] = 'config-files'
            _pp_dp_path.write_text(json.dumps(_pp_dpkg, sort_keys=True), encoding='utf-8')
        sys.exit(0)
    sys.exit(0)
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
    if app == 'dagu' and '-s' in arguments:
        sys.exit(1)
    # App tests fake another host architecture by replacing the first copy of this exact line, so keep it the only one.
    print('amd64' if '--print-architecture' in arguments else '')
elif app == 'pufferpanel' and command == 'dpkg-deb':
    if len(arguments) >= 3 and arguments[0] == '-f':
        _pp_meta = json.loads(pathlib.Path(arguments[1]).read_text(encoding='utf-8'))
        _pp_val = _pp_meta.get(arguments[2], '')
        if _pp_val:
            print(_pp_val)
        sys.exit(0)
    sys.exit(1)
elif command == 'dpkg-deb': print(version)
elif app == 'collabora' and command == 'apt-cache':
    if arguments and arguments[0] == 'madison':
        _cb_repo = os.environ.get('AF_COLLABORA_REPO_URI', 'https://www.collaboraoffice.com/repos/CollaboraOnline/CODE-deb').rstrip('/')
        _cb_state_path = root / 'collabora-apt-state.json'
        _cb_pkgs_st = json.loads(_cb_state_path.read_text()).get('packages', {}) if _cb_state_path.exists() else {}
        _cb_target = os.environ.get('AF_TARGET_VERSION', '').strip()
        _cb_known = {'coolwsd', 'code-brand', 'collaboraoffice', 'collaboraofficebasis-core', 'collaboraoffice-ure'}
        for _cb_p in arguments[1:]:
            if _cb_p.startswith('-'):
                continue
            if _cb_p in _cb_known or (_cb_p.startswith(('collaboraoffice', 'coolwsd-')) and _cb_p in _cb_pkgs_st):
                _cb_vers = [version]
                if _cb_target and _cb_target not in _cb_vers:
                    _cb_vers.append(_cb_target)
                for _cb_v in _cb_vers:
                    print(f'{_cb_p:>30} | {_cb_v} | {_cb_repo} ./ Packages')
    sys.exit(0)
elif app == 'stirling-pdf' and command == 'apt-cache':
    if len(arguments) >= 2 and arguments[0] == 'policy':
        _sp_pkg = arguments[1]
        if _sp_pkg == 'temurin-25-jre':
            _sp_cand = '25.0.1+8-1' if (root / 'etc/apt/sources.list.d/adoptium.sources').is_file() else '(none)'
        elif _sp_pkg in ('ocrmypdf', 'pngquant', 'unpaper'):
            _sp_cand = '1.0-mock'
        else:
            _sp_cand = '(none)'
        print(f'{_sp_pkg}:\n  Installed: (none)\n  Candidate: {_sp_cand}')
    elif len(arguments) >= 2 and arguments[0] == 'rdepends':
        print(arguments[-1])
        print('Reverse Depends:')
    sys.exit(0)
elif command == 'apt-cache':
    if len(arguments) >= 2 and arguments[0] == 'policy' and arguments[1].split(':', 1)[0] in ('libvips42t64', 'libvips42'):
        print(arguments[1].split(':', 1)[0] + ':\n  Installed: (none)\n  Candidate: 8.16.1-1')
    elif app == 'komga' and len(arguments) >= 2 and arguments[0] == 'policy' and arguments[1] in ('openjdk-21-jre-headless', 'openjdk-17-jre-headless'):
        print(arguments[1] + ':\n  Installed: (none)\n  Candidate: 21.0.6+7-1')
elif app == 'mumble' and command == 'dpkg-query':
    _mb_state_path = root / 'mumble-apt-state.json'
    _mb_state = json.loads(_mb_state_path.read_text()) if _mb_state_path.exists() else {}
    if '-L' in arguments:
        _mb_pkg = arguments[-1] if arguments else ''
        if _mb_pkg == 'mumble-server' and _mb_state.get('status') == 'installed':
            for _mb_f in _mb_state.get('files', []):
                print(_mb_f)
            sys.exit(0)
        sys.exit(1)
    if '-W' in arguments:
        _mb_pkg = next((_a for _a in reversed(arguments) if not _a.startswith('-')), '')
        if _mb_pkg != 'mumble-server' or not _mb_state.get('status'):
            sys.exit(1)
        _mb_st, _mb_ver = _mb_state['status'], _mb_state['version']
        if any('db:Status-Status' in _a for _a in arguments):
            print(f'{_mb_st} {_mb_ver}')
        else:
            print(_mb_ver)
        sys.exit(0)
    sys.exit(0)
elif app == 'collabora' and command == 'dpkg-query':
    import fnmatch as _cb_fnmatch
    _cb_state_path = root / 'collabora-apt-state.json'
    _cb_pkgs_st = json.loads(_cb_state_path.read_text()).get('packages', {}) if _cb_state_path.exists() else {}
    if '-W' in arguments:
        _cb_fmt = '${Package}\t${Version}\n'
        _cb_pats = []
        _cb_i = 0
        while _cb_i < len(arguments):
            _cb_a = arguments[_cb_i]
            if _cb_a == '-W':
                _cb_i += 1
            elif _cb_a.startswith('-f='):
                _cb_fmt = _cb_a[3:]
                _cb_i += 1
            elif _cb_a in ('-f', '--showformat') and _cb_i + 1 < len(arguments):
                _cb_fmt = arguments[_cb_i + 1]
                _cb_i += 2
            elif _cb_a.startswith('-'):
                _cb_i += 1
            else:
                _cb_pats.append(_cb_a)
                _cb_i += 1
        if not _cb_pats:
            _cb_matched = sorted(_cb_pkgs_st.keys())
        else:
            _cb_matched = []
            for _cb_pat in _cb_pats:
                for _cb_p in sorted(_cb_pkgs_st.keys()):
                    if _cb_fnmatch.fnmatchcase(_cb_p, _cb_pat) and _cb_p not in _cb_matched:
                        _cb_matched.append(_cb_p)
            if not _cb_matched:
                sys.exit(1)
        for _cb_p in _cb_matched:
            _cb_info = _cb_pkgs_st[_cb_p]
            _cb_out = _cb_fmt.replace('\\n', '\n').replace('\\t', '\t')
            for _cb_k, _cb_v in (
                ('${db:Status-Status}', _cb_info.get('status', 'not-installed')),
                ('${Status}', f"install ok {_cb_info.get('status', 'not-installed')}"),
                ('${Package}', _cb_p),
                ('${Version}', _cb_info.get('version', '')),
                ('${Depends}', _cb_info.get('depends', '')),
                ('${Pre-Depends}', _cb_info.get('pre_depends', '')),
                ('${Provides}', _cb_info.get('provides', '')),
            ):
                _cb_out = _cb_out.replace(_cb_k, _cb_v)
            sys.stdout.write(_cb_out)
        sys.exit(0)
    sys.exit(0)
elif app == 'tuwunel' and command == 'dpkg-query':
    if arguments and arguments[-1].split(':', 1)[0] == 'tuwunel':
        sys.exit(1)
    print(('installed ' if any('db:Status-Status' in argument for argument in arguments) else '') + version)
    sys.exit(0)
elif app == 'stirling-pdf' and command == 'dpkg-query':
    _sp_st_path = root / 'stirling-pdf-state.json'
    _sp_st = json.loads(_sp_st_path.read_text()) if _sp_st_path.exists() else {}
    _sp_target = arguments[-1] if arguments else ''
    _sp_fmt = next((a[3:] for a in arguments if a.startswith('-f=')), '')
    if _sp_target in ('temurin-25-jre', 'temurin-*') and _sp_st.get('installed_jre_pkg') == 'temurin-25-jre':
        if '${Package}' in _sp_fmt or _sp_target == 'temurin-*':
            print('temurin-25-jre\tinstalled')
        else:
            print('installed')
        sys.exit(0)
    sys.exit(1)
elif app == 'bitmagnet' and command == 'dpkg-query':
    import fnmatch as _bm_fnmatch
    _bm_apt_path = root / 'bitmagnet-apt-state.json'
    _bm_pkgs_st = json.loads(_bm_apt_path.read_text()).get('packages', {}) if _bm_apt_path.exists() else {}
    if '-W' in arguments:
        _bm_fmt = '${Package}\t${Version}\n'
        _bm_pats = []
        _bm_i = 0
        while _bm_i < len(arguments):
            _bm_a = arguments[_bm_i]
            if _bm_a == '-W':
                _bm_i += 1
            elif _bm_a.startswith('-f='):
                _bm_fmt = _bm_a[3:]
                _bm_i += 1
            elif _bm_a in ('-f', '--showformat') and _bm_i + 1 < len(arguments):
                _bm_fmt = arguments[_bm_i + 1]
                _bm_i += 2
            elif _bm_a.startswith('-'):
                _bm_i += 1
            else:
                _bm_pats.append(_bm_a)
                _bm_i += 1
        _bm_matched = []
        for _bm_pat in _bm_pats:
            for _bm_p in sorted(_bm_pkgs_st.keys()):
                if _bm_fnmatch.fnmatchcase(_bm_p, _bm_pat) and _bm_p not in _bm_matched:
                    _bm_matched.append(_bm_p)
        if not _bm_matched:
            sys.exit(1)
        for _bm_p in _bm_matched:
            _bm_info = _bm_pkgs_st[_bm_p]
            _bm_st = _bm_info.get('status', 'not-installed')
            _bm_out = _bm_fmt.replace('\\n', '\n').replace('\\t', '\t')
            for _bm_k, _bm_v in (
                ('${db:Status-Status}', _bm_st),
                ('${Status}', f'install ok {_bm_st}'),
                ('${Package}', _bm_p),
                ('${Version}', _bm_info.get('version', '')),
            ):
                _bm_out = _bm_out.replace(_bm_k, _bm_v)
            sys.stdout.write(_bm_out)
        sys.exit(0)
    sys.exit(0)
elif app == 'pufferpanel' and command == 'dpkg-query':
    _pp_dp_path = root / 'pufferpanel-dpkg-state.json'
    _pp_dpkg = json.loads(_pp_dp_path.read_text(encoding='utf-8')) if _pp_dp_path.exists() else {}
    _pp_pkg = next((_a for _a in reversed(arguments) if not _a.startswith('-')), '')
    _pp_info = _pp_dpkg.get(_pp_pkg)
    if not _pp_info:
        sys.exit(1)
    _pp_fmt = '${Package}\t${Version}\n'
    for _pp_i, _pp_a in enumerate(arguments):
        if _pp_a.startswith('-f='):
            _pp_fmt = _pp_a[3:]
        elif _pp_a in ('-f', '--showformat') and _pp_i + 1 < len(arguments):
            _pp_fmt = arguments[_pp_i + 1]
    _pp_st = _pp_info.get('status', 'not-installed')
    _pp_out = _pp_fmt.replace('\\n', '\n').replace('\\t', '\t')
    for _pp_k, _pp_v in (
        ('${db:Status-Status}', _pp_st),
        ('${Status}', f'install ok {_pp_st}'),
        ('${Package}', _pp_pkg),
        ('${Version}', _pp_info.get('version', '')),
    ):
        _pp_out = _pp_out.replace(_pp_k, _pp_v)
    sys.stdout.write(_pp_out)
    sys.exit(0)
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
elif app == 'olivetin' and command in ('id', 'getent', 'useradd', 'userdel', 'groupadd', 'groupdel'):
    _ot_acc_path = root / 'olivetin-accounts.json'
    _ot_acc = json.loads(_ot_acc_path.read_text()) if _ot_acc_path.exists() else {'users': {}, 'groups': {}}
    _ot_users, _ot_groups = _ot_acc['users'], _ot_acc['groups']
    if command == 'useradd':
        _ot_u = arguments[-1]
        _ot_g = arguments[arguments.index('--gid') + 1] if '--gid' in arguments and arguments.index('--gid') + 1 < len(arguments) else _ot_u
        _ot_gid = _ot_groups[_ot_g]['gid'] if _ot_g in _ot_groups else 999
        if _ot_g not in _ot_groups:
            _ot_groups[_ot_g] = {'gid': _ot_gid, 'members': []}
        _ot_users[_ot_u] = {'uid': 999, 'gid': _ot_gid, 'group': _ot_g, 'groups': [_ot_g]}
        _ot_acc_path.write_text(json.dumps(_ot_acc, sort_keys=True))
    elif command == 'userdel':
        _ot_u = arguments[-1]
        _ot_rem = _ot_users.pop(_ot_u, None)
        if _ot_rem is not None and _ot_u in _ot_groups and _ot_groups[_ot_u].get('gid') == _ot_rem.get('gid'):
            if not _ot_groups[_ot_u].get('members') and not any(v.get('gid') == _ot_rem.get('gid') for v in _ot_users.values()):
                _ot_groups.pop(_ot_u, None)
        _ot_acc_path.write_text(json.dumps(_ot_acc, sort_keys=True))
    elif command == 'groupadd':
        _ot_g = arguments[-1]
        _ot_gid = int(arguments[arguments.index('-g') + 1]) if '-g' in arguments and arguments.index('-g') + 1 < len(arguments) else 999
        _ot_groups[_ot_g] = {'gid': _ot_gid, 'members': []}
        _ot_acc_path.write_text(json.dumps(_ot_acc, sort_keys=True))
    elif command == 'groupdel':
        _ot_groups.pop(arguments[-1], None)
        _ot_acc_path.write_text(json.dumps(_ot_acc, sort_keys=True))
    elif command == 'getent':
        _ot_db = arguments[0] if arguments else ''
        if _ot_db == 'passwd':
            if len(arguments) == 1:
                for _ot_un, _ot_r in sorted(_ot_users.items()):
                    print(f"{_ot_un}:x:{_ot_r['uid']}:{_ot_r['gid']}::/var/lib/{_ot_un}:/usr/sbin/nologin")
                sys.exit(0)
            if arguments[1] in _ot_users:
                _ot_r = _ot_users[arguments[1]]
                print(f"{arguments[1]}:x:{_ot_r['uid']}:{_ot_r['gid']}::/var/lib/{arguments[1]}:/usr/sbin/nologin")
                sys.exit(0)
            sys.exit(2)
        elif _ot_db == 'group':
            if len(arguments) == 1:
                for _ot_gn, _ot_r in sorted(_ot_groups.items()):
                    print(f"{_ot_gn}:x:{_ot_r['gid']}:{','.join(_ot_r.get('members', []))}")
                sys.exit(0)
            if arguments[1] in _ot_groups:
                _ot_r = _ot_groups[arguments[1]]
                print(f"{arguments[1]}:x:{_ot_r['gid']}:{','.join(_ot_r.get('members', []))}")
                sys.exit(0)
            sys.exit(2)
        sys.exit(2)
    elif command == 'id':
        _ot_t = arguments[-1] if arguments and not arguments[-1].startswith('-') else ''
        if not _ot_t:
            print('1000')
            sys.exit(0)
        if _ot_t not in _ot_users:
            sys.exit(1)
        _ot_r = _ot_users[_ot_t]
        if '-u' in arguments:
            print(_ot_r['uid'])
        elif '-gn' in arguments:
            print(_ot_r['group'])
        elif '-Gn' in arguments:
            print(' '.join(_ot_r.get('groups', [_ot_r['group']])))
        else:
            print(f"uid={_ot_r['uid']}({_ot_t}) gid={_ot_r['gid']}({_ot_r['group']})")
    sys.exit(0)
elif app == 'homebox' and command in ('id', 'getent', 'useradd', 'userdel', 'groupadd', 'groupdel'):
    _hb_acc_path = root / 'homebox-accounts.json'
    _hb_acc = json.loads(_hb_acc_path.read_text()) if _hb_acc_path.exists() else {'users': {}, 'groups': {}}
    _hb_users, _hb_groups = _hb_acc['users'], _hb_acc['groups']
    if command == 'useradd':
        _hb_u = arguments[-1]
        _hb_g = arguments[arguments.index('--gid') + 1] if '--gid' in arguments and arguments.index('--gid') + 1 < len(arguments) else _hb_u
        _hb_shell = arguments[arguments.index('--shell') + 1] if '--shell' in arguments and arguments.index('--shell') + 1 < len(arguments) else (arguments[arguments.index('-s') + 1] if '-s' in arguments and arguments.index('-s') + 1 < len(arguments) else '/sbin/nologin')
        _hb_home = arguments[arguments.index('--home-dir') + 1] if '--home-dir' in arguments and arguments.index('--home-dir') + 1 < len(arguments) else f'/var/lib/{_hb_u}'
        _hb_gid = _hb_groups[_hb_g]['gid'] if _hb_g in _hb_groups else 999
        if _hb_g not in _hb_groups:
            _hb_groups[_hb_g] = {'gid': _hb_gid, 'members': []}
        _hb_users[_hb_u] = {'uid': 999, 'gid': _hb_gid, 'group': _hb_g, 'groups': [_hb_g], 'home': _hb_home, 'shell': _hb_shell}
        _hb_acc_path.write_text(json.dumps(_hb_acc, sort_keys=True))
    elif command == 'userdel':
        _hb_u = arguments[-1]
        _hb_rem = _hb_users.pop(_hb_u, None)
        if _hb_rem is not None and _hb_u in _hb_groups and _hb_groups[_hb_u].get('gid') == _hb_rem.get('gid'):
            if not _hb_groups[_hb_u].get('members') and not any(v.get('gid') == _hb_rem.get('gid') for v in _hb_users.values()):
                _hb_groups.pop(_hb_u, None)
        _hb_acc_path.write_text(json.dumps(_hb_acc, sort_keys=True))
    elif command == 'groupadd':
        _hb_g = arguments[-1]
        _hb_gid = int(arguments[arguments.index('-g') + 1]) if '-g' in arguments and arguments.index('-g') + 1 < len(arguments) else 999
        _hb_groups[_hb_g] = {'gid': _hb_gid, 'members': []}
        _hb_acc_path.write_text(json.dumps(_hb_acc, sort_keys=True))
    elif command == 'groupdel':
        _hb_groups.pop(arguments[-1], None)
        _hb_acc_path.write_text(json.dumps(_hb_acc, sort_keys=True))
    elif command == 'getent':
        _hb_db = arguments[0] if arguments else ''
        if _hb_db == 'passwd':
            if len(arguments) == 1:
                for _hb_un, _hb_r in sorted(_hb_users.items()):
                    print(f"{_hb_un}:x:{_hb_r['uid']}:{_hb_r['gid']}::{_hb_r.get('home', '/var/lib/' + _hb_un)}:{_hb_r.get('shell', '/sbin/nologin')}")
                sys.exit(0)
            if arguments[1] in _hb_users:
                _hb_r = _hb_users[arguments[1]]
                print(f"{arguments[1]}:x:{_hb_r['uid']}:{_hb_r['gid']}::{_hb_r.get('home', '/var/lib/' + arguments[1])}:{_hb_r.get('shell', '/sbin/nologin')}")
                sys.exit(0)
            sys.exit(2)
        elif _hb_db == 'group':
            if len(arguments) == 1:
                for _hb_gn, _hb_r in sorted(_hb_groups.items()):
                    print(f"{_hb_gn}:x:{_hb_r['gid']}:{','.join(_hb_r.get('members', []))}")
                sys.exit(0)
            if arguments[1] in _hb_groups:
                _hb_r = _hb_groups[arguments[1]]
                print(f"{arguments[1]}:x:{_hb_r['gid']}:{','.join(_hb_r.get('members', []))}")
                sys.exit(0)
            if arguments[1].isdigit():
                _hb_qgid = int(arguments[1], 10)
                for _hb_gn, _hb_r in sorted(_hb_groups.items()):
                    if _hb_r['gid'] == _hb_qgid:
                        print(f"{_hb_gn}:x:{_hb_r['gid']}:{','.join(_hb_r.get('members', []))}")
                        sys.exit(0)
            sys.exit(2)
        sys.exit(2)
    elif command == 'id':
        _hb_t = arguments[-1] if arguments and not arguments[-1].startswith('-') else ''
        if not _hb_t:
            print('0')
            sys.exit(0)
        if _hb_t not in _hb_users:
            sys.exit(1)
        _hb_r = _hb_users[_hb_t]
        if '-u' in arguments:
            print(_hb_r['uid'])
        elif '-g' in arguments:
            print(_hb_r['gid'])
        elif '-G' in arguments:
            print(' '.join(str(_hb_groups.get(_g, {}).get('gid', _hb_r['gid'])) for _g in _hb_r.get('groups', [_hb_r['group']])))
        elif '-gn' in arguments:
            print(_hb_r['group'])
        elif '-Gn' in arguments:
            print(' '.join(_hb_r.get('groups', [_hb_r['group']])))
        else:
            print(f"uid={_hb_r['uid']}({_hb_t}) gid={_hb_r['gid']}({_hb_r['group']})")
    sys.exit(0)
elif app == 'mumble' and command in ('id', 'getent', 'useradd', 'userdel', 'groupdel'):
    _mb_acc_path = root / 'mumble-accounts.json'
    _mb_acc = json.loads(_mb_acc_path.read_text()) if _mb_acc_path.exists() else {'users': {}, 'groups': {}}
    _mb_users, _mb_groups = _mb_acc['users'], _mb_acc['groups']
    if command == 'useradd':
        _mb_u = arguments[-1]
        _mb_home = arguments[arguments.index('--home-dir') + 1] if '--home-dir' in arguments and arguments.index('--home-dir') + 1 < len(arguments) else str(root / 'var/lib/mumble-server')
        _mb_groups.setdefault(_mb_u, {'gid': 999})
        _mb_users[_mb_u] = {'uid': 999, 'gid': _mb_groups[_mb_u]['gid'], 'group': _mb_u, 'home': _mb_home}
        _mb_acc_path.write_text(json.dumps(_mb_acc, sort_keys=True))
    elif command == 'userdel':
        _mb_users.pop(arguments[-1], None)
        _mb_acc_path.write_text(json.dumps(_mb_acc, sort_keys=True))
    elif command == 'groupdel':
        _mb_groups.pop(arguments[-1], None)
        _mb_acc_path.write_text(json.dumps(_mb_acc, sort_keys=True))
    elif command == 'getent':
        _mb_db = arguments[0] if arguments else ''
        _mb_key = arguments[1] if len(arguments) >= 2 else ''
        if _mb_db == 'passwd' and _mb_key in _mb_users:
            _mb_r = _mb_users[_mb_key]
            print(f"{_mb_key}:x:{_mb_r['uid']}:{_mb_r['gid']}::{_mb_r['home']}:/usr/sbin/nologin")
            sys.exit(0)
        if _mb_db == 'group':
            if _mb_key == 'adm':
                print('adm:x:4:')
                sys.exit(0)
            if _mb_key in _mb_groups:
                print(f"{_mb_key}:x:{_mb_groups[_mb_key]['gid']}:")
                sys.exit(0)
        if _mb_db == 'ahosts' and _mb_key == 'localhost':
            print('127.0.0.1       STREAM localhost\n127.0.0.1       DGRAM')
            sys.exit(0)
        sys.exit(2)
    elif command == 'id':
        _mb_t = arguments[-1] if arguments and not arguments[-1].startswith('-') else ''
        if not _mb_t:
            print('0')
            sys.exit(0)
        if _mb_t not in _mb_users:
            sys.exit(1)
        _mb_r = _mb_users[_mb_t]
        if '-u' in arguments:
            print(_mb_r['uid'])
        elif '-gn' in arguments:
            print(_mb_r['group'])
        else:
            print(f"uid={_mb_r['uid']}({_mb_t}) gid={_mb_r['gid']}({_mb_r['group']})")
    sys.exit(0)
elif app == 'glance' and command in ('id', 'getent', 'useradd', 'userdel', 'groupadd', 'groupdel'):
    _gl_acc_path = root / 'glance-accounts.json'
    _gl_acc = json.loads(_gl_acc_path.read_text()) if _gl_acc_path.exists() else {'users': {}, 'groups': {}}
    _gl_users, _gl_groups = _gl_acc['users'], _gl_acc['groups']
    if command == 'useradd':
        _gl_u = arguments[-1]
        _gl_g = arguments[arguments.index('--gid') + 1] if '--gid' in arguments and arguments.index('--gid') + 1 < len(arguments) else _gl_u
        _gl_shell = arguments[arguments.index('--shell') + 1] if '--shell' in arguments and arguments.index('--shell') + 1 < len(arguments) else (arguments[arguments.index('-s') + 1] if '-s' in arguments and arguments.index('-s') + 1 < len(arguments) else '/sbin/nologin')
        _gl_home = arguments[arguments.index('--home-dir') + 1] if '--home-dir' in arguments and arguments.index('--home-dir') + 1 < len(arguments) else f'/var/lib/{_gl_u}'
        _gl_gid = _gl_groups[_gl_g]['gid'] if _gl_g in _gl_groups else 999
        if _gl_g not in _gl_groups:
            _gl_groups[_gl_g] = {'gid': _gl_gid, 'members': []}
        _gl_users[_gl_u] = {'uid': 999, 'gid': _gl_gid, 'group': _gl_g, 'groups': [_gl_g], 'home': _gl_home, 'shell': _gl_shell}
        _gl_acc_path.write_text(json.dumps(_gl_acc, sort_keys=True))
    elif command == 'userdel':
        _gl_u = arguments[-1]
        _gl_rem = _gl_users.pop(_gl_u, None)
        if _gl_rem is not None and _gl_u in _gl_groups and _gl_groups[_gl_u].get('gid') == _gl_rem.get('gid'):
            if not _gl_groups[_gl_u].get('members') and not any(v.get('gid') == _gl_rem.get('gid') for v in _gl_users.values()):
                _gl_groups.pop(_gl_u, None)
        _gl_acc_path.write_text(json.dumps(_gl_acc, sort_keys=True))
    elif command == 'groupadd':
        _gl_g = arguments[-1]
        _gl_gid = int(arguments[arguments.index('-g') + 1]) if '-g' in arguments and arguments.index('-g') + 1 < len(arguments) else 999
        _gl_groups[_gl_g] = {'gid': _gl_gid, 'members': []}
        _gl_acc_path.write_text(json.dumps(_gl_acc, sort_keys=True))
    elif command == 'groupdel':
        _gl_groups.pop(arguments[-1], None)
        _gl_acc_path.write_text(json.dumps(_gl_acc, sort_keys=True))
    elif command == 'getent':
        _gl_db = arguments[0] if arguments else ''
        if _gl_db == 'passwd':
            if len(arguments) == 1:
                for _gl_un, _gl_r in sorted(_gl_users.items()):
                    print(f"{_gl_un}:x:{_gl_r['uid']}:{_gl_r['gid']}::{_gl_r.get('home', '/var/lib/' + _gl_un)}:{_gl_r.get('shell', '/sbin/nologin')}")
                sys.exit(0)
            if arguments[1] in _gl_users:
                _gl_r = _gl_users[arguments[1]]
                print(f"{arguments[1]}:x:{_gl_r['uid']}:{_gl_r['gid']}::{_gl_r.get('home', '/var/lib/' + arguments[1])}:{_gl_r.get('shell', '/sbin/nologin')}")
                sys.exit(0)
            sys.exit(2)
        elif _gl_db == 'group':
            if len(arguments) == 1:
                for _gl_gn, _gl_r in sorted(_gl_groups.items()):
                    print(f"{_gl_gn}:x:{_gl_r['gid']}:{','.join(_gl_r.get('members', []))}")
                sys.exit(0)
            if arguments[1] in _gl_groups:
                _gl_r = _gl_groups[arguments[1]]
                print(f"{arguments[1]}:x:{_gl_r['gid']}:{','.join(_gl_r.get('members', []))}")
                sys.exit(0)
            if arguments[1].isdigit():
                _gl_qgid = int(arguments[1], 10)
                for _gl_gn, _gl_r in sorted(_gl_groups.items()):
                    if _gl_r['gid'] == _gl_qgid:
                        print(f"{_gl_gn}:x:{_gl_r['gid']}:{','.join(_gl_r.get('members', []))}")
                        sys.exit(0)
            sys.exit(2)
        sys.exit(2)
    elif command == 'id':
        _gl_t = arguments[-1] if arguments and not arguments[-1].startswith('-') else ''
        if not _gl_t:
            print('0')
            sys.exit(0)
        if _gl_t not in _gl_users:
            sys.exit(1)
        _gl_r = _gl_users[_gl_t]
        if '-u' in arguments:
            print(_gl_r['uid'])
        elif '-g' in arguments:
            print(_gl_r['gid'])
        elif '-G' in arguments:
            print(' '.join(str(_gl_groups.get(_g, {}).get('gid', _gl_r['gid'])) for _g in _gl_r.get('groups', [_gl_r['group']])))
        elif '-gn' in arguments:
            print(_gl_r['group'])
        elif '-Gn' in arguments:
            print(' '.join(_gl_r.get('groups', [_gl_r['group']])))
        else:
            print(f"uid={_gl_r['uid']}({_gl_t}) gid={_gl_r['gid']}({_gl_r['group']})")
    sys.exit(0)
elif app == 'collabora' and command in ('id', 'getent', 'userdel', 'groupdel'):
    _cb_acc_path = root / 'collabora-accounts.json'
    _cb_acc = json.loads(_cb_acc_path.read_text()) if _cb_acc_path.exists() else {'users': {}, 'groups': {}}
    _cb_users, _cb_groups = _cb_acc['users'], _cb_acc['groups']
    if command == 'userdel':
        _cb_users.pop(arguments[-1], None)
        _cb_acc_path.write_text(json.dumps(_cb_acc, sort_keys=True))
    elif command == 'groupdel':
        _cb_groups.pop(arguments[-1], None)
        _cb_acc_path.write_text(json.dumps(_cb_acc, sort_keys=True))
    elif command == 'getent':
        _cb_db = arguments[0] if arguments else ''
        _cb_key = arguments[1] if len(arguments) >= 2 else ''
        if _cb_db == 'passwd' and _cb_key in _cb_users:
            _cb_r = _cb_users[_cb_key]
            print(f"{_cb_key}:x:{_cb_r['uid']}:{_cb_r['gid']}::{_cb_r.get('home', str(root / 'opt/cool'))}:/usr/sbin/nologin")
            sys.exit(0)
        if _cb_db == 'group' and _cb_key in _cb_groups:
            print(f"{_cb_key}:x:{_cb_groups[_cb_key]['gid']}:")
            sys.exit(0)
        sys.exit(2)
    elif command == 'id':
        _cb_t = arguments[-1] if arguments and not arguments[-1].startswith('-') else ''
        if not _cb_t:
            print('0')
            sys.exit(0)
        if _cb_t not in _cb_users:
            sys.exit(1)
        _cb_r = _cb_users[_cb_t]
        if '-u' in arguments:
            print(_cb_r['uid'])
        elif '-gn' in arguments:
            print(_cb_r['group'])
        else:
            print(f"uid={_cb_r['uid']}({_cb_t}) gid={_cb_r['gid']}({_cb_r['group']})")
    sys.exit(0)
elif app == 'opengist' and command in ('id', 'getent', 'useradd', 'userdel', 'groupadd', 'groupdel'):
    _og_acc_path = root / 'opengist-accounts.json'
    _og_acc = json.loads(_og_acc_path.read_text()) if _og_acc_path.exists() else {'users': {}, 'groups': {}}
    _og_users, _og_groups = _og_acc['users'], _og_acc['groups']
    if command == 'useradd':
        _og_u = arguments[-1]
        _og_g = arguments[arguments.index('--gid') + 1] if '--gid' in arguments and arguments.index('--gid') + 1 < len(arguments) else _og_u
        _og_shell = arguments[arguments.index('--shell') + 1] if '--shell' in arguments and arguments.index('--shell') + 1 < len(arguments) else (arguments[arguments.index('-s') + 1] if '-s' in arguments and arguments.index('-s') + 1 < len(arguments) else '/usr/sbin/nologin')
        _og_home = arguments[arguments.index('--home-dir') + 1] if '--home-dir' in arguments and arguments.index('--home-dir') + 1 < len(arguments) else f'/var/lib/{_og_u}'
        _og_gid = _og_groups[_og_g]['gid'] if _og_g in _og_groups else 999
        if _og_g not in _og_groups:
            _og_groups[_og_g] = {'gid': _og_gid, 'members': []}
        _og_users[_og_u] = {'uid': 999, 'gid': _og_gid, 'group': _og_g, 'groups': [_og_g], 'home': _og_home, 'shell': _og_shell}
        _og_acc_path.write_text(json.dumps(_og_acc, sort_keys=True))
    elif command == 'userdel':
        _og_u = arguments[-1]
        _og_rem = _og_users.pop(_og_u, None)
        if _og_rem is not None and _og_u in _og_groups and _og_groups[_og_u].get('gid') == _og_rem.get('gid'):
            if not _og_groups[_og_u].get('members') and not any(v.get('gid') == _og_rem.get('gid') for v in _og_users.values()):
                _og_groups.pop(_og_u, None)
        _og_acc_path.write_text(json.dumps(_og_acc, sort_keys=True))
    elif command == 'groupadd':
        _og_g = arguments[-1]
        _og_gid = int(arguments[arguments.index('-g') + 1]) if '-g' in arguments and arguments.index('-g') + 1 < len(arguments) else 999
        _og_groups[_og_g] = {'gid': _og_gid, 'members': []}
        _og_acc_path.write_text(json.dumps(_og_acc, sort_keys=True))
    elif command == 'groupdel':
        _og_groups.pop(arguments[-1], None)
        _og_acc_path.write_text(json.dumps(_og_acc, sort_keys=True))
    elif command == 'getent':
        _og_db = arguments[0] if arguments else ''
        if _og_db == 'passwd':
            if len(arguments) == 1:
                for _og_un, _og_r in sorted(_og_users.items()):
                    print(f"{_og_un}:x:{_og_r['uid']}:{_og_r['gid']}::{_og_r.get('home', '/var/lib/' + _og_un)}:{_og_r.get('shell', '/usr/sbin/nologin')}")
                sys.exit(0)
            if arguments[1] in _og_users:
                _og_r = _og_users[arguments[1]]
                print(f"{arguments[1]}:x:{_og_r['uid']}:{_og_r['gid']}::{_og_r.get('home', '/var/lib/' + arguments[1])}:{_og_r.get('shell', '/usr/sbin/nologin')}")
                sys.exit(0)
            sys.exit(2)
        elif _og_db == 'group':
            if len(arguments) == 1:
                for _og_gn, _og_r in sorted(_og_groups.items()):
                    print(f"{_og_gn}:x:{_og_r['gid']}:{','.join(_og_r.get('members', []))}")
                sys.exit(0)
            if arguments[1] in _og_groups:
                _og_r = _og_groups[arguments[1]]
                print(f"{arguments[1]}:x:{_og_r['gid']}:{','.join(_og_r.get('members', []))}")
                sys.exit(0)
            if arguments[1].isdigit():
                _og_qgid = int(arguments[1], 10)
                for _og_gn, _og_r in sorted(_og_groups.items()):
                    if _og_r['gid'] == _og_qgid:
                        print(f"{_og_gn}:x:{_og_r['gid']}:{','.join(_og_r.get('members', []))}")
                        sys.exit(0)
            sys.exit(2)
        sys.exit(2)
    elif command == 'id':
        _og_t = arguments[-1] if arguments and not arguments[-1].startswith('-') else ''
        if not _og_t:
            print('0')
            sys.exit(0)
        if _og_t not in _og_users:
            sys.exit(1)
        _og_r = _og_users[_og_t]
        if '-u' in arguments:
            print(_og_r['uid'])
        elif '-g' in arguments:
            print(_og_r['gid'])
        elif '-G' in arguments:
            print(' '.join(str(_og_groups.get(_g, {}).get('gid', _og_r['gid'])) for _g in _og_r.get('groups', [_og_r['group']])))
        elif '-gn' in arguments:
            print(_og_r['group'])
        elif '-Gn' in arguments:
            print(' '.join(_og_r.get('groups', [_og_r['group']])))
        else:
            print(f"uid={_og_r['uid']}({_og_t}) gid={_og_r['gid']}({_og_r['group']})")
    sys.exit(0)
elif app == 'houndarr' and command in ('id', 'getent', 'useradd', 'userdel', 'groupadd', 'groupdel'):
    _hd_acc_path = root / 'houndarr-accounts.json'
    _hd_acc = json.loads(_hd_acc_path.read_text()) if _hd_acc_path.exists() else {'users': {}, 'groups': {}}
    _hd_users, _hd_groups = _hd_acc['users'], _hd_acc['groups']
    if command == 'useradd':
        _hd_u = arguments[-1]
        _hd_g = arguments[arguments.index('--gid') + 1] if '--gid' in arguments and arguments.index('--gid') + 1 < len(arguments) else _hd_u
        _hd_shell = arguments[arguments.index('--shell') + 1] if '--shell' in arguments and arguments.index('--shell') + 1 < len(arguments) else (arguments[arguments.index('-s') + 1] if '-s' in arguments and arguments.index('-s') + 1 < len(arguments) else '/sbin/nologin')
        _hd_home = arguments[arguments.index('--home-dir') + 1] if '--home-dir' in arguments and arguments.index('--home-dir') + 1 < len(arguments) else f'/var/lib/{_hd_u}'
        _hd_used_uids = {int(v['uid']) for v in _hd_users.values()}
        if _hd_u == 'houndarr' and 998 not in _hd_used_uids:
            _hd_uid = 998
        elif _hd_u == 'houndarr-build' and 997 not in _hd_used_uids:
            _hd_uid = 997
        else:
            _hd_uid = next(_c for _c in range(996, 100, -1) if _c not in _hd_used_uids)
        _hd_gid = _hd_groups[_hd_g]['gid'] if _hd_g in _hd_groups else _hd_uid
        if _hd_g not in _hd_groups:
            _hd_groups[_hd_g] = {'gid': _hd_gid, 'members': []}
        _hd_users[_hd_u] = {'uid': _hd_uid, 'gid': _hd_gid, 'group': _hd_g, 'groups': [_hd_g], 'home': _hd_home, 'shell': _hd_shell}
        _hd_acc_path.write_text(json.dumps(_hd_acc, sort_keys=True))
    elif command == 'userdel':
        _hd_u = arguments[-1]
        _hd_rem = _hd_users.pop(_hd_u, None)
        if _hd_rem is not None and _hd_u in _hd_groups and _hd_groups[_hd_u].get('gid') == _hd_rem.get('gid'):
            if not _hd_groups[_hd_u].get('members') and not any(v.get('gid') == _hd_rem.get('gid') for v in _hd_users.values()):
                _hd_groups.pop(_hd_u, None)
        _hd_acc_path.write_text(json.dumps(_hd_acc, sort_keys=True))
    elif command == 'groupadd':
        _hd_g = arguments[-1]
        _hd_used_gids = {int(v['gid']) for v in _hd_groups.values()}
        _hd_gid = int(arguments[arguments.index('-g') + 1]) if '-g' in arguments and arguments.index('-g') + 1 < len(arguments) else next(_c for _c in range(998, 100, -1) if _c not in _hd_used_gids)
        _hd_groups[_hd_g] = {'gid': _hd_gid, 'members': []}
        _hd_acc_path.write_text(json.dumps(_hd_acc, sort_keys=True))
    elif command == 'groupdel':
        _hd_groups.pop(arguments[-1], None)
        _hd_acc_path.write_text(json.dumps(_hd_acc, sort_keys=True))
    elif command == 'getent':
        _hd_db = arguments[0] if arguments else ''
        if _hd_db == 'passwd':
            if len(arguments) == 1:
                for _hd_un, _hd_r in sorted(_hd_users.items()):
                    print(f"{_hd_un}:x:{_hd_r['uid']}:{_hd_r['gid']}::{_hd_r.get('home', '/var/lib/' + _hd_un)}:{_hd_r.get('shell', '/sbin/nologin')}")
                sys.exit(0)
            if arguments[1] in _hd_users:
                _hd_r = _hd_users[arguments[1]]
                print(f"{arguments[1]}:x:{_hd_r['uid']}:{_hd_r['gid']}::{_hd_r.get('home', '/var/lib/' + arguments[1])}:{_hd_r.get('shell', '/sbin/nologin')}")
                sys.exit(0)
            sys.exit(2)
        elif _hd_db == 'group':
            if len(arguments) == 1:
                for _hd_gn, _hd_r in sorted(_hd_groups.items()):
                    print(f"{_hd_gn}:x:{_hd_r['gid']}:{','.join(_hd_r.get('members', []))}")
                sys.exit(0)
            if arguments[1] in _hd_groups:
                _hd_r = _hd_groups[arguments[1]]
                print(f"{arguments[1]}:x:{_hd_r['gid']}:{','.join(_hd_r.get('members', []))}")
                sys.exit(0)
            if arguments[1].isdigit():
                _hd_qgid = int(arguments[1], 10)
                for _hd_gn, _hd_r in sorted(_hd_groups.items()):
                    if _hd_r['gid'] == _hd_qgid:
                        print(f"{_hd_gn}:x:{_hd_r['gid']}:{','.join(_hd_r.get('members', []))}")
                        sys.exit(0)
            sys.exit(2)
        sys.exit(2)
    elif command == 'id':
        _hd_t = arguments[-1] if arguments and not arguments[-1].startswith('-') else ''
        if not _hd_t:
            print('0')
            sys.exit(0)
        if _hd_t not in _hd_users:
            sys.exit(1)
        _hd_r = _hd_users[_hd_t]
        if '-u' in arguments:
            print(_hd_r['uid'])
        elif '-g' in arguments:
            print(_hd_r['gid'])
        elif '-G' in arguments:
            print(' '.join(str(_hd_groups.get(_g, {}).get('gid', _hd_r['gid'])) for _g in _hd_r.get('groups', [_hd_r['group']])))
        elif '-gn' in arguments:
            print(_hd_r['group'])
        elif '-Gn' in arguments:
            print(' '.join(_hd_r.get('groups', [_hd_r['group']])))
        else:
            print(f"uid={_hd_r['uid']}({_hd_t}) gid={_hd_r['gid']}({_hd_r['group']})")
    sys.exit(0)
elif app == 'tuwunel' and command in ('id', 'getent', 'useradd', 'userdel', 'groupadd', 'groupdel'):
    _tw_acc_path = root / 'tuwunel-accounts.json'
    _tw_acc = json.loads(_tw_acc_path.read_text()) if _tw_acc_path.exists() else {'users': {}, 'groups': {}}
    _tw_users, _tw_groups = _tw_acc['users'], _tw_acc['groups']
    if command == 'useradd':
        _tw_u = arguments[-1]
        _tw_g = arguments[arguments.index('--gid') + 1] if '--gid' in arguments and arguments.index('--gid') + 1 < len(arguments) else _tw_u
        _tw_shell = arguments[arguments.index('--shell') + 1] if '--shell' in arguments and arguments.index('--shell') + 1 < len(arguments) else (arguments[arguments.index('-s') + 1] if '-s' in arguments and arguments.index('-s') + 1 < len(arguments) else '/usr/sbin/nologin')
        _tw_home = arguments[arguments.index('--home-dir') + 1] if '--home-dir' in arguments and arguments.index('--home-dir') + 1 < len(arguments) else f'/var/lib/{_tw_u}'
        _tw_gid = _tw_groups[_tw_g]['gid'] if _tw_g in _tw_groups else 999
        if _tw_g not in _tw_groups:
            _tw_groups[_tw_g] = {'gid': _tw_gid, 'members': []}
        _tw_users[_tw_u] = {'uid': 999, 'gid': _tw_gid, 'group': _tw_g, 'groups': [_tw_g], 'home': _tw_home, 'shell': _tw_shell}
        _tw_acc_path.write_text(json.dumps(_tw_acc, sort_keys=True))
    elif command == 'userdel':
        _tw_u = arguments[-1]
        _tw_rem = _tw_users.pop(_tw_u, None)
        if _tw_rem is not None and _tw_u in _tw_groups and _tw_groups[_tw_u].get('gid') == _tw_rem.get('gid'):
            if not _tw_groups[_tw_u].get('members') and not any(v.get('gid') == _tw_rem.get('gid') for v in _tw_users.values()):
                _tw_groups.pop(_tw_u, None)
        _tw_acc_path.write_text(json.dumps(_tw_acc, sort_keys=True))
    elif command == 'groupadd':
        _tw_g = arguments[-1]
        _tw_gid = int(arguments[arguments.index('-g') + 1]) if '-g' in arguments and arguments.index('-g') + 1 < len(arguments) else 999
        _tw_groups[_tw_g] = {'gid': _tw_gid, 'members': []}
        _tw_acc_path.write_text(json.dumps(_tw_acc, sort_keys=True))
    elif command == 'groupdel':
        _tw_groups.pop(arguments[-1], None)
        _tw_acc_path.write_text(json.dumps(_tw_acc, sort_keys=True))
    elif command == 'getent':
        _tw_db = arguments[0] if arguments else ''
        if _tw_db == 'passwd':
            if len(arguments) == 1:
                for _tw_un, _tw_r in sorted(_tw_users.items()):
                    print(f"{_tw_un}:x:{_tw_r['uid']}:{_tw_r['gid']}::{_tw_r.get('home', '/var/lib/' + _tw_un)}:{_tw_r.get('shell', '/usr/sbin/nologin')}")
                sys.exit(0)
            if arguments[1] in _tw_users:
                _tw_r = _tw_users[arguments[1]]
                print(f"{arguments[1]}:x:{_tw_r['uid']}:{_tw_r['gid']}::{_tw_r.get('home', '/var/lib/' + arguments[1])}:{_tw_r.get('shell', '/usr/sbin/nologin')}")
                sys.exit(0)
            sys.exit(2)
        elif _tw_db == 'group':
            if len(arguments) == 1:
                for _tw_gn, _tw_r in sorted(_tw_groups.items()):
                    print(f"{_tw_gn}:x:{_tw_r['gid']}:{','.join(_tw_r.get('members', []))}")
                sys.exit(0)
            if arguments[1] in _tw_groups:
                _tw_r = _tw_groups[arguments[1]]
                print(f"{arguments[1]}:x:{_tw_r['gid']}:{','.join(_tw_r.get('members', []))}")
                sys.exit(0)
            if arguments[1].isdigit():
                _tw_qgid = int(arguments[1], 10)
                for _tw_gn, _tw_r in sorted(_tw_groups.items()):
                    if _tw_r['gid'] == _tw_qgid:
                        print(f"{_tw_gn}:x:{_tw_r['gid']}:{','.join(_tw_r.get('members', []))}")
                        sys.exit(0)
            sys.exit(2)
        sys.exit(2)
    elif command == 'id':
        _tw_t = arguments[-1] if arguments and not arguments[-1].startswith('-') else ''
        if not _tw_t:
            print('0')
            sys.exit(0)
        if _tw_t not in _tw_users:
            sys.exit(1)
        _tw_r = _tw_users[_tw_t]
        if '-u' in arguments:
            print(_tw_r['uid'])
        elif '-g' in arguments:
            print(_tw_r['gid'])
        elif '-G' in arguments:
            print(' '.join(str(_tw_groups.get(_g, {}).get('gid', _tw_r['gid'])) for _g in _tw_r.get('groups', [_tw_r['group']])))
        elif '-gn' in arguments:
            print(_tw_r['group'])
        elif '-Gn' in arguments:
            print(' '.join(_tw_r.get('groups', [_tw_r['group']])))
        else:
            print(f"uid={_tw_r['uid']}({_tw_t}) gid={_tw_r['gid']}({_tw_r['group']})")
    sys.exit(0)
elif app == 'changedetection' and command in ('id', 'getent', 'useradd', 'userdel', 'groupdel'):
    _cd_acc_path = root / 'changedetection-accounts.json'
    _cd_acc = json.loads(_cd_acc_path.read_text()) if _cd_acc_path.exists() else {'users': {}, 'groups': {}}
    _cd_users, _cd_groups = _cd_acc['users'], _cd_acc['groups']
    _cd_my_uid = os.getuid()
    _cd_def_app_uid = 998 if _cd_my_uid != 998 else 995
    _cd_def_bld_uid = 997 if _cd_my_uid != 997 else 994
    if command == 'useradd':
        _cd_u = arguments[-1]
        _cd_home = arguments[arguments.index('--home-dir') + 1] if '--home-dir' in arguments and arguments.index('--home-dir') + 1 < len(arguments) else (f'/var/lib/{_cd_u}' if _cd_u == 'changedetection' else '/nonexistent')
        _cd_shell = arguments[arguments.index('--shell') + 1] if '--shell' in arguments and arguments.index('--shell') + 1 < len(arguments) else '/usr/sbin/nologin'
        _cd_g = arguments[arguments.index('--gid') + 1] if '--gid' in arguments and arguments.index('--gid') + 1 < len(arguments) else _cd_u
        if '--uid' in arguments and arguments.index('--uid') + 1 < len(arguments):
            _cd_uid = int(arguments[arguments.index('--uid') + 1])
        else:
            _cd_uid = _cd_def_app_uid if _cd_u == 'changedetection' else _cd_def_bld_uid
        _cd_gid = _cd_groups[_cd_g]['gid'] if _cd_g in _cd_groups else _cd_uid
        if _cd_g not in _cd_groups:
            _cd_groups[_cd_g] = {'gid': _cd_gid}
        _cd_users[_cd_u] = {'uid': _cd_uid, 'gid': _cd_gid, 'group': _cd_g, 'home': _cd_home, 'shell': _cd_shell}
        _cd_acc_path.write_text(json.dumps(_cd_acc, sort_keys=True))
    elif command == 'userdel':
        _cd_users.pop(arguments[-1], None)
        _cd_acc_path.write_text(json.dumps(_cd_acc, sort_keys=True))
    elif command == 'groupdel':
        _cd_groups.pop(arguments[-1], None)
        _cd_acc_path.write_text(json.dumps(_cd_acc, sort_keys=True))
    elif command == 'getent':
        _cd_db = arguments[0] if arguments else ''
        if _cd_db == 'passwd':
            if len(arguments) == 1:
                print('root:x:0:0:root:/root:/bin/bash')
                for _cd_un, _cd_r in sorted(_cd_users.items()):
                    print(f"{_cd_un}:x:{_cd_r['uid']}:{_cd_r['gid']}::{_cd_r['home']}:{_cd_r['shell']}")
                sys.exit(0)
            if arguments[1] in _cd_users:
                _cd_r = _cd_users[arguments[1]]
                print(f"{arguments[1]}:x:{_cd_r['uid']}:{_cd_r['gid']}::{_cd_r['home']}:{_cd_r['shell']}")
                sys.exit(0)
            sys.exit(2)
        elif _cd_db == 'group':
            if len(arguments) >= 2 and arguments[1] in _cd_groups:
                print(f"{arguments[1]}:x:{_cd_groups[arguments[1]]['gid']}:")
                sys.exit(0)
            sys.exit(2)
        sys.exit(2)
    elif command == 'id':
        _cd_t = arguments[-1] if arguments and not arguments[-1].startswith('-') else ''
        if not _cd_t:
            print('0')
            sys.exit(0)
        if _cd_t not in _cd_users:
            sys.exit(1)
        _cd_r = _cd_users[_cd_t]
        if '-u' in arguments:
            print(_cd_r['uid'])
        elif '-g' in arguments:
            print(_cd_r['gid'])
        elif '-gn' in arguments:
            print(_cd_r['group'])
        else:
            print(f"uid={_cd_r['uid']}({_cd_t}) gid={_cd_r['gid']}({_cd_r['group']})")
    sys.exit(0)
elif app == 'stirling-pdf' and command in ('id', 'getent', 'useradd', 'userdel', 'groupdel'):
    _sp_st_path = root / 'stirling-pdf-state.json'
    _sp_st = json.loads(_sp_st_path.read_text()) if _sp_st_path.exists() else {}
    _sp_users = _sp_st.setdefault('users', {})
    _sp_groups = _sp_st.setdefault('groups', {})
    if command == 'useradd':
        _sp_u = arguments[-1]
        _sp_users[_sp_u] = {'uid': 998, 'gid': 998, 'group': _sp_u}
        _sp_groups[_sp_u] = {'gid': 998}
        _sp_st_path.write_text(json.dumps(_sp_st, sort_keys=True))
    elif command == 'userdel':
        _sp_users.pop(arguments[-1], None)
        _sp_st_path.write_text(json.dumps(_sp_st, sort_keys=True))
    elif command == 'groupdel':
        _sp_groups.pop(arguments[-1], None)
        _sp_st_path.write_text(json.dumps(_sp_st, sort_keys=True))
    elif command == 'getent':
        _sp_db = arguments[0] if arguments else ''
        _sp_key = arguments[1] if len(arguments) >= 2 else ''
        if _sp_db == 'passwd' and _sp_key in _sp_users:
            _sp_r = _sp_users[_sp_key]
            print(f"{_sp_key}:x:{_sp_r['uid']}:{_sp_r['gid']}::{root / 'var/lib/stirling-pdf'}:/usr/sbin/nologin")
            sys.exit(0)
        if _sp_db == 'group' and _sp_key in _sp_groups:
            print(f"{_sp_key}:x:{_sp_groups[_sp_key]['gid']}:")
            sys.exit(0)
        sys.exit(2)
    elif command == 'id':
        _sp_t = arguments[-1] if arguments and not arguments[-1].startswith('-') else ''
        if not _sp_t:
            print('0')
            sys.exit(0)
        if _sp_t not in _sp_users:
            sys.exit(1)
        _sp_r = _sp_users[_sp_t]
        if '-u' in arguments:
            print(_sp_r['uid'])
        elif '-gn' in arguments:
            print(_sp_r['group'])
        else:
            print(f"uid={_sp_r['uid']}({_sp_t}) gid={_sp_r['gid']}({_sp_r['group']})")
    sys.exit(0)
elif app == 'bitmagnet' and command in ('id', 'getent', 'useradd', 'userdel', 'groupadd', 'groupdel'):
    _bm_acc_path = root / 'bitmagnet-accounts.json'
    if _bm_acc_path.exists():
        _bm_acc = json.loads(_bm_acc_path.read_text())
    else:
        _bm_acc = {
            'users': {
                'root': {'uid': 0, 'gid': 0, 'group': 'root', 'home': '/root', 'shell': '/bin/bash'},
                'postgres': {'uid': 110, 'gid': 115, 'group': 'postgres', 'home': str(root / 'var/lib/postgresql'), 'shell': '/bin/bash'},
            },
            'groups': {
                'root': {'gid': 0, 'members': []},
                'postgres': {'gid': 115, 'members': []},
            },
        }
    _bm_users, _bm_groups = _bm_acc['users'], _bm_acc['groups']
    if command == 'useradd':
        _bm_u = arguments[-1]
        _bm_g = arguments[arguments.index('--gid') + 1] if '--gid' in arguments and arguments.index('--gid') + 1 < len(arguments) else _bm_u
        _bm_shell = arguments[arguments.index('--shell') + 1] if '--shell' in arguments and arguments.index('--shell') + 1 < len(arguments) else '/usr/sbin/nologin'
        _bm_home = arguments[arguments.index('--home-dir') + 1] if '--home-dir' in arguments and arguments.index('--home-dir') + 1 < len(arguments) else f'/var/lib/{_bm_u}'
        _bm_gid = _bm_groups[_bm_g]['gid'] if _bm_g in _bm_groups else 999
        if _bm_g not in _bm_groups:
            _bm_groups[_bm_g] = {'gid': _bm_gid, 'members': []}
        _bm_users[_bm_u] = {'uid': 999, 'gid': _bm_gid, 'group': _bm_g, 'home': _bm_home, 'shell': _bm_shell}
        _bm_acc_path.write_text(json.dumps(_bm_acc, sort_keys=True))
    elif command == 'userdel':
        _bm_u = arguments[-1]
        _bm_rem = _bm_users.pop(_bm_u, None)
        if _bm_rem is not None and _bm_u in _bm_groups and _bm_groups[_bm_u].get('gid') == _bm_rem.get('gid'):
            if not _bm_groups[_bm_u].get('members') and not any(_v.get('gid') == _bm_rem.get('gid') for _v in _bm_users.values()):
                _bm_groups.pop(_bm_u, None)
        _bm_acc_path.write_text(json.dumps(_bm_acc, sort_keys=True))
    elif command == 'groupadd':
        _bm_g = arguments[-1]
        _bm_gid = int(arguments[arguments.index('-g') + 1]) if '-g' in arguments and arguments.index('-g') + 1 < len(arguments) else 999
        _bm_groups[_bm_g] = {'gid': _bm_gid, 'members': []}
        _bm_acc_path.write_text(json.dumps(_bm_acc, sort_keys=True))
    elif command == 'groupdel':
        _bm_groups.pop(arguments[-1], None)
        _bm_acc_path.write_text(json.dumps(_bm_acc, sort_keys=True))
    elif command == 'getent':
        _bm_db = arguments[0] if arguments else ''
        _bm_key = arguments[1] if len(arguments) >= 2 else ''
        if _bm_db == 'passwd' and _bm_key in _bm_users:
            _bm_r = _bm_users[_bm_key]
            print(f"{_bm_key}:x:{_bm_r['uid']}:{_bm_r['gid']}::{_bm_r.get('home', '/var/lib/' + _bm_key)}:{_bm_r.get('shell', '/usr/sbin/nologin')}")
            sys.exit(0)
        if _bm_db == 'group' and _bm_key in _bm_groups:
            _bm_r = _bm_groups[_bm_key]
            print(f"{_bm_key}:x:{_bm_r['gid']}:{','.join(_bm_r.get('members', []))}")
            sys.exit(0)
        sys.exit(2)
    elif command == 'id':
        _bm_t = arguments[-1] if arguments and not arguments[-1].startswith('-') else ''
        if not _bm_t:
            print('0')
            sys.exit(0)
        if _bm_t not in _bm_users:
            sys.exit(1)
        _bm_r = _bm_users[_bm_t]
        if '-u' in arguments:
            print(_bm_r['uid'])
        elif '-g' in arguments:
            print(_bm_r['gid'])
        elif '-gn' in arguments:
            print(_bm_r['group'])
        else:
            print(f"uid={_bm_r['uid']}({_bm_t}) gid={_bm_r['gid']}({_bm_r['group']})")
    sys.exit(0)
elif app == 'dagu' and command in ('id', 'getent', 'useradd', 'userdel', 'groupadd', 'groupdel'):
    _dg_acc_path = root / 'dagu-accounts.json'
    _dg_acc = json.loads(_dg_acc_path.read_text()) if _dg_acc_path.exists() else {'users': {}, 'groups': {}}
    _dg_users, _dg_groups = _dg_acc['users'], _dg_acc['groups']
    if command == 'useradd':
        _dg_u = arguments[-1]
        _dg_g = arguments[arguments.index('--gid') + 1] if '--gid' in arguments and arguments.index('--gid') + 1 < len(arguments) else _dg_u
        _dg_shell = arguments[arguments.index('--shell') + 1] if '--shell' in arguments and arguments.index('--shell') + 1 < len(arguments) else '/usr/sbin/nologin'
        _dg_home = arguments[arguments.index('--home-dir') + 1] if '--home-dir' in arguments and arguments.index('--home-dir') + 1 < len(arguments) else f'/var/lib/{_dg_u}'
        _dg_gid = _dg_groups[_dg_g]['gid'] if _dg_g in _dg_groups else 999
        if _dg_g not in _dg_groups:
            _dg_groups[_dg_g] = {'gid': _dg_gid, 'members': []}
        _dg_users[_dg_u] = {'uid': 999, 'gid': _dg_gid, 'group': _dg_g, 'groups': [_dg_g], 'home': _dg_home, 'shell': _dg_shell}
        _dg_acc_path.write_text(json.dumps(_dg_acc, sort_keys=True))
    elif command == 'userdel':
        _dg_u = arguments[-1]
        _dg_rem = _dg_users.pop(_dg_u, None)
        if _dg_rem is not None and _dg_u in _dg_groups and _dg_groups[_dg_u].get('gid') == _dg_rem.get('gid'):
            if not _dg_groups[_dg_u].get('members') and not any(v.get('gid') == _dg_rem.get('gid') for v in _dg_users.values()):
                _dg_groups.pop(_dg_u, None)
        _dg_acc_path.write_text(json.dumps(_dg_acc, sort_keys=True))
    elif command == 'groupadd':
        _dg_g = arguments[-1]
        _dg_gid = int(arguments[arguments.index('-g') + 1]) if '-g' in arguments and arguments.index('-g') + 1 < len(arguments) else 999
        _dg_groups[_dg_g] = {'gid': _dg_gid, 'members': []}
        _dg_acc_path.write_text(json.dumps(_dg_acc, sort_keys=True))
    elif command == 'groupdel':
        _dg_groups.pop(arguments[-1], None)
        _dg_acc_path.write_text(json.dumps(_dg_acc, sort_keys=True))
    elif command == 'getent':
        _dg_db = arguments[0] if arguments else ''
        if _dg_db == 'passwd':
            if len(arguments) == 1:
                for _dg_un, _dg_r in sorted(_dg_users.items()):
                    print(f"{_dg_un}:x:{_dg_r['uid']}:{_dg_r['gid']}::{_dg_r.get('home', '/var/lib/' + _dg_un)}:{_dg_r.get('shell', '/usr/sbin/nologin')}")
                sys.exit(0)
            if arguments[1] in _dg_users:
                _dg_r = _dg_users[arguments[1]]
                print(f"{arguments[1]}:x:{_dg_r['uid']}:{_dg_r['gid']}::{_dg_r.get('home', '/var/lib/' + arguments[1])}:{_dg_r.get('shell', '/usr/sbin/nologin')}")
                sys.exit(0)
            sys.exit(2)
        elif _dg_db == 'group':
            if len(arguments) == 1:
                for _dg_gn, _dg_r in sorted(_dg_groups.items()):
                    print(f"{_dg_gn}:x:{_dg_r['gid']}:{','.join(_dg_r.get('members', []))}")
                sys.exit(0)
            if arguments[1] in _dg_groups:
                _dg_r = _dg_groups[arguments[1]]
                print(f"{arguments[1]}:x:{_dg_r['gid']}:{','.join(_dg_r.get('members', []))}")
                sys.exit(0)
            if arguments[1].isdigit():
                _dg_qgid = int(arguments[1], 10)
                for _dg_gn, _dg_r in sorted(_dg_groups.items()):
                    if _dg_r['gid'] == _dg_qgid:
                        print(f"{_dg_gn}:x:{_dg_r['gid']}:{','.join(_dg_r.get('members', []))}")
                        sys.exit(0)
            sys.exit(2)
        sys.exit(2)
    elif command == 'id':
        _dg_t = arguments[-1] if arguments and not arguments[-1].startswith('-') else ''
        if not _dg_t:
            print('0')
            sys.exit(0)
        if _dg_t not in _dg_users:
            sys.exit(1)
        _dg_r = _dg_users[_dg_t]
        if '-u' in arguments:
            print(_dg_r['uid'])
        elif '-g' in arguments:
            print(_dg_r['gid'])
        elif '-G' in arguments:
            print(' '.join(str(_dg_groups.get(_g, {}).get('gid', _dg_r['gid'])) for _g in _dg_r.get('groups', [_dg_r['group']])))
        elif '-gn' in arguments:
            print(_dg_r['group'])
        elif '-Gn' in arguments:
            print(' '.join(_dg_r.get('groups', [_dg_r['group']])))
        else:
            print(f"uid={_dg_r['uid']}({_dg_t}) gid={_dg_r['gid']}({_dg_r['group']})")
    sys.exit(0)
elif app == 'pufferpanel' and command in ('id', 'getent', 'useradd', 'usermod', 'userdel', 'groupdel'):
    _pp_ap = root / 'pufferpanel-accounts.json'
    if _pp_ap.exists():
        _pp_ac = json.loads(_pp_ap.read_text(encoding='utf-8'))
    else:
        _pp_ac = {
            'users': {'root': {'uid': 0, 'gid': 0, 'group': 'root', 'home': '/root', 'shell': '/bin/bash'}},
            'groups': {'root': {'gid': 0, 'members': []}},
        }
    _pp_u_map, _pp_g_map = _pp_ac['users'], _pp_ac['groups']
    if command == 'useradd':
        _pp_u = arguments[-1]
        _pp_home = arguments[arguments.index('--home-dir') + 1] if '--home-dir' in arguments and arguments.index('--home-dir') + 1 < len(arguments) else str(root / 'var/lib' / _pp_u)
        _pp_sh = arguments[arguments.index('--shell') + 1] if '--shell' in arguments and arguments.index('--shell') + 1 < len(arguments) else '/usr/sbin/nologin'
        _pp_g_map.setdefault(_pp_u, {'gid': 999, 'members': []})
        _pp_u_map[_pp_u] = {'uid': 999, 'gid': _pp_g_map[_pp_u]['gid'], 'group': _pp_u, 'home': _pp_home, 'shell': _pp_sh}
        _pp_ap.write_text(json.dumps(_pp_ac, sort_keys=True), encoding='utf-8')
    elif command == 'usermod':
        _pp_u = arguments[-1]
        if _pp_u not in _pp_u_map:
            sys.exit(6)
        for _pp_i, _pp_a in enumerate(arguments):
            if _pp_a in ('-s', '--shell') and _pp_i + 1 < len(arguments):
                _pp_u_map[_pp_u]['shell'] = arguments[_pp_i + 1]
        _pp_ap.write_text(json.dumps(_pp_ac, sort_keys=True), encoding='utf-8')
    elif command == 'userdel':
        _pp_u = arguments[-1]
        _pp_rem = _pp_u_map.pop(_pp_u, None)
        if _pp_rem is not None and _pp_u in _pp_g_map and _pp_g_map[_pp_u].get('gid') == _pp_rem.get('gid'):
            if not _pp_g_map[_pp_u].get('members') and not any(_v.get('gid') == _pp_rem.get('gid') for _v in _pp_u_map.values()):
                _pp_g_map.pop(_pp_u, None)
        _pp_ap.write_text(json.dumps(_pp_ac, sort_keys=True), encoding='utf-8')
    elif command == 'groupdel':
        _pp_g_map.pop(arguments[-1], None)
        _pp_ap.write_text(json.dumps(_pp_ac, sort_keys=True), encoding='utf-8')
    elif command == 'getent':
        _pp_db = arguments[0] if arguments else ''
        _pp_key = arguments[1] if len(arguments) >= 2 else None
        if _pp_db == 'passwd':
            if _pp_key is None:
                for _pp_un, _pp_r in sorted(_pp_u_map.items()):
                    print(f"{_pp_un}:x:{_pp_r['uid']}:{_pp_r['gid']}::{_pp_r['home']}:{_pp_r['shell']}")
                sys.exit(0)
            if _pp_key in _pp_u_map:
                _pp_r = _pp_u_map[_pp_key]
                print(f"{_pp_key}:x:{_pp_r['uid']}:{_pp_r['gid']}::{_pp_r['home']}:{_pp_r['shell']}")
                sys.exit(0)
            if _pp_key.isdigit():
                for _pp_un, _pp_r in sorted(_pp_u_map.items()):
                    if str(_pp_r['uid']) == _pp_key:
                        print(f"{_pp_un}:x:{_pp_r['uid']}:{_pp_r['gid']}::{_pp_r['home']}:{_pp_r['shell']}")
                        sys.exit(0)
            sys.exit(2)
        elif _pp_db == 'group':
            if _pp_key is None:
                for _pp_gn, _pp_r in sorted(_pp_g_map.items()):
                    print(f"{_pp_gn}:x:{_pp_r['gid']}:{','.join(_pp_r.get('members', []))}")
                sys.exit(0)
            if _pp_key in _pp_g_map:
                _pp_r = _pp_g_map[_pp_key]
                print(f"{_pp_key}:x:{_pp_r['gid']}:{','.join(_pp_r.get('members', []))}")
                sys.exit(0)
            sys.exit(2)
        sys.exit(2)
    elif command == 'id':
        _pp_t = arguments[-1] if arguments and not arguments[-1].startswith('-') else ''
        if not _pp_t:
            print('0' if '-u' in arguments else 'uid=0(root) gid=0(root)')
            sys.exit(0)
        if _pp_t not in _pp_u_map:
            sys.exit(1)
        _pp_r = _pp_u_map[_pp_t]
        if '-u' in arguments:
            print(_pp_r['uid'])
        elif '-g' in arguments:
            print(_pp_r['gid'])
        elif '-gn' in arguments:
            print(_pp_r['group'])
        else:
            print(f"uid={_pp_r['uid']}({_pp_t}) gid={_pp_r['gid']}({_pp_r['group']})")
    sys.exit(0)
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
elif app == 'opengist' and command == 'openssl':
    if 'rand' in arguments:
        _og_n = int(arguments[-1])
        if '-base64' in arguments:
            print(base64.b64encode(os.urandom(_og_n)).decode('ascii'))
        else:
            print('ab' * _og_n)
    sys.exit(0)
elif command == 'openssl':
    for option in ('-keyout', '-out'):
        if option in arguments:
            content = 'fixture-certificate\n'
            if app == 'outlinevpn' and option == '-out':
                content = '-----BEGIN CERTIFICATE-----\n' + base64.b64encode(b'fixture-outline-certificate').decode() + '\n-----END CERTIFICATE-----\n'
            write_file(arguments[arguments.index(option) + 1], content)
    if 'rand' in arguments: print('ab' * int(arguments[-1]))
elif app == 'collabora' and command == 'gpg':
    if '--dearmor' in arguments:
        _cb_out = arguments[arguments.index('-o') + 1] if '-o' in arguments and arguments.index('-o') + 1 < len(arguments) else ''
        _cb_in = arguments[-1] if arguments else ''
        if _cb_out and _cb_in and pathlib.Path(_cb_in).is_file():
            shutil.copyfile(_cb_in, _cb_out)
            sys.exit(0)
        sys.exit(2)
    if '--show-keys' in arguments:
        _cb_in = arguments[-1] if arguments else ''
        if not _cb_in or not pathlib.Path(_cb_in).is_file():
            sys.exit(2)
        if pathlib.Path(_cb_in).read_bytes() != (root / 'fixture-keyring.gpg').read_bytes():
            sys.stderr.write('gpg: unexpected keyring bytes\n')
            sys.exit(2)
        print('pub:-:2048:1:D8915E456E7C440E:1750189145:::-:::scESC::::::23::0:')
        print('fpr:::::::::7EB1530818B7683284483B7BD8915E456E7C440E:')
        print('uid:-::::1750189145::9482207FA807E441F1B919C958913A3B476AD4BE::Collabora:::')
        print('sub:-:2048:1:F82AA27C59E60D6B:1750189145::::::e::::::23:')
        print('fpr:::::::::DA592661C6048494D8458CBDF82AA27C59E60D6B:')
        sys.exit(0)
    sys.exit(0)
elif app == 'tuwunel' and command == 'gpg':
    _tw_gh = pathlib.Path(os.environ.get('GNUPGHOME', ''))
    if not _tw_gh or not _tw_gh.is_dir():
        sys.stderr.write('gpg: missing temporary GNUPGHOME\n')
        sys.exit(2)
    _tw_ring_file = _tw_gh / 'mock-keyring.json'
    _tw_ring = json.loads(_tw_ring_file.read_text(encoding='utf-8')) if _tw_ring_file.exists() else {}
    if '--import' in arguments:
        _tw_kp = pathlib.Path(arguments[arguments.index('--import') + 1])
        _tw_kd = json.loads(_tw_kp.read_text(encoding='utf-8'))
        _tw_ring['primary_fpr'] = _tw_kd['primary_fpr']
        _tw_ring['sub_fpr'] = _tw_kd['sub_fpr']
        _tw_ring['key_secret'] = _tw_kd['key_secret']
        _tw_ring_file.write_text(json.dumps(_tw_ring), encoding='utf-8')
        sys.exit(0)
    if '--fingerprint' in arguments:
        if 'primary_fpr' not in _tw_ring:
            sys.exit(1)
        print(f"pub:-:255:22:{_tw_ring['primary_fpr'][-16:]}:1794954201:::-:::cSC:::::ed25519:::0:")
        print(f"fpr:::::::::{_tw_ring['primary_fpr']}:")
        print(f"sub:-:255:22:{_tw_ring['sub_fpr'][-16:]}:1794954201::::::s:::::ed25519::")
        print(f"fpr:::::::::{_tw_ring['sub_fpr']}:")
        sys.exit(0)
    if '--verify' in arguments:
        _tw_vi = arguments.index('--verify')
        _tw_sig_path = pathlib.Path(arguments[_tw_vi + 1])
        _tw_data_path = pathlib.Path(arguments[_tw_vi + 2])
        if 'primary_fpr' not in _tw_ring:
            sys.stderr.write("gpg: Can't check signature: No public key\n")
            sys.exit(2)
        _tw_exp = hashlib.sha256((_tw_ring['key_secret'] + ':').encode('utf-8') + _tw_data_path.read_bytes()).hexdigest()
        _tw_act = _tw_sig_path.read_text(encoding='utf-8').strip()
        if _tw_act != f"MOCKSIG:{_tw_ring['primary_fpr']}:{_tw_exp}":
            print('[GNUPG:] BADSIG 56FF52E2711A8833 Tuwunel Release Signing Key')
            sys.stderr.write('gpg: BAD signature\n')
            sys.exit(1)
        print(f"[GNUPG:] GOODSIG {_tw_ring['sub_fpr'][-16:]} Tuwunel Release Signing Key")
        print(f"[GNUPG:] VALIDSIG {_tw_ring['sub_fpr']} 2026-12-15 1797346019 0 4 0 22 8 00 {_tw_ring['primary_fpr']}")
        sys.exit(0)
    sys.exit(0)
elif app == 'stirling-pdf' and command == 'gpg':
    if '--show-keys' in arguments:
        _sp_in = arguments[-1] if arguments else ''
        if not _sp_in or not pathlib.Path(_sp_in).is_file():
            sys.exit(2)
        _sp_expected_dearmored = b'DEARMORED:' + (root / 'fixture-adoptium.asc').read_bytes()
        if pathlib.Path(_sp_in).read_bytes() != _sp_expected_dearmored:
            sys.stderr.write('gpg: unexpected adoptium keyring bytes\n')
            sys.exit(2)
        print('pub:-:2048:1:843C48A565F8F04B:1637072180:::-:::scESC::::::23::0:')
        print('fpr:::::::::3B04D753C9050D9A5D343F39843C48A565F8F04B:')
        print('uid:-::::1637072180::hash::Adoptium GPG Key <temurin-dev@eclipse.org>::::::::::0:')
        print('sub:-:2048:1:3F4A517504A9CD61:1637072180::::::e::::::23:')
        print('fpr:::::::::45B0F08FF61F64C1C1F61E173F4A517504A9CD61:')
        sys.exit(0)
    if '--dearmor' in arguments:
        _sp_out = arguments[arguments.index('-o') + 1] if '-o' in arguments and arguments.index('-o') + 1 < len(arguments) else ''
        _sp_in = arguments[-1] if arguments else ''
        if _sp_out and _sp_in and pathlib.Path(_sp_in).is_file():
            pathlib.Path(_sp_out).write_bytes(b'DEARMORED:' + pathlib.Path(_sp_in).read_bytes())
            sys.exit(0)
        sys.exit(2)
    sys.exit(0)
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
elif app == 'copyparty' and command in ('pip', 'pip3'):
    if failure in ('build', 'pip-build'): sys.exit(74)
    import zipfile
    _cp_wheels = [a for a in arguments if a.endswith('.whl')]
    if not _cp_wheels or not pathlib.Path(_cp_wheels[-1]).is_file():
        sys.stderr.write('copyparty pip mock requires a local .whl path\n')
        sys.exit(1)
    _cp_ver = ''
    with zipfile.ZipFile(_cp_wheels[-1]) as _cp_zf:
        for _cp_name in _cp_zf.namelist():
            if _cp_name.endswith('/METADATA'):
                for _cp_line in _cp_zf.read(_cp_name).decode('utf-8').splitlines():
                    if _cp_line.startswith('Version:'):
                        _cp_ver = _cp_line.split(':', 1)[1].strip()
    if not _cp_ver:
        sys.stderr.write('copyparty wheel missing Version metadata\n')
        sys.exit(1)
    _cp_venv_dir = pathlib.Path(sys.argv[0]).resolve().parent.parent
    write_file(_cp_venv_dir / '.copyparty_version', _cp_ver + '\n')
    install_stub(_cp_venv_dir / 'bin' / 'copyparty')
    sys.exit(0)
elif app == 'kapowarr' and command in ('pip', 'pip3'):
    if failure in ('build', 'pip-build'): sys.exit(74)
    if '--version' in arguments:
        _kp_venv = pathlib.Path(sys.argv[0]).resolve().parent.parent
        print(f'pip 24.0 from {_kp_venv}/lib/python3.12/site-packages/pip (python 3.12)')
        sys.exit(0)
    if '--dry-run' in arguments and '--report' in arguments:
        _kp_rep = pathlib.Path(arguments[arguments.index('--report') + 1])
        _kp_pkgs = (
            ('flask', '3.0.3', 'flask-3.0.3-py3-none-any.whl', '1' * 64),
            ('waitress', '3.0.2', 'waitress-3.0.2-py3-none-any.whl', '2' * 64),
            ('cryptography', '46.0.5', 'cryptography-46.0.5-cp311-abi3-manylinux_2_28_x86_64.whl', '3' * 64),
        )
        _kp_items = [
            {
                'metadata': {'name': _n, 'version': _v},
                'is_yanked': False,
                'download_info': {
                    'url': f'https://files.pythonhosted.org/packages/fixture/{_fn}',
                    'archive_info': {'hashes': {'sha256': _h}, 'hash': 'sha256=' + _h},
                },
            }
            for _n, _v, _fn, _h in _kp_pkgs
        ]
        write_file(_kp_rep, json.dumps({'version': '1', 'install': _kp_items}))
        sys.exit(0)
    if '-r' in arguments:
        _kp_req = pathlib.Path(arguments[arguments.index('-r') + 1])
        if not _kp_req.is_file():
            sys.exit(74)
        _kp_txt = _kp_req.read_text()
        if '--require-hashes' in arguments and '--hash=sha256:' not in _kp_txt:
            sys.exit(74)
        sys.exit(0)
    sys.exit(0)
elif app == 'houndarr' and command in ('pip', 'pip3'):
    if failure in ('build', 'pip-build'): sys.exit(74)
    if 'check' in arguments:
        sys.exit(0)
    if '-r' in arguments:
        _hd_req = pathlib.Path(arguments[arguments.index('-r') + 1])
        if not _hd_req.is_file():
            sys.exit(74)
        _hd_txt = _hd_req.read_text()
        if '--require-hashes' in arguments and '--hash=sha256:' not in _hd_txt:
            sys.exit(74)
    sys.exit(0)
elif app == 'changedetection' and command in ('pip', 'pip3'):
    if failure in ('build', 'pip-build'): sys.exit(74)
    import gzip, io, tarfile, zipfile
    _cd_venv_dir = pathlib.Path(sys.argv[0]).resolve().parent.parent
    if '--version' in arguments:
        print(f'pip 24.0 from {_cd_venv_dir}/lib/python{sys.version_info.major}.{sys.version_info.minor}/site-packages/pip (python {sys.version_info.major}.{sys.version_info.minor})')
        sys.exit(0)
    def _cd_pip_whl(_name, _ver, _reqs=()):
        _dist = re.sub(r'[-_.]+', '_', _name).lower()
        _dinfo = f'{_dist}-{_ver}.dist-info'
        _mlines = ['Metadata-Version: 2.1', f'Name: {_name}', f'Version: {_ver}'] + [f'Requires-Dist: {_r}' for _r in _reqs]
        _buf = io.BytesIO()
        with zipfile.ZipFile(_buf, 'w', compression=zipfile.ZIP_DEFLATED) as _zf:
            for _rel, _pl in (
                (f'{_dist}/__init__.py', f'__version__ = "{_ver}"\n'.encode('utf-8')),
                (f'{_dinfo}/METADATA', ('\n'.join(_mlines) + '\n').encode('utf-8')),
                (f'{_dinfo}/WHEEL', b'Wheel-Version: 1.0\nGenerator: fixture\nRoot-Is-Purelib: true\nTag: py3-none-any\n'),
                (f'{_dinfo}/RECORD', b''),
            ):
                _zi = zipfile.ZipInfo(_rel, date_time=(2026, 1, 1, 0, 0, 0))
                _zi.compress_type = zipfile.ZIP_DEFLATED
                _zf.writestr(_zi, _pl)
        return _buf.getvalue()
    def _cd_pip_sdist(_name, _ver):
        _top = f'{_name}-{_ver}'
        _buf = io.BytesIO()
        with gzip.GzipFile(filename='', mode='wb', fileobj=_buf, mtime=0) as _gz:
            with tarfile.open(fileobj=_gz, mode='w') as _tf:
                def _add(_rel, _pl):
                    _ti = tarfile.TarInfo(name=f'{_top}/{_rel}')
                    _ti.size, _ti.mode, _ti.mtime = len(_pl), 0o644, 1700000000
                    _tf.addfile(_ti, io.BytesIO(_pl))
                _pi = f'Metadata-Version: 2.1\nName: {_name}\nVersion: {_ver}\n'.encode('utf-8')
                _add('PKG-INFO', _pi)
                _add('setup.py', f'from setuptools import setup\nsetup(name={_name!r}, version={_ver!r})\n'.encode('utf-8'))
                _add('feedgen.egg-info/PKG-INFO', _pi)
                _add('feedgen.egg-info/requires.txt', b'werkzeug\n')
                _add('license.bsd', b'FreeBSD License\n')
                _add('feedgen/__init__.py', b"__version__ = '1.0.0'\n")
                _add('feedgen/feed.py', b'class FeedGenerator:\n    pass\n')
        return _buf.getvalue()
    if '--dry-run' in arguments and '--report' in arguments:
        _cd_rep = pathlib.Path(arguments[arguments.index('--report') + 1])
        _cd_req_ver = version
        for _cd_a in arguments:
            if _cd_a.startswith('changedetection.io=='):
                _cd_req_ver = _cd_a.split('==', 1)[1]
        _cd_pkgs = (
            ('changedetection.io', _cd_req_ver, f'changedetection_io-{_cd_req_ver}-py3-none-any.whl', hashlib.sha256(_cd_pip_whl('changedetection.io', _cd_req_ver, ('flask>=3.1', 'werkzeug==3.1.9', 'feedgen~=1.0'))).hexdigest()),
            ('flask', '3.1.0', 'flask-3.1.0-py3-none-any.whl', hashlib.sha256(_cd_pip_whl('flask', '3.1.0', ('werkzeug>=3.1',))).hexdigest()),
            ('werkzeug', '3.1.9', 'werkzeug-3.1.9-py3-none-any.whl', hashlib.sha256(_cd_pip_whl('werkzeug', '3.1.9', ())).hexdigest()),
            ('feedgen', '1.0.0', 'feedgen-1.0.0.tar.gz', hashlib.sha256(_cd_pip_sdist('feedgen', '1.0.0')).hexdigest()),
        )
        _cd_items = [
            {
                'metadata': {'name': _n, 'version': _v},
                'is_yanked': False,
                'download_info': {
                    'url': f'https://files.pythonhosted.org/packages/fixture/{_fn}',
                    'archive_info': {'hashes': {'sha256': _h}, 'hash': 'sha256=' + _h},
                },
            }
            for _n, _v, _fn, _h in _cd_pkgs
        ]
        write_file(_cd_rep, json.dumps({'version': '1', 'install': _cd_items}))
        sys.exit(0)
    if 'download' in arguments:
        _cd_dest = pathlib.Path(arguments[arguments.index('--dest') + 1])
        _cd_dest.mkdir(parents=True, exist_ok=True)
        _cd_req_p = pathlib.Path(arguments[arguments.index('-r') + 1])
        _cd_req_txt = _cd_req_p.read_text(encoding='utf-8')
        if '--require-hashes' in arguments and '--hash=sha256:' not in _cd_req_txt:
            sys.exit(74)
        for _cd_m in re.finditer(r'(?m)^([A-Za-z0-9._-]+)==([^\s\\]+)', _cd_req_txt):
            _cd_n, _cd_v = _cd_m.group(1), _cd_m.group(2)
            if _cd_n == 'changedetection.io':
                (_cd_dest / f'changedetection_io-{_cd_v}-py3-none-any.whl').write_bytes(_cd_pip_whl('changedetection.io', _cd_v, ('flask>=3.1', 'werkzeug==3.1.9', 'feedgen~=1.0')))
            elif _cd_n == 'flask':
                (_cd_dest / f'flask-{_cd_v}-py3-none-any.whl').write_bytes(_cd_pip_whl('flask', _cd_v, ('werkzeug>=3.1',)))
            elif _cd_n == 'werkzeug':
                (_cd_dest / f'werkzeug-{_cd_v}-py3-none-any.whl').write_bytes(_cd_pip_whl('werkzeug', _cd_v, ()))
        sys.exit(0)
    if 'wheel' in arguments:
        _cd_wdir = pathlib.Path(arguments[arguments.index('--wheel-dir') + 1])
        _cd_sdist_p = pathlib.Path(arguments[-1])
        if not _cd_sdist_p.is_file():
            sys.exit(74)
        _cd_stem = _cd_sdist_p.name[:-7] if _cd_sdist_p.name.endswith('.tar.gz') else _cd_sdist_p.name.rsplit('.', 1)[0]
        _cd_pp, _cd_vp = _cd_stem.rsplit('-', 1)
        _cd_np = re.sub(r'[-_.]+', '_', _cd_pp).lower()
        _cd_di = f'{_cd_np}-{_cd_vp}.dist-info'
        _cd_members = []
        with tarfile.open(_cd_sdist_p, 'r:*') as _tf:
            for _tm in _tf.getmembers():
                if not _tm.isfile():
                    continue
                _tparts = [_p for _p in _tm.name.lstrip('./').split('/') if _p]
                if len(_tparts) < 2:
                    continue
                _trel = '/'.join(_tparts[1:])
                if _trel.startswith(f'{_cd_np}/') or _trel == f'{_cd_np}.py':
                    _cd_members.append((_trel, _tf.extractfile(_tm).read()))
                elif _trel.lower().startswith('license'):
                    _cd_members.append((f'{_cd_di}/licenses/{_trel}', _tf.extractfile(_tm).read()))
        _cd_members.append((f'{_cd_di}/METADATA', f'Metadata-Version: 2.1\nName: {_cd_pp}\nVersion: {_cd_vp}\n'.encode('utf-8')))
        _cd_members.append((f'{_cd_di}/top_level.txt', f'{_cd_np}\n'.encode('utf-8')))
        _cd_members.append((f'{_cd_di}/WHEEL', b'Wheel-Version: 1.0\nGenerator: setuptools (84.2.1)\nRoot-Is-Purelib: true\nTag: py3-none-any\n'))
        _cd_rec = []
        for _mp, _mb in _cd_members:
            _b64 = base64.urlsafe_b64encode(hashlib.sha256(_mb).digest()).rstrip(b'=').decode('ascii')
            _cd_rec.append(f'{_mp},sha256={_b64},{len(_mb)}')
        _cd_rec.append(f'{_cd_di}/RECORD,,')
        _cd_wbuf = io.BytesIO()
        with zipfile.ZipFile(_cd_wbuf, 'w', compression=zipfile.ZIP_DEFLATED) as _zf:
            for _mp, _mb in _cd_members:
                _zf.writestr(_mp, _mb)
            _zf.writestr(f'{_cd_di}/RECORD', ('\n'.join(_cd_rec) + '\n').encode('utf-8'))
        (_cd_wdir / f'{_cd_np}-{_cd_vp}-py3-none-any.whl').write_bytes(_cd_wbuf.getvalue())
        sys.exit(0)
    if '-r' in arguments:
        _cd_req = pathlib.Path(arguments[arguments.index('-r') + 1])
        if not _cd_req.is_file():
            sys.exit(74)
        _cd_txt = _cd_req.read_text(encoding='utf-8')
        if '--require-hashes' in arguments and '--hash=sha256:' not in _cd_txt:
            sys.exit(74)
        if 'changedetection.io==' in _cd_txt:
            write_file(_cd_venv_dir / 'bin' / 'changedetection.py', f'#!{_cd_venv_dir}/bin/python3\nimport sys\nprint("changedetection.io fixture")\n', executable=True)
            _cd_pkg_dir = _cd_venv_dir / f'lib/python{sys.version_info.major}.{sys.version_info.minor}/site-packages/changedetectionio'
            write_file(_cd_pkg_dir / '__init__.py', '')
            write_file(
                _cd_pkg_dir / 'store.py',
                'import json, os, re, secrets, shutil, tempfile, uuid\n'
                'class ChangeDetectionStore:\n'
                '    def __init__(self, datastore_path="/datastore", include_default_watches=True, version_tag="0.0.0"):\n'
                '        self.datastore_path = datastore_path\n'
                '        self.json_store_path = os.path.join(self.datastore_path, "changedetection.json")\n'
                '        vt = re.sub(r"\\D+", "-", str(version_tag))\n'
                '        bp = os.path.join(self.datastore_path, f"changedetection-{vt}.json")\n'
                '        if not os.path.isfile(bp) and os.path.isfile(self.json_store_path):\n'
                '            shutil.copyfile(self.json_store_path, bp)\n'
                '        if os.path.isfile(self.json_store_path):\n'
                '            with open(self.json_store_path, "r", encoding="utf-8") as fh:\n'
                '                doc = json.load(fh)\n'
                '            doc.setdefault("settings", {}).setdefault("application", {})\n'
                '            doc["version_tag"] = version_tag\n'
                '            self._data = doc\n'
                '        else:\n'
                '            self._data = {\n'
                '                "app_guid": str(uuid.uuid4()),\n'
                '                "version_tag": version_tag,\n'
                '                "watching": {},\n'
                '                "settings": {"application": {"password": False, "fetch_backend": "html_requests", "api_access_token": secrets.token_hex(16), "schema_version": 36}},\n'
                '            }\n'
                '            self.commit()\n'
                '    @property\n'
                '    def data(self):\n'
                '        return self._data\n'
                '    def commit(self):\n'
                '        os.makedirs(self.datastore_path, exist_ok=True)\n'
                '        fd, tp = tempfile.mkstemp(prefix="json-", suffix=".tmp", dir=self.datastore_path)\n'
                '        try:\n'
                '            os.write(fd, (json.dumps(self._data, indent=2) + "\\n").encode("utf-8"))\n'
                '            os.close(fd)\n'
                '            os.replace(tp, self.json_store_path)\n'
                '        except Exception:\n'
                '            try:\n'
                '                os.close(fd)\n'
                '            except OSError:\n'
                '                pass\n'
                '            if os.path.exists(tp):\n'
                '                os.unlink(tp)\n',
            )
    sys.exit(0)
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
elif app == 'homebox' and command == 'sleep':
    if arguments and arguments[0].startswith('0.'):
        import time as _hb_time
        _hb_time.sleep(0.05)
    sys.exit(0)
elif app == 'bitmagnet' and command == 'ufw':
    _bm_ufw_path = root / 'bitmagnet-ufw-state.json'
    if _bm_ufw_path.exists():
        _bm_ufw = json.loads(_bm_ufw_path.read_text())
    else:
        _bm_ufw = {
            'active': True,
            'ipv6': True,
            'rules': [{'to': '22/tcp', 'v6': False, 'action': 'ALLOW IN', 'from': 'Anywhere', 'comment': 'SSH'}],
        }
    if arguments == ['status']:
        print('Status: ' + ('active' if _bm_ufw.get('active') else 'inactive'))
        sys.exit(0)
    if arguments == ['status', 'numbered']:
        if not _bm_ufw.get('active'):
            print('Status: inactive')
            sys.exit(0)
        print('Status: active\n\n     To                         Action      From\n     --                         ------      ----')
        for _bm_idx, _bm_rule in enumerate(_bm_ufw.get('rules', []), start=1):
            _bm_to = _bm_rule['to'] + (' (v6)' if _bm_rule.get('v6') else '')
            _bm_act = _bm_rule.get('action', 'ALLOW IN')
            _bm_frm = _bm_rule.get('from', 'Anywhere (v6)' if _bm_rule.get('v6') else 'Anywhere')
            _bm_cmt = _bm_rule.get('comment', '')
            _bm_ln = f'[{_bm_idx:2d}] {_bm_to:<26s} {_bm_act:<11s} {_bm_frm}'
            if _bm_cmt:
                _bm_ln += f'  # {_bm_cmt}'
            print(_bm_ln)
        sys.exit(0)
    if len(arguments) >= 2 and arguments[0] == 'allow':
        _bm_spec = arguments[1]
        _bm_cmt = arguments[arguments.index('comment') + 1] if 'comment' in arguments and arguments.index('comment') + 1 < len(arguments) else ''
        _bm_rules = _bm_ufw.setdefault('rules', [])
        for _bm_v6 in ([False, True] if _bm_ufw.get('ipv6', True) else [False]):
            _bm_ex = next((_r for _r in _bm_rules if _r['to'] == _bm_spec and bool(_r.get('v6')) == _bm_v6 and _r.get('action', 'ALLOW IN') == 'ALLOW IN'), None)
            if _bm_ex is not None:
                if _bm_cmt:
                    _bm_ex['comment'] = _bm_cmt
            else:
                _bm_rules.append({'to': _bm_spec, 'v6': _bm_v6, 'action': 'ALLOW IN', 'from': 'Anywhere (v6)' if _bm_v6 else 'Anywhere', 'comment': _bm_cmt})
        _bm_ufw_path.write_text(json.dumps(_bm_ufw, sort_keys=True))
        print('Rule added')
        sys.exit(0)
    if len(arguments) == 3 and arguments[0] == '--force' and arguments[1] == 'delete' and arguments[2].isdigit():
        _bm_num = int(arguments[2])
        _bm_rules = _bm_ufw.get('rules', [])
        if 1 <= _bm_num <= len(_bm_rules):
            del _bm_rules[_bm_num - 1]
            _bm_ufw_path.write_text(json.dumps(_bm_ufw, sort_keys=True))
            print('Rule deleted')
            sys.exit(0)
        sys.exit(1)
    sys.exit(0)
elif app == 'pufferpanel' and command == 'ufw':
    _pp_ufw_p = root / 'pufferpanel-ufw-state.json'
    if _pp_ufw_p.exists():
        _pp_ufw = json.loads(_pp_ufw_p.read_text(encoding='utf-8'))
    else:
        _pp_ufw = {
            'active': True,
            'ipv6': True,
            'rules': [{'to': '22/tcp', 'v6': False, 'action': 'ALLOW IN', 'from': 'Anywhere', 'comment': 'SSH'}],
        }
    if arguments == ['status']:
        print('Status: ' + ('active' if _pp_ufw.get('active') else 'inactive'))
        sys.exit(0)
    if arguments == ['status', 'numbered']:
        if not _pp_ufw.get('active'):
            print('Status: inactive')
            sys.exit(0)
        print('Status: active\n\n     To                         Action      From\n     --                         ------      ----')
        for _pp_idx, _pp_rule in enumerate(_pp_ufw.get('rules', []), start=1):
            _pp_to = _pp_rule['to'] + (' (v6)' if _pp_rule.get('v6') else '')
            _pp_act = _pp_rule.get('action', 'ALLOW IN')
            _pp_frm = _pp_rule.get('from', 'Anywhere (v6)' if _pp_rule.get('v6') else 'Anywhere')
            _pp_cmt = _pp_rule.get('comment', '')
            _pp_ln = f'[{_pp_idx:2d}] {_pp_to:<26s} {_pp_act:<11s} {_pp_frm}'
            if _pp_cmt:
                _pp_ln += f'  # {_pp_cmt}'
            print(_pp_ln)
        sys.exit(0)
    if len(arguments) >= 2 and arguments[0] == 'allow':
        _pp_spec = arguments[1]
        _pp_cmt = arguments[arguments.index('comment') + 1] if 'comment' in arguments and arguments.index('comment') + 1 < len(arguments) else ''
        _pp_rules = _pp_ufw.setdefault('rules', [])
        for _pp_v6 in ([False, True] if _pp_ufw.get('ipv6', True) else [False]):
            _pp_ex = next((_r for _r in _pp_rules if _r['to'] == _pp_spec and bool(_r.get('v6')) == _pp_v6 and _r.get('action', 'ALLOW IN') == 'ALLOW IN'), None)
            if _pp_ex is not None:
                if _pp_cmt:
                    _pp_ex['comment'] = _pp_cmt
            else:
                _pp_rules.append({'to': _pp_spec, 'v6': _pp_v6, 'action': 'ALLOW IN', 'from': 'Anywhere (v6)' if _pp_v6 else 'Anywhere', 'comment': _pp_cmt})
        _pp_ufw_p.write_text(json.dumps(_pp_ufw, sort_keys=True), encoding='utf-8')
        print('Rule added')
        sys.exit(0)
    if len(arguments) == 3 and arguments[0] == '--force' and arguments[1] == 'delete' and arguments[2].isdigit():
        _pp_num = int(arguments[2])
        _pp_rules = _pp_ufw.get('rules', [])
        if 1 <= _pp_num <= len(_pp_rules):
            del _pp_rules[_pp_num - 1]
            _pp_ufw_p.write_text(json.dumps(_pp_ufw, sort_keys=True), encoding='utf-8')
            print('Rule deleted')
            sys.exit(0)
        sys.exit(1)
    sys.exit(0)
elif app == 'pufferpanel' and command == 'crontab':
    if '-l' in arguments:
        sys.stderr.write('no crontab for pufferpanel\n')
        sys.exit(1)
    sys.exit(0)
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
elif app == 'bitmagnet' and command in ('psql', 'pg_dump', 'pg_restore', 'pg_isready', 'createdb', 'pg_lsclusters'):
    _bm_pg_path = root / 'bitmagnet-pg-state.json'
    _bm_pg = json.loads(_bm_pg_path.read_text()) if _bm_pg_path.exists() else {'databases': {}, 'roles': {}}
    if command == 'pg_lsclusters':
        _bm_apt_path = root / 'bitmagnet-apt-state.json'
        _bm_apt_pkgs = json.loads(_bm_apt_path.read_text()).get('packages', {}) if _bm_apt_path.exists() else {}
        if 'postgresql' in _bm_apt_pkgs or (root / 'active-postgresql.service').exists():
            print(f"16 main 5432 online postgres {root / 'var/lib/postgresql/16/main'} {root / 'var/log/aetherflow/postgresql-16-main.log'}")
        sys.exit(0)
    if command == 'pg_isready':
        if (root / 'active-postgresql.service').exists():
            print('127.0.0.1:5432 - accepting connections')
            sys.exit(0)
        sys.exit(2)
    if command == 'createdb':
        _bm_dn = next((_a for _a in reversed(arguments) if not _a.startswith('-')), 'bitmagnet')
        _bm_pg['databases'].setdefault(_bm_dn, {'owner': 'bitmagnet', 'data': 'fresh-empty', 'schema_version': '20250217000000'})
        _bm_pg_path.write_text(json.dumps(_bm_pg, sort_keys=True))
        sys.exit(0)
    if command == 'pg_dump':
        if failure == 'db-backup':
            sys.stderr.write('simulated pg_dump failure\n')
            sys.exit(1)
        _bm_dn = next((_a.split('=', 1)[1] for _a in arguments if _a.startswith('--dbname=')), '') or next((_a for _a in reversed(arguments) if not _a.startswith('-')), '')
        if _bm_dn not in _bm_pg['databases']:
            sys.stderr.write(f'pg_dump: database {_bm_dn} does not exist\n')
            sys.exit(1)
        _bm_snap = {'database': _bm_dn, 'data': _bm_pg['databases'][_bm_dn].get('data', 'fresh-empty')}
        print('-- AF_MOCK_PG_DUMP:' + json.dumps(_bm_snap, sort_keys=True))
        sys.exit(0)
    if command == 'pg_restore':
        sys.exit(0)
    _bm_db = ''
    _bm_files = []
    _bm_cmds = []
    for _bm_i, _bm_a in enumerate(arguments):
        if _bm_a.startswith('--dbname='):
            _bm_db = _bm_a.split('=', 1)[1]
        elif _bm_a == '-d' and _bm_i + 1 < len(arguments):
            _bm_db = arguments[_bm_i + 1]
        elif _bm_a == '-c' and _bm_i + 1 < len(arguments):
            _bm_cmds.append(arguments[_bm_i + 1])
        elif _bm_a.startswith('--command='):
            _bm_cmds.append(_bm_a.split('=', 1)[1])
        elif _bm_a.startswith('--file='):
            _bm_files.append(_bm_a.split('=', 1)[1])
        elif _bm_a == '-f' and _bm_i + 1 < len(arguments):
            _bm_files.append(arguments[_bm_i + 1])
    if any('SHOW server_version_num' in _c for _c in _bm_cmds):
        print('160004')
        sys.exit(0)
    if any('pg_database_size' in _c for _c in _bm_cmds):
        print('10485760')
        sys.exit(0)
    if any("to_regclass('public.goose_db_version')" in _c for _c in _bm_cmds):
        print('goose_db_version')
        sys.exit(0)
    if any('FROM public.goose_db_version' in _c for _c in _bm_cmds):
        _bm_sv = _bm_pg.get('databases', {}).get(_bm_db, {}).get('schema_version', '20250217000000')
        print(_bm_sv)
        sys.exit(0)
    if '--file=-' in arguments or '-' in _bm_files:
        sys.stdin.read()
        print('-- mock psql metadata for ' + _bm_db)
        sys.exit(0)
    if '--single-transaction' in arguments:
        if 'ROLLBACK' in _bm_cmds:
            if failure == 'db-preflight':
                sys.stderr.write('simulated preflight replay failure\n')
                sys.exit(1)
            sys.exit(0)
        for _bm_fp in _bm_files:
            if _bm_fp == '-':
                continue
            for _bm_ln in pathlib.Path(_bm_fp).read_text(encoding='utf-8').splitlines():
                if _bm_ln.startswith('-- AF_MOCK_PG_DUMP:'):
                    _bm_snap = json.loads(_bm_ln.split('-- AF_MOCK_PG_DUMP:', 1)[1])
                    _bm_tdb = _bm_snap['database']
                    if _bm_tdb != _bm_db:
                        sys.stderr.write('database mismatch in restore\n')
                        sys.exit(1)
                    if _bm_tdb in _bm_pg['databases']:
                        _bm_pg['databases'][_bm_tdb]['data'] = _bm_snap['data']
        _bm_pg_path.write_text(json.dumps(_bm_pg, sort_keys=True))
        sys.exit(0)
    sys.exit(0)
elif command in ('mysqldump', 'pg_dump'):
    print('-- fixture database backup')
elif command == 'psql' and app == 'miniflux':
    sql_input = sys.stdin.read() if '--file=-' in arguments else ' '.join(arguments)
    print('1' if 'FROM public.users' in sql_input else version)
elif app == 'glance' and command == 'htpasswd':
    _gl_ht = next((p for p in ('/usr/bin/htpasswd', '/bin/htpasswd') if os.path.isfile(p) and os.access(p, os.X_OK)), None)
    if _gl_ht:
        os.execv(_gl_ht, [_gl_ht, *arguments])
    _gl_user = arguments[-1] if arguments else 'glanceuser'
    _gl_pw = sys.stdin.buffer.read().rstrip(b'\r\n')
    if not _gl_pw:
        sys.exit(1)
    _gl_alpha = './ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789'
    _gl_dig = hashlib.sha512(_gl_pw).digest()
    _gl_body = ''.join(_gl_alpha[b & 63] for b in _gl_dig[:53])
    print(f'{_gl_user}:$2a$10${_gl_body}')
    sys.exit(0)
elif app == 'pufferpanel' and command == 'htpasswd':
    _pp_pw = sys.stdin.read().rstrip('\r\n')
    _pp_u = arguments[-1] if arguments else 'user'
    _pp_ab = './ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789'
    _pp_dg = hashlib.sha512(_pp_pw.encode('utf-8')).digest()
    _pp_bd = ''.join(_pp_ab[_b % len(_pp_ab)] for _b in _pp_dg[:53])
    print(f'{_pp_u}:$2y$10${_pp_bd}')
    sys.exit(0)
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
elif app == 'bitmagnet' and command == 'systemd-run':
    _bm_unit = ''
    _bm_on_active = ''
    _bm_cmd = []
    _bm_i = 0
    while _bm_i < len(arguments):
        _bm_a = arguments[_bm_i]
        if _bm_a == '--':
            _bm_cmd = arguments[_bm_i + 1:]
            break
        if _bm_a.startswith('--unit='):
            _bm_unit = _bm_a.split('=', 1)[1]
        elif _bm_a == '--unit' and _bm_i + 1 < len(arguments):
            _bm_unit = arguments[_bm_i + 1]
            _bm_i += 1
        elif _bm_a.startswith('--on-active='):
            _bm_on_active = _bm_a.split('=', 1)[1]
        elif _bm_a == '--on-active' and _bm_i + 1 < len(arguments):
            _bm_on_active = arguments[_bm_i + 1]
            _bm_i += 1
        _bm_i += 1
    _bm_sr_path = root / 'bitmagnet-systemd-run-state.json'
    _bm_sr = json.loads(_bm_sr_path.read_text()) if _bm_sr_path.exists() else {'timers': {}}
    if _bm_unit:
        _bm_sr.setdefault('timers', {})[_bm_unit] = {'unit': _bm_unit, 'on_active': _bm_on_active, 'cmd': _bm_cmd, 'armed': True}
    _bm_sr_path.write_text(json.dumps(_bm_sr, sort_keys=True))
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
elif command == 'java' and app == 'komga':
    if '-version' in arguments:
        sys.stderr.write('openjdk version "21.0.6" 2026-01-20\nOpenJDK Runtime Environment\n')
    sys.exit(0)
elif command == 'readeck' and app == 'readeck':
    if arguments and arguments[0] in ('version', '--version', '-version'):
        print(f'readeck version: {version}')
        sys.exit(0)
    if arguments and arguments[0] == 'user':
        import tomllib as _rd_tomllib
        _rd_cfg_path = arguments[arguments.index('-config') + 1] if '-config' in arguments and arguments.index('-config') + 1 < len(arguments) else str(root / 'etc/readeck/readeck.toml')
        _rd_user = arguments[arguments.index('-user') + 1] if '-user' in arguments and arguments.index('-user') + 1 < len(arguments) else ''
        _rd_dry = '-dry-run' in arguments
        _rd_json = '-json' in arguments
        _rd_group = arguments[arguments.index('-group') + 1] if '-group' in arguments and arguments.index('-group') + 1 < len(arguments) else 'user'
        _rd_email = arguments[arguments.index('-email') + 1] if '-email' in arguments and arguments.index('-email') + 1 < len(arguments) else f'{_rd_user}@localhost'
        _rd_cfg = _rd_tomllib.loads(pathlib.Path(_rd_cfg_path).read_text(encoding='utf-8'))
        _rd_data_dir = (_rd_cfg.get('main') or {}).get('data_directory', '') or str(root / 'var/lib/readeck')
        _rd_db_src = (_rd_cfg.get('database') or {}).get('source', '')
        _rd_sq_path = None
        if not _rd_db_src:
            _rd_sq_path = pathlib.Path(_rd_data_dir) / 'db.sqlite3'
        elif _rd_db_src.startswith(('sqlite3:', 'sqlite:')):
            _rd_rest = _rd_db_src.split(':', 1)[1].split('?', 1)[0]
            if _rd_rest.startswith('file:'):
                _rd_rest = _rd_rest[5:]
            if _rd_rest.startswith('///'):
                _rd_sq_path = pathlib.Path('/' + _rd_rest.lstrip('/'))
            elif os.path.isabs(_rd_rest):
                _rd_sq_path = pathlib.Path(_rd_rest)
            else:
                _rd_sq_path = pathlib.Path(os.getcwd()) / _rd_rest
        _rd_users = set()
        if _rd_sq_path is not None and _rd_sq_path.is_file() and not _rd_sq_path.is_symlink():
            for _rd_line in _rd_sq_path.read_text(encoding='utf-8', errors='replace').splitlines():
                if ':user=' in _rd_line:
                    _rd_parts = dict(_kv.split('=', 1) for _kv in _rd_line.split(':') if '=' in _kv)
                    if _rd_parts.get('user'):
                        _rd_users.add(_rd_parts['user'])
        _rd_exists = _rd_user in _rd_users
        if _rd_dry:
            _rd_res = {
                'exists': _rd_exists,
                'status': 'update' if _rd_exists else 'create',
                'message': f'User "{_rd_user}" successfully {"updated" if _rd_exists else "created"}',
                'flags': {'user': _rd_user, 'email': _rd_email, 'dry_run': True},
            }
            print(json.dumps(_rd_res) if _rd_json else _rd_res['message'])
            sys.exit(0)
        if '-password' not in arguments or arguments.index('-password') + 1 >= len(arguments):
            sys.stderr.write('readeck user requires -password env:VAR\n')
            sys.exit(1)
        _rd_pw_spec = arguments[arguments.index('-password') + 1]
        if not _rd_pw_spec.startswith('env:'):
            sys.stderr.write(f'readeck user password must use env:VAR, got {_rd_pw_spec!r}\n')
            sys.exit(1)
        _rd_pw_val = os.environ.get(_rd_pw_spec.split(':', 1)[1], '')
        if not _rd_pw_val:
            sys.stderr.write('readeck user password env var is empty\n')
            sys.exit(1)
        if _rd_sq_path is not None:
            _rd_pw_hash = hashlib.sha256(_rd_pw_val.encode('utf-8')).hexdigest()[:12]
            write_file(_rd_sq_path, f'readeck-db-v{version}:user={_rd_user}:group={_rd_group}:email={_rd_email}:pwhash={_rd_pw_hash}\n')
        _rd_res = {
            'exists': _rd_exists,
            'status': 'update' if _rd_exists else 'create',
            'message': f'User "{_rd_user}" successfully {"updated" if _rd_exists else "created"}',
            'flags': {'user': _rd_user, 'group': _rd_group, 'email': _rd_email, 'password': _rd_pw_spec},
        }
        print(json.dumps(_rd_res) if _rd_json else _rd_res['message'])
        sys.exit(0)
    print(f'readeck version: {version}')
    sys.exit(0)
elif command == 'argon2' and app == 'olivetin':
    if not arguments or '-id' not in arguments or '-e' not in arguments:
        sys.stderr.write('argon2 mock requires salt, -id, and -e\n')
        sys.exit(1)
    _ot_salt = arguments[0]
    if len(_ot_salt.encode('utf-8')) < 8:
        sys.stderr.write('Error: Salt is too short\n')
        sys.exit(1)
    _ot_pw = sys.stdin.buffer.read()
    if len(_ot_pw) < 1 or len(_ot_pw) >= 128:
        sys.stderr.write('Error: invalid password length\n')
        sys.exit(1)
    def _ot_flag(_flag, _default):
        if _flag in arguments and arguments.index(_flag) + 1 < len(arguments):
            return int(arguments[arguments.index(_flag) + 1])
        return _default
    _ot_t = _ot_flag('-t', 3)
    _ot_m = 1 << _ot_flag('-m', 12)
    _ot_p = _ot_flag('-p', 1)
    _ot_l = _ot_flag('-l', 32)
    _ot_sb64 = base64.b64encode(_ot_salt.encode('utf-8')).decode('ascii').rstrip('=')
    _ot_dig = hashlib.sha256(f'{_ot_m}:{_ot_t}:{_ot_p}:{_ot_l}:{_ot_salt}:'.encode('utf-8') + _ot_pw).digest()[:_ot_l]
    _ot_hb64 = base64.b64encode(_ot_dig).decode('ascii').rstrip('=')
    print(f'$argon2id$v=19$m={_ot_m},t={_ot_t},p={_ot_p}${_ot_sb64}${_ot_hb64}')
    sys.exit(0)
elif command == 'setpriv' and app == 'homebox':
    _hb_i = 0
    _hb_inner = []
    while _hb_i < len(arguments):
        _hb_a = arguments[_hb_i]
        if _hb_a == '--':
            _hb_inner = arguments[_hb_i + 1:]
            break
        if _hb_a in ('--reuid', '--regid'):
            _hb_i += 2
            continue
        if _hb_a.startswith(('--reuid=', '--regid=')) or _hb_a in ('--clear-groups', '--init-groups', '--no-new-privs', '--nnp'):
            _hb_i += 1
            continue
        _hb_inner = arguments[_hb_i:]
        break
    if not _hb_inner:
        sys.exit(1)
    os.execvp(_hb_inner[0], _hb_inner)
elif command == 'homebox' and app == 'homebox':
    _hb_web_host = os.environ.get('HBOX_WEB_HOST', '')
    if not _hb_web_host.startswith('unix?'):
        print(f'HomeBox {version}')
        sys.exit(0)
    import http.server, signal, socketserver, sqlite3, time, urllib.parse
    _hb_qs = urllib.parse.parse_qs(urllib.parse.urlparse(_hb_web_host).query)
    _hb_sock = (_hb_qs.get('path') or [''])[0]
    _hb_mode = (_hb_qs.get('mode') or ['600'])[0]
    if not _hb_sock:
        sys.stderr.write('Missing unix socket path\n')
        sys.exit(1)
    _hb_db_raw = os.environ.get('HBOX_DATABASE_SQLITE_PATH', '')
    _hb_db_file = pathlib.Path(_hb_db_raw.split('?', 1)[0]) if _hb_db_raw else (pathlib.Path(os.getcwd()) / 'homebox.db')
    _hb_stop = [False]
    def _hb_sig(_s, _f):
        _hb_stop[0] = True
    signal.signal(signal.SIGTERM, _hb_sig)
    signal.signal(signal.SIGINT, _hb_sig)
    class _HbHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format, *args):
            pass
        def do_GET(self):
            if self.path == '/api/v1/status':
                _ar = os.environ.get('HBOX_OPTIONS_ALLOW_REGISTRATION', 'false').lower() == 'true'
                _body = json.dumps({'health': True, 'title': 'Homebox', 'allowRegistration': _ar, 'build': {'version': f'v{version}'}}).encode('utf-8')
                self.send_response(200)
                self.send_header('Content-Type', 'application/json')
                self.send_header('Content-Length', str(len(_body)))
                self.end_headers()
                self.wfile.write(_body)
                return
            self.send_response(404)
            self.end_headers()
        def do_POST(self):
            if self.path == '/api/v1/users/register':
                _n = int(self.headers.get('Content-Length', '0'))
                _data = json.loads(self.rfile.read(_n).decode('utf-8'))
                _hb_db_file.parent.mkdir(parents=True, exist_ok=True)
                _conn = sqlite3.connect(str(_hb_db_file))
                try:
                    _conn.execute('CREATE TABLE IF NOT EXISTS users (id TEXT PRIMARY KEY, name TEXT NOT NULL, email TEXT NOT NULL UNIQUE, password TEXT NOT NULL)')
                    _conn.execute('INSERT INTO users (id, name, email, password) VALUES (?, ?, ?, ?)', ('u-1', _data.get('name', ''), _data.get('email', ''), 'hashed-pw'))
                    _conn.commit()
                finally:
                    _conn.close()
                self.send_response(204)
                self.send_header('Content-Length', '0')
                self.end_headers()
                return
            self.send_response(404)
            self.end_headers()
    class _HbUnixServer(socketserver.UnixStreamServer):
        allow_reuse_address = True
    if os.path.exists(_hb_sock) or os.path.islink(_hb_sock):
        os.unlink(_hb_sock)
    _hb_srv = _HbUnixServer(_hb_sock, _HbHandler)
    os.chmod(_hb_sock, int(_hb_mode, 8))
    _hb_srv.timeout = 0.05
    _hb_deadline = time.monotonic() + 30.0
    try:
        while not _hb_stop[0] and time.monotonic() < _hb_deadline:
            _hb_srv.handle_request()
    finally:
        _hb_srv.server_close()
        if os.path.exists(_hb_sock) or os.path.islink(_hb_sock):
            try:
                os.unlink(_hb_sock)
            except OSError:
                pass
    sys.exit(0)
elif command == 'ss' and app == 'mumble':
    _mb_cfg_port = '64738'
    _mb_cfg_host = ''
    for _mb_rel in ('etc/mumble/mumble-server.ini', 'etc/mumble-server.ini'):
        _mb_p = root / _mb_rel
        if _mb_p.is_file() and not _mb_p.is_symlink():
            _mb_sec = ''
            for _mb_line in _mb_p.read_text(encoding='utf-8', errors='replace').splitlines():
                _mb_sm = re.match(r'^\s*\[([^\]]+)\]\s*$', _mb_line)
                if _mb_sm:
                    _mb_sec = _mb_sm.group(1).strip()
                    continue
                if _mb_sec != '' and _mb_sec.lower() != 'general':
                    continue
                _mb_kv = re.match(r'^[ \t]*([A-Za-z0-9_.-]+)[ \t]*=[ \t]*(.*)$', _mb_line)
                if _mb_kv:
                    _mb_k = _mb_kv.group(1).lower()
                    _mb_v = _mb_kv.group(2).split(';', 1)[0].strip().strip('"\'')
                    if _mb_k == 'port' and _mb_v.isdigit():
                        _mb_cfg_port = _mb_v
                    elif _mb_k == 'host':
                        _mb_cfg_host = _mb_v
            break
    _mb_qport = ''
    for _mb_a in arguments:
        _mb_m = re.search(r'sport\s*=\s*:([0-9]+)', _mb_a)
        if _mb_m:
            _mb_qport = _mb_m.group(1)
    if (root / 'active-mumble-server.service').exists() and failure != 'readiness' and (not _mb_qport or _mb_qport == _mb_cfg_port):
        _mb_binds = _mb_cfg_host.split() if _mb_cfg_host else ['[::]']
        _mb_is_udp = any(_a.startswith('-') and 'u' in _a[1:] for _a in arguments)
        _mb_is_tcp = any(_a.startswith('-') and 't' in _a[1:] for _a in arguments) or not _mb_is_udp
        for _mb_b in _mb_binds:
            _mb_disp = f'[{_mb_b}]' if (':' in _mb_b and not _mb_b.startswith('[')) else _mb_b
            _mb_peer = '[::]:*' if ':' in _mb_disp else '0.0.0.0:*'
            if _mb_is_tcp:
                print(f'LISTEN 0 128 {_mb_disp}:{_mb_cfg_port} {_mb_peer} users:(("mumble-server",pid=123,fd=10))')
            if _mb_is_udp:
                print(f'UNCONN 0 0 {_mb_disp}:{_mb_cfg_port} {_mb_peer} users:(("mumble-server",pid=123,fd=11))')
    sys.exit(0)
elif command == 'debconf-set-selections' and app == 'mumble':
    sys.stdin.read()
    sys.exit(0)
elif command in ('mumble-server', 'murmurd') and app == 'mumble':
    if '-supw' in arguments:
        sys.stderr.write('SECURITY VIOLATION: -supw must never be used on argv\n')
        sys.exit(99)
    if '-readsupw' in arguments:
        import contextlib, sqlite3
        _mb_raw = sys.stdin.buffer.read()
        _mb_pw = _mb_raw[:254].split(b'\n', 1)[0].split(b'\r', 1)[0].decode('latin-1')
        if not _mb_pw:
            sys.stderr.write('Empty SuperUser password on stdin\n')
            sys.exit(1)
        _mb_ini_p = pathlib.Path(arguments[arguments.index('-ini') + 1]) if '-ini' in arguments and arguments.index('-ini') + 1 < len(arguments) else (root / 'etc/mumble/mumble-server.ini')
        _mb_db_str = ''
        if _mb_ini_p.is_file() and not _mb_ini_p.is_symlink():
            _mb_sec = ''
            for _mb_line in _mb_ini_p.read_text(encoding='utf-8', errors='replace').splitlines():
                _mb_sm = re.match(r'^\s*\[([^\]]+)\]\s*$', _mb_line)
                if _mb_sm:
                    _mb_sec = _mb_sm.group(1).strip()
                    continue
                if _mb_sec != '' and _mb_sec.lower() != 'general':
                    continue
                _mb_kv = re.match(r'^[ \t]*database[ \t]*=[ \t]*(.*)$', _mb_line, re.IGNORECASE)
                if _mb_kv:
                    _mb_db_str = _mb_kv.group(1).split(';', 1)[0].strip().strip('"\'')
        _mb_db = pathlib.Path(_mb_db_str) if _mb_db_str else (root / 'var/lib/mumble-server/mumble-server.sqlite')
        if not _mb_db.resolve().is_relative_to(root.resolve()):
            raise RuntimeError('Fixture database write escaped root: ' + str(_mb_db))
        _mb_db.parent.mkdir(parents=True, exist_ok=True)
        with contextlib.closing(sqlite3.connect(str(_mb_db))) as _mb_conn, _mb_conn:
            _mb_conn.execute('CREATE TABLE IF NOT EXISTS users (server_id INTEGER NOT NULL, user_id INTEGER NOT NULL, name TEXT NOT NULL, pw TEXT, PRIMARY KEY (server_id, user_id))')
            _mb_conn.execute("INSERT OR REPLACE INTO users(server_id, user_id, name, pw) VALUES (1, 0, 'SuperUser', ?)", (_mb_pw,))
        print("Password for 'SuperUser' set")
        sys.exit(0)
    sys.exit(0)
elif command == 'glance' and app == 'glance':
    if len(arguments) == 1 and arguments[0] in ('--version', '-v', 'version'):
        print(f'v{version}')
        sys.exit(0)
    _gl_cfg = 'glance.yml'
    _gl_pos = []
    _gl_i = 0
    while _gl_i < len(arguments):
        if arguments[_gl_i] == '--config' and _gl_i + 1 < len(arguments):
            _gl_cfg = arguments[_gl_i + 1]
            _gl_i += 2
            continue
        if arguments[_gl_i].startswith('--config='):
            _gl_cfg = arguments[_gl_i].split('=', 1)[1]
            _gl_i += 1
            continue
        _gl_pos.append(arguments[_gl_i])
        _gl_i += 1
    if _gl_pos and _gl_pos[0] == 'password:hash':
        sys.stderr.write('ERROR: installer must never pass plaintext password on argv via password:hash\n')
        sys.exit(99)
    _gl_inc_re = re.compile(r'(?m)^([ \t]*)(?:-[ \t]*)?(?:!|\$)include:[ \t]*(.+)$')
    def _gl_expand(_path, _depth=0):
        if _depth > 20:
            raise ValueError('recursion depth limit of 20 reached')
        _p = pathlib.Path(_path).resolve()
        _txt = _p.read_text(encoding='utf-8')
        def _repl(_m):
            _ind = _m.group(1)
            _inc = pathlib.Path(_m.group(2).strip())
            if not _inc.is_absolute():
                _inc = _p.parent / _inc
            _sub = _gl_expand(_inc, _depth + 1)
            return '\n'.join((_ind + _ln) if _ln else '' for _ln in _sub.splitlines())
        return _gl_inc_re.sub(_repl, _txt)
    if _gl_pos == ['config:print']:
        try:
            _gl_res = _gl_expand(_gl_cfg)
        except Exception as _exc:
            sys.stderr.write(f'Could not parse config file: {_exc}\n')
            sys.exit(1)
        sys.stdout.write(_gl_res + ('' if _gl_res.endswith('\n') else '\n'))
        sys.exit(0)
    if _gl_pos == ['config:validate']:
        try:
            _gl_raw = _gl_expand(_gl_cfg)
        except Exception as _exc:
            sys.stderr.write(f'Could not parse config file: {_exc}\n')
            sys.exit(1)
        if re.search(r'(^|[^\\])\$\{', _gl_raw, re.MULTILINE):
            sys.stderr.write('Config file is invalid: parsing variable: environment variable not found\n')
            sys.exit(1)
        if re.search(r'(?m)^[ \t]+port[ \t]*:[ \t]*0[0-9]+[ \t]*(?:#.*)?$', _gl_raw):
            sys.stderr.write('Config file is invalid: leading-zero port\n')
            sys.exit(1)
        try:
            import yaml as _gl_yaml
        except ImportError:
            _gl_yaml = None
        if _gl_yaml is not None:
            try:
                _gl_doc = _gl_yaml.safe_load(_gl_raw)
            except _gl_yaml.YAMLError as _exc:
                sys.stderr.write(f'Config file is invalid: YAML syntax error: {_exc}\n')
                sys.exit(1)
            if not isinstance(_gl_doc, dict):
                sys.stderr.write('Config file is invalid: top-level must be mapping\n')
                sys.exit(1)
            _gl_pages = _gl_doc.get('pages')
            if not isinstance(_gl_pages, list) or len(_gl_pages) == 0:
                sys.stderr.write('Config file is invalid: no pages configured\n')
                sys.exit(1)
            for _gl_idx, _gl_page in enumerate(_gl_pages, 1):
                _gl_cols = _gl_page.get('columns') if isinstance(_gl_page, dict) else None
                if not isinstance(_gl_cols, list) or len(_gl_cols) == 0 or len(_gl_cols) > 3:
                    sys.stderr.write(f'Config file is invalid: page {_gl_idx} columns invalid\n')
                    sys.exit(1)
                if sum(1 for _c in _gl_cols if isinstance(_c, dict) and _c.get('size') == 'full') not in (1, 2):
                    sys.stderr.write(f'Config file is invalid: page {_gl_idx} must have 1 or 2 full columns\n')
                    sys.exit(1)
            _gl_srv = _gl_doc.get('server') or {}
            if isinstance(_gl_srv, dict) and _gl_srv.get('assets-path'):
                _gl_ap = pathlib.Path(_gl_srv['assets-path'])
                if not _gl_ap.is_absolute():
                    _gl_ap = pathlib.Path(os.getcwd()) / _gl_ap
                if not _gl_ap.is_dir():
                    sys.stderr.write(f"Config file is invalid: assets directory does not exist: {_gl_srv['assets-path']}\n")
                    sys.exit(1)
            _gl_auth = _gl_doc.get('auth')
            if isinstance(_gl_auth, dict) and isinstance(_gl_auth.get('users'), dict):
                for _gl_un, _gl_uo in _gl_auth['users'].items():
                    if len(str(_gl_un)) < 3:
                        sys.stderr.write('Config file is invalid: usernames must be at least 3 characters\n')
                        sys.exit(1)
                    _gl_pw = _gl_uo.get('password', '') if isinstance(_gl_uo, dict) else ''
                    _gl_pwh = _gl_uo.get('password-hash', '') if isinstance(_gl_uo, dict) else ''
                    if not _gl_pw and not _gl_pwh:
                        sys.stderr.write(f'Config file is invalid: user {_gl_un} must have password or password-hash\n')
                        sys.exit(1)
        sys.exit(0)
    print(f'v{version}')
    sys.exit(0)
elif app == 'collabora' and command == 'apt-mark':
    import fnmatch as _cb_fnmatch
    _cb_state_path = root / 'collabora-apt-state.json'
    _cb_state = json.loads(_cb_state_path.read_text()) if _cb_state_path.exists() else {'packages': {}}
    if arguments and arguments[0] == 'showauto':
        _cb_pats = arguments[1:]
        for _cb_p in sorted(_cb_state['packages'].keys()):
            _cb_info = _cb_state['packages'][_cb_p]
            if _cb_info.get('status') != 'installed' or not _cb_info.get('auto', False):
                continue
            if not _cb_pats or any(_cb_fnmatch.fnmatchcase(_cb_p, _pat) for _pat in _cb_pats):
                print(_cb_p)
        sys.exit(0)
    if arguments and arguments[0] in ('auto', 'manual'):
        _cb_auto = arguments[0] == 'auto'
        for _cb_p in [a for a in arguments[1:] if not a.startswith('-')]:
            _cb_info = _cb_state['packages'].get(_cb_p)
            if not _cb_info or _cb_info.get('status') != 'installed':
                sys.stderr.write(f'E: Unable to locate package {_cb_p}\n')
                sys.exit(100)
            _cb_info['auto'] = _cb_auto
        _cb_state_path.write_text(json.dumps(_cb_state, sort_keys=True))
        sys.exit(0)
    sys.exit(0)
elif command == 'opengist' and app == 'opengist':
    if arguments and arguments[0] in ('version', '--version', '-v'):
        print(f'Opengist {version}')
        sys.exit(0)
    _og_cfg_path = ''
    _og_idx = 0
    while _og_idx < len(arguments):
        if arguments[_og_idx] in ('--config', '-c') and _og_idx + 1 < len(arguments):
            _og_cfg_path = arguments[_og_idx + 1]
            _og_idx += 2
        else:
            break
    _og_sub = arguments[_og_idx:]
    if len(_og_sub) >= 2 and _og_sub[0] == 'admin' and _og_sub[1] == 'create-user':
        import posixpath, sqlite3, urllib.parse
        _og_sargs = _og_sub[2:]
        if '--password' in _og_sargs or '-p' in _og_sargs:
            sys.stderr.write('Password must never be passed on argv\n')
            sys.exit(1)
        if '--password-stdin' not in _og_sargs or '--username' not in _og_sargs:
            sys.stderr.write('Missing --username or --password-stdin\n')
            sys.exit(1)
        _og_uname = _og_sargs[_og_sargs.index('--username') + 1]
        _og_is_admin = '--admin' in _og_sargs
        _og_pw = sys.stdin.readline().rstrip('\r\n')
        if not _og_pw:
            sys.stderr.write('Empty password on stdin\n')
            sys.exit(1)
        if not _og_cfg_path or not pathlib.Path(_og_cfg_path).is_file():
            sys.stderr.write(f'Missing config file: {_og_cfg_path}\n')
            sys.exit(1)
        _og_vals = {}
        for _og_line in pathlib.Path(_og_cfg_path).read_text(encoding='utf-8').splitlines():
            _og_st = _og_line.strip()
            if not _og_st or _og_st.startswith('#') or _og_line[0] in (' ', '\t'):
                continue
            _og_m = re.match(r'^([A-Za-z0-9_.-]+)\s*:\s*(.*)$', _og_st)
            if not _og_m:
                continue
            _og_k, _og_v = _og_m.group(1), _og_m.group(2).strip()
            if _og_v and _og_v[0] in ('"', "'"):
                _og_q = _og_v[0]
                _og_eq = _og_v.find(_og_q, 1)
                _og_v = _og_v[1:_og_eq] if _og_eq != -1 else _og_v.strip(_og_q)
            else:
                _og_mc = re.search(r'(?:^|[ \t])#', _og_v)
                if _og_mc:
                    _og_v = _og_v[:_og_mc.start()]
                _og_v = _og_v.strip()
            _og_vals[_og_k] = _og_v
        _og_home = _og_vals.get('opengist-home', '').strip() or str(root / 'var/lib/opengist')
        _og_raw_uri = _og_vals.get('db-uri', 'opengist.db').strip() or 'opengist.db'
        _og_parsed = urllib.parse.urlparse(_og_raw_uri)
        _og_scheme = _og_parsed.scheme.lower()
        if _og_scheme == '':
            _og_db = pathlib.Path(posixpath.normpath(posixpath.join(_og_home, _og_raw_uri.lstrip('/'))))
        elif _og_scheme == 'file':
            _og_pp = urllib.parse.unquote(_og_parsed.path or '')
            _og_db = pathlib.Path(posixpath.normpath(_og_pp)) if _og_pp.startswith('/') else (pathlib.Path(os.getcwd()) / _og_pp)
        else:
            sys.stderr.write(f'Unsupported db-uri scheme in mock: {_og_raw_uri}\n')
            sys.exit(1)
        _og_db.parent.mkdir(parents=True, exist_ok=True)
        _og_conn = sqlite3.connect(str(_og_db))
        try:
            _og_conn.execute('CREATE TABLE IF NOT EXISTS users (id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT UNIQUE NOT NULL, password_len INTEGER NOT NULL, is_admin INTEGER NOT NULL)')
            _og_conn.execute('CREATE TABLE IF NOT EXISTS admin_settings ("key" TEXT UNIQUE NOT NULL, "value" TEXT NOT NULL)')
            for _og_sk, _og_sv in (('disable-signup', '0'), ('require-login', '0'), ('allow-gists-without-login', '0'), ('disable-login-form', '0'), ('disable-gravatar', '0')):
                _og_conn.execute('INSERT OR IGNORE INTO admin_settings ("key", "value") VALUES (?, ?)', (_og_sk, _og_sv))
            _og_conn.execute('INSERT OR IGNORE INTO users (username, password_len, is_admin) VALUES (?, ?, ?)', (_og_uname, len(_og_pw), 1 if _og_is_admin else 0))
            _og_conn.commit()
        finally:
            _og_conn.close()
        print(f'User {_og_uname} has been created' + (' with administrator privileges' if _og_is_admin else '') + '.')
        sys.exit(0)
    print(f'Opengist {version}')
    sys.exit(0)
elif command == 'find' and app == 'houndarr':
    _hd_roots = []
    _hd_i = 0
    while _hd_i < len(arguments) and arguments[_hd_i] in ('-P', '-H', '-L'):
        _hd_i += 1
    while _hd_i < len(arguments) and not arguments[_hd_i].startswith(('-', '(', '!')):
        _hd_roots.append(arguments[_hd_i])
        _hd_i += 1
    _hd_root_res = root.resolve()
    if not _hd_roots or not all(pathlib.Path(_p).resolve().is_relative_to(_hd_root_res) for _p in _hd_roots):
        sys.exit(0)
    os.execv('/usr/bin/find', ['/usr/bin/find', *arguments])
elif app == 'tuwunel' and command == 'gpgconf':
    sys.exit(0)
elif app == 'tuwunel' and command == 'tuwunel':
    print(f'tuwunel {version}')
    sys.exit(0)
elif app == 'changedetection' and command == 'find':
    _cd_paths = [a for a in arguments if a.startswith('/')]
    if _cd_paths and any(not pathlib.Path(p).resolve().is_relative_to(root.resolve()) for p in _cd_paths):
        sys.exit(0)
    os.execv('/usr/bin/find', ['/usr/bin/find', *arguments])
elif app == 'changedetection' and command in ('ipcs', 'ipcrm', 'atq', 'atrm'):
    sys.exit(0)
elif app == 'stirling-pdf' and command == 'java':
    _sp_st_path = root / 'stirling-pdf-state.json'
    _sp_st = json.loads(_sp_st_path.read_text()) if _sp_st_path.exists() else {}
    if _sp_st.get('installed_jre_pkg') != 'temurin-25-jre':
        sys.exit(127)
    if '-version' in arguments:
        sys.stderr.write('openjdk version "25.0.1" 2026-10-20 LTS\nOpenJDK Runtime Environment Temurin\n')
    sys.exit(0)
elif app == 'stirling-pdf' and command == 'gpgconf':
    sys.exit(0)
elif app == 'bitmagnet' and command == 'bitmagnet':
    print(f'bitmagnet v{version}')
    sys.exit(0)
elif app == 'pufferpanel' and command == 'pufferpanel':
    if 'db' in arguments and 'upgrade' in arguments:
        import sqlite3 as _pp_sql
        def _pp_fold(_o):
            if isinstance(_o, dict): return {str(_k).lower(): _pp_fold(_v) for _k, _v in _o.items()}
            if isinstance(_o, list): return [_pp_fold(_x) for _x in _o]
            return _o
        _pp_cfg_p = root / 'etc/pufferpanel/config.json'
        _pp_cfg = _pp_fold(json.loads(_pp_cfg_p.read_text(encoding='utf-8'))) if _pp_cfg_p.is_file() else {}
        _pp_db_cfg = _pp_cfg.get('panel', {}).get('database', {})
        _pp_db_p = root / 'var/lib/pufferpanel/database.db'
        if str(_pp_db_cfg.get('dialect') or 'sqlite3').strip().lower() == 'sqlite3':
            _pp_u = str(_pp_db_cfg.get('url') or '').strip()
            if _pp_u:
                _pp_b = _pp_u.split('?', 1)[0].split('#', 1)[0]
                if _pp_b.startswith('file:'):
                    _pp_b = _pp_b[5:]
                if _pp_b.startswith('/'):
                    _pp_db_p = pathlib.Path(_pp_b)
            _pp_db_p.parent.mkdir(parents=True, exist_ok=True)
            _pp_dp_path = root / 'pufferpanel-dpkg-state.json'
            _pp_dpkg = json.loads(_pp_dp_path.read_text(encoding='utf-8')) if _pp_dp_path.exists() else {}
            _pp_ver = _pp_dpkg.get('pufferpanel', {}).get('version', version)
            _pp_c = _pp_sql.connect(str(_pp_db_p))
            try:
                _pp_c.executescript(
                    'CREATE TABLE IF NOT EXISTS users (id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL UNIQUE, email TEXT NOT NULL UNIQUE, password TEXT NOT NULL, otp_secret TEXT DEFAULT "", otp_active INTEGER NOT NULL DEFAULT 0, allow_passwordless_login INTEGER NOT NULL DEFAULT 1, created_at TEXT, updated_at TEXT);'
                    'CREATE TABLE IF NOT EXISTS permissions (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER, client_id INTEGER, server_identifier TEXT, scopes TEXT NOT NULL DEFAULT "");'
                    'CREATE TABLE IF NOT EXISTS sessions (id INTEGER PRIMARY KEY AUTOINCREMENT, token TEXT NOT NULL UNIQUE, expiration_time TEXT NOT NULL, user_id INTEGER, client_id INTEGER, server_identifier TEXT);'
                    'CREATE TABLE IF NOT EXISTS schema_meta (key TEXT PRIMARY KEY, value TEXT);'
                )
                _pp_c.execute("INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('ver', ?)", (_pp_ver,))
                _pp_c.commit()
            finally:
                _pp_c.close()
        sys.exit(0)
    print(version)
    sys.exit(0)
elif app == 'pufferpanel' and command in ('atq', 'atrm'):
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
        # Kiwix, Owncast and BookStack: extra host commands their installers invoke.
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
        # The OliveTin installer only accepts the 3000.x release series (OLIVETIN_MAJOR_PREFIX), but the
        # generic fixture version is 2.1.0: report a 3000.x tag unless the test sets AF_TARGET_VERSION.
        if self.app == "olivetin":
            overrides += r'''github_latest_tag() { local _v="${AF_TARGET_VERSION:-${AF_FIXTURE_VERSION:-3000.24.1}}"; _v="${_v#v}"; if [[ -z "${AF_TARGET_VERSION:-}" && "$_v" != 3000.* ]]; then _v="3000.24.1"; fi; [[ "${3:-}" != false ]] || printf v; printf '%s\n' "$_v"; }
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
        if app == "komga":
            self.root.chmod(0o755)
            for name in ("java", "apt-cache"):
                for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                    shutil.copyfile(self.root / "host-command", directory / name)
                    (directory / name).chmod(0o755)
            jvm_java = self.root / "usr/lib/jvm/java-21-openjdk-amd64/bin/java"
            jvm_java.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(self.root / "host-command", jvm_java)
            jvm_java.chmod(0o755)
            for directory in (
                self.commands,
                self.root / "usr",
                self.root / "usr/bin",
                self.root / "usr/lib",
                self.root / "usr/lib/jvm",
                self.root / "usr/lib/jvm/java-21-openjdk-amd64",
                self.root / "usr/lib/jvm/java-21-openjdk-amd64/bin",
            ):
                directory.chmod(0o755)
            tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", tcp_header)
            self.file("proc/net/tcp6", tcp_header)
        if app == "copyparty":
            (self.root / "var/tmp").mkdir(parents=True, exist_ok=True)
            (self.root / "var/tmp").chmod(0o755)
            tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", tcp_header)
            self.file("proc/net/tcp6", tcp_header)
        if app == "readeck":
            creds = self.file(
                "var/lib/aetherflow/.master.creds",
                json.dumps({"username": "admin", "password": "bootstrap-password", "ha1": "fixture-ha1"}) + "\n",
            )
            creds.chmod(0o600)
            tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", tcp_header)
            self.file("proc/net/tcp6", tcp_header)
        if app == "olivetin":
            for name in ("argon2", "groupadd"):
                for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                    shutil.copyfile(self.root / "host-command", directory / name)
                    (directory / name).chmod(0o755)
            (self.root / "var/tmp").mkdir(parents=True, exist_ok=True)
            (self.root / "var/tmp").chmod(0o755)
        if app == "kapowarr":
            creds = self.file(
                "var/lib/aetherflow/.master.creds",
                json.dumps({"username": "admin", "password": "bootstrap-password", "ha1": "fixture-ha1"}) + "\n",
            )
            creds.chmod(0o600)
            tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", tcp_header)
            self.file("proc/net/tcp6", tcp_header)
        if app == "homebox":
            for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                shutil.copyfile(self.root / "host-command", directory / "setpriv")
                (directory / "setpriv").chmod(0o755)
            (self.root / "var/tmp").mkdir(parents=True, exist_ok=True)
            (self.root / "var/tmp").chmod(0o755)
            self.file(
                "var/lib/aetherflow/.master.creds",
                json.dumps({"username": "admin", "password": "bootstrap-password", "ha1": "fixture-ha1"}) + "\n",
            ).chmod(0o600)
            tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", tcp_header)
            self.file("proc/net/tcp6", tcp_header)
            (self.root / "proc/net").chmod(0o755)
        if app == "actualbudget":
            self.file(
                "var/lib/aetherflow/.master.creds",
                "MASTER_USER=admin\nMASTER_PASS=bootstrap-password\nMASTER_HA1=fixture-ha1\n",
            ).chmod(0o600)
            (self.root / "var/lib/aetherflow").chmod(0o755)
            tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", tcp_header)
            self.file("proc/net/tcp6", tcp_header)
            (self.root / "proc").chmod(0o755)
            (self.root / "proc/net").chmod(0o755)
            (self.root / "var/tmp").mkdir(parents=True, exist_ok=True)
            (self.root / "var/tmp").chmod(0o755)
        if app == "mumble":
            for name in ("debconf-set-selections", "ss"):
                for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                    shutil.copyfile(self.root / "host-command", directory / name)
                    (directory / name).chmod(0o755)
        if app == "glance":
            (self.root / "var/tmp").mkdir(parents=True, exist_ok=True)
            (self.root / "var/tmp").chmod(0o755)
            self.file(
                "var/lib/aetherflow/.master.creds",
                "MASTER_USER=admin\nMASTER_PASS=bootstrap-password\nMASTER_HA1=fixture-ha1\n",
            ).chmod(0o600)
            (self.root / "var/lib/aetherflow").chmod(0o755)
            tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", tcp_header)
            self.file("proc/net/tcp6", tcp_header)
            (self.root / "proc").chmod(0o755)
            (self.root / "proc/net").chmod(0o755)
        if app == "collabora":
            for name in ("apt-cache", "apt-mark"):
                for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                    shutil.copyfile(self.root / "host-command", directory / name)
                    (directory / name).chmod(0o755)
            self.file(
                "proc/meminfo",
                "MemTotal:       8388608 kB\nMemFree:        4194304 kB\nMemAvailable:   6291456 kB\n",
            )
            (self.root / "proc").chmod(0o755)
            _cb_key_bytes = b"\x99\x01\x0d\x04COLLABORA-TEST-BINARY-KEYRING-V1\n"
            _cb_key_path = self.root / "fixture-keyring.gpg"
            _cb_key_path.write_bytes(_cb_key_bytes)
            _cb_key_path.chmod(0o644)
            _cb_key_sha = hashlib.sha256(_cb_key_bytes).hexdigest()
            self.file(
                "fixture-vendor-coolwsd.xml",
                '<?xml version="1.0" encoding="utf-8"?>\n'
                '<config>\n'
                '    <server_name desc="External hostname:port" type="string" default=""></server_name>\n'
                '    <num_prespawn_children type="uint" default="4">4</num_prespawn_children>\n'
                '    <fetch_update_check type="uint" default="10">10</fetch_update_check>\n'
                '    <allow_update_popup type="bool" default="true">true</allow_update_popup>\n'
                '    <home_mode><enable type="bool" default="false">false</enable></home_mode>\n'
                '    <languagetool><enabled type="bool" default="false">false</enabled></languagetool>\n'
                '    <deepl><enabled type="bool" default="false">false</enabled></deepl>\n'
                '    <remote_font_config><url type="string" default="">https://example.invalid/fonts.json</url></remote_font_config>\n'
                '    <net desc="Network settings">\n'
                '        <proto type="string" default="all">all</proto>\n'
                '        <listen type="string" default="any">any</listen>\n'
                '        <post_allow desc="Allow/deny client IP address for POST(REST).">\n'
                '            <host desc="The IPv4 private 192.168.0.0/16 block.">192.168.0.0/16</host>\n'
                '            <host desc="The IPv4 loopback (localhost) address.">127.0.0.1/32</host>\n'
                '            <host desc="The IPv6 loopback (localhost) address.">::1/128</host>\n'
                '            <host desc="The IPv4 private 172.16.0.0/12 block.">172.16.0.0/12</host>\n'
                '            <host desc="The IPv4 private 10.0.0.0/8 block (Podman).">10.0.0.0/8</host>\n'
                '        </post_allow>\n'
                '        <lok_allow desc="Allowed hosts as an external data source inside edited files."></lok_allow>\n'
                '    </net>\n'
                '    <ssl desc="SSL settings">\n'
                '        <enable type="bool" default="true">true</enable>\n'
                '        <termination type="bool" default="false">false</termination>\n'
                '    </ssl>\n'
                '    <storage desc="Backend storage">\n'
                '        <filesystem allow="false" />\n'
                '        <wopi desc="Allow/deny wopi storage." allow="true">\n'
                '            <host allow="true">.*</host>\n'
                '            <alias_groups mode="first" />\n'
                '        </wopi>\n'
                '    </storage>\n'
                '    <admin_console desc="Web admin console settings.">\n'
                '        <enable type="bool" default="true">true</enable>\n'
                '        <enable_pam type="bool" default="false">false</enable_pam>\n'
                '        <username></username>\n'
                '        <password>legacy-plaintext</password>\n'
                '    </admin_console>\n'
                '</config>\n',
            )
            self.file(
                "fixture-discovery.xml",
                '<?xml version="1.0" encoding="utf-8"?>\n'
                '<wopi-discovery>\n'
                '  <net-zone name="external-http">\n'
                '    <app name="application/vnd.oasis.opendocument.text">\n'
                '      <action ext="odt" name="edit" urlsrc="https://collabora.fixture.example/browser/dist/cool.html?"/>\n'
                '    </app>\n'
                '  </net-zone>\n'
                '</wopi-discovery>\n',
            )
            _cb_common_extra = f': "${{AF_COLLABORA_KEY_SHA256:={_cb_key_sha}}}"\nexport AF_COLLABORA_KEY_SHA256\n'
            for _cb_common_rel in ("opt/AetherFlow/packages/common.sh", "packages/common.sh"):
                self.file(_cb_common_rel, (self.root / _cb_common_rel).read_text() + _cb_common_extra)
        if app == "opengist":
            (self.root / "var/tmp").mkdir(parents=True, exist_ok=True)
            (self.root / "var/tmp").chmod(0o755)
            self.file(
                "var/lib/aetherflow/.master.creds",
                json.dumps({"username": "admin", "password": "bootstrap-password", "ha1": "fixture-ha1"}) + "\n",
            ).chmod(0o600)
            tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", tcp_header)
            self.file("proc/net/tcp6", tcp_header)
            (self.root / "proc/net").chmod(0o755)
        if app == "houndarr":
            for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                shutil.copyfile(self.root / "host-command", directory / "find")
                (directory / "find").chmod(0o755)
            (self.root / "var/tmp").mkdir(parents=True, exist_ok=True)
            (self.root / "var/tmp").chmod(0o755)
            self.file(
                "var/lib/aetherflow/.master.creds",
                json.dumps({"username": "admin", "password": "bootstrap-password", "ha1": "fixture-ha1"}) + "\n",
            ).chmod(0o600)
            (self.root / "var/lib/aetherflow").chmod(0o755)
            tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", tcp_header)
            self.file("proc/net/tcp6", tcp_header)
            (self.root / "proc").chmod(0o755)
            (self.root / "proc/net").chmod(0o755)
        if app == "tuwunel":
            for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                shutil.copyfile(self.root / "host-command", directory / "gpgconf")
                (directory / "gpgconf").chmod(0o755)
            (self.root / "var/tmp").mkdir(parents=True, exist_ok=True)
            (self.root / "var/tmp").chmod(0o755)
            _tw_key_json = json.dumps({
                "primary_fpr": "676A7C65B0461DC24DB792A356FF52E2711A8833",
                "sub_fpr": "CC8ECDB8045D04DD0EB6D319BF933A67DCA0EDFF",
                "key_secret": "tuwunel-fixture-signing-key-v1",
            }, sort_keys=True) + "\n"
            _tw_key_path = self.file("tuwunel-release-key.asc", _tw_key_json)
            _tw_key_sha = hashlib.sha256(_tw_key_path.read_bytes()).hexdigest()
            _tw_zst_bytes = subprocess.run(
                ["zstd", "-q", "-c"],
                input=(self.root / "host-command").read_bytes(),
                stdout=subprocess.PIPE,
                check=True,
            ).stdout
            _tw_zst_path = self.root / "tuwunel.zst"
            _tw_zst_path.write_bytes(_tw_zst_bytes)
            _tw_zst_path.chmod(0o644)
            _tw_common_extra = f': "${{AF_TUWUNEL_GPG_KEY_SHA256:={_tw_key_sha}}}"\nexport AF_TUWUNEL_GPG_KEY_SHA256\n'
            for _tw_common_rel in ("opt/AetherFlow/packages/common.sh", "packages/common.sh"):
                self.file(_tw_common_rel, (self.root / _tw_common_rel).read_text() + _tw_common_extra)
        if app == "changedetection":
            for name in ("find", "ipcs", "ipcrm", "atq", "atrm"):
                for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                    shutil.copyfile(self.root / "host-command", directory / name)
                    (directory / name).chmod(0o755)
            (self.root / "var/tmp").mkdir(parents=True, exist_ok=True)
            (self.root / "var/tmp").chmod(0o755)
            self.file(
                "var/lib/aetherflow/.master.creds",
                json.dumps({"username": "admin", "password": "bootstrap-password", "ha1": "fixture-ha1"}) + "\n",
            ).chmod(0o600)
            (self.root / "var/lib/aetherflow").chmod(0o755)
            tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", tcp_header)
            self.file("proc/net/tcp6", tcp_header)
            (self.root / "proc").chmod(0o755)
            (self.root / "proc/net").chmod(0o755)
        if app == "stirling-pdf":
            self.root.chmod(0o755)
            for _sp_d in (self.commands, self.root / "usr", self.root / "usr/bin", self.root / "usr/sbin", self.root / "usr/lib", self.root / "usr/share"):
                _sp_d.mkdir(parents=True, exist_ok=True)
                _sp_d.chmod(0o755)
            for _sp_name in ("apt-cache", "gpgconf"):
                for _sp_dir in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                    shutil.copyfile(self.root / "host-command", _sp_dir / _sp_name)
                    (_sp_dir / _sp_name).chmod(0o755)
            shutil.copyfile(self.root / "host-command", self.commands / "java")
            (self.commands / "java").chmod(0o755)
            _sp_tcp_hdr = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", _sp_tcp_hdr)
            self.file("proc/net/tcp6", _sp_tcp_hdr)
            for _sp_d in (self.root / "proc", self.root / "proc/net"):
                _sp_d.chmod(0o755)
            _sp_key_path = self.file(
                "fixture-adoptium.asc",
                "-----BEGIN PGP PUBLIC KEY BLOCK-----\nSTIRLING-ADOPTIUM-FIXTURE-KEY-V1\n-----END PGP PUBLIC KEY BLOCK-----\n",
            )
            _sp_key_path.chmod(0o644)
            _sp_key_sha = hashlib.sha256(_sp_key_path.read_bytes()).hexdigest()
            _sp_common_extra = f': "${{AF_ADOPTIUM_KEY_SHA256:={_sp_key_sha}}}"\nexport AF_ADOPTIUM_KEY_SHA256\n'
            for _sp_common_rel in ("opt/AetherFlow/packages/common.sh", "packages/common.sh"):
                self.file(_sp_common_rel, (self.root / _sp_common_rel).read_text() + _sp_common_extra)
        if app == "bitmagnet":
            for name in ("systemd-run", "pg_restore", "pg_isready", "createdb", "pg_lsclusters"):
                for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                    shutil.copyfile(self.root / "host-command", directory / name)
                    (directory / name).chmod(0o755)
            for rel in ("var/tmp", "var/lib/postgresql", "var/lib/postgresql/16", "var/lib/postgresql/16/main"):
                (self.root / rel).mkdir(parents=True, exist_ok=True)
                (self.root / rel).chmod(0o755)
            tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", tcp_header)
            self.file("proc/net/tcp6", tcp_header)
            (self.root / "proc").chmod(0o755)
            (self.root / "proc/net").chmod(0o755)
        if app == "dagu":
            (self.root / "var/tmp").mkdir(parents=True, exist_ok=True)
            (self.root / "var/tmp").chmod(0o755)
            self.file(
                "var/lib/aetherflow/.master.creds",
                json.dumps({"username": "admin", "password": "bootstrap-password", "ha1": "fixture-ha1"}) + "\n",
            ).chmod(0o600)
            (self.root / "var/lib/aetherflow").chmod(0o755)
            tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", tcp_header)
            self.file("proc/net/tcp6", tcp_header)
            (self.root / "proc").chmod(0o755)
            (self.root / "proc/net").chmod(0o755)
        if app == "pufferpanel":
            for name in ("setpriv", "atq", "atrm"):
                for directory in (self.commands, self.root / "usr/bin", self.root / "usr/sbin"):
                    shutil.copyfile(self.root / "host-command", directory / name)
                    (directory / name).chmod(0o755)
            (self.root / "var/tmp").mkdir(parents=True, exist_ok=True)
            (self.root / "var/tmp").chmod(0o755)
            self.file(
                "var/lib/aetherflow/.master.creds",
                json.dumps({"username": "admin", "password": "bootstrap-password", "ha1": "fixture-ha1"}) + "\n",
            ).chmod(0o600)
            (self.root / "var/lib/aetherflow").chmod(0o755)
            tcp_header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n"
            self.file("proc/net/tcp", tcp_header)
            self.file("proc/net/tcp6", tcp_header)
            self.file("proc/sys/fs/protected_hardlinks", "1\n")
            self.file("proc/sys/fs/protected_symlinks", "1\n")
            self.file("proc/self/mountinfo", "1 1 0:1 / / rw - ext4 /dev/root rw\n")
            for rel in ("proc", "proc/net", "proc/sys", "proc/sys/fs", "proc/self"):
                (self.root / rel).chmod(0o755)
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


    def test_dpkg_architecture_line_appears_once_so_arch_patches_take_effect(self):
        # App tests fake arm64/armhf hosts with HOST_COMMAND.replace(<this line>, ..., 1). A second copy (an
        # app-specific dpkg branch earlier in the stub) silently absorbs the patch and every host stays amd64.
        line = "print('amd64' if '--print-architecture' in arguments else '')"
        self.assertEqual(HOST_COMMAND.count(line), 1)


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
