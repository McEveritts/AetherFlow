// Overview r4 regression fixtures: the standard 16-service map used by the review captures
// (scripts/docs/capture_screenshots.mjs buildFixtures servicesMap + topology), copied verbatim so the
// width-based default-mode and Map-overflow specs measure the same natural map width as the captures.

export const STANDARD_SERVICES: Record<string, Record<string, unknown>> = {
  "aetherflow-api": {
    "id": "aetherflow-api",
    "name": "AetherFlow API",
    "slug": "aetherflow-api",
    "status": "running",
    "version": "4.0.1",
    "installed_version": "4.0.1",
    "latest_version": "4.0.1",
    "uptime": "42d 11h 18m",
    "cpu_pct": 1.4,
    "memory_mb": 118.4,
    "default_port": 8443,
    "active_port": 8443,
    "managed_by": "systemd",
    "process": "aetherflow-api",
    "health": "healthy",
    "components": [
      {
        "unit": "aetherflow-api.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "aetherflow-runner": {
    "id": "aetherflow-runner",
    "name": "AetherFlow Runner",
    "slug": "aetherflow-runner",
    "status": "running",
    "version": "4.0.1",
    "installed_version": "4.0.1",
    "latest_version": "4.0.1",
    "uptime": "42d 11h 18m",
    "cpu_pct": 0.3,
    "memory_mb": 24.2,
    "managed_by": "systemd",
    "process": "aetherflow-runner",
    "health": "healthy",
    "components": [
      {
        "unit": "aetherflow-runner.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "af-transcode-worker": {
    "id": "af-transcode-worker",
    "name": "Transcode Worker",
    "slug": "af-transcode-worker",
    "status": "running",
    "version": "4.0.1",
    "installed_version": "4.0.1",
    "latest_version": "4.0.1",
    "uptime": "18d 06h 42m",
    "cpu_pct": 11.8,
    "memory_mb": 642,
    "managed_by": "systemd",
    "process": "af-transcode",
    "health": "healthy",
    "components": [
      {
        "unit": "af-transcode-worker.service",
        "status": "running",
        "role": "worker"
      }
    ]
  },
  "jellyfin": {
    "id": "jellyfin",
    "name": "Jellyfin",
    "slug": "jellyfin",
    "status": "running",
    "version": "12.4.0",
    "installed_version": "12.4.0",
    "latest_version": "12.4.0",
    "uptime": "29d 04h 15m",
    "cpu_pct": 8.6,
    "memory_mb": 2140.5,
    "default_port": 8096,
    "active_port": 8096,
    "wired": true,
    "auto_configured": true,
    "public_url": "https://jellyfin.atlas.example.com",
    "managed_by": "systemd",
    "process": "jellyfin",
    "health": "healthy",
    "components": [
      {
        "unit": "jellyfin.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "plex": {
    "id": "plex",
    "name": "Plex Media Server",
    "slug": "plex",
    "status": "running",
    "version": "1.41.5",
    "installed_version": "1.41.5",
    "latest_version": "1.41.5",
    "uptime": "29d 04h 12m",
    "cpu_pct": 3.1,
    "memory_mb": 1480.2,
    "default_port": 32400,
    "active_port": 32400,
    "wired": true,
    "auto_configured": true,
    "managed_by": "systemd",
    "process": "plexmediaserver",
    "health": "healthy",
    "components": [
      {
        "unit": "plexmediaserver.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "jellyseerr": {
    "id": "jellyseerr",
    "name": "Jellyseerr",
    "slug": "jellyseerr",
    "status": "running",
    "version": "2.5.1",
    "installed_version": "2.5.1",
    "latest_version": "2.5.1",
    "uptime": "24d 07h 20m",
    "cpu_pct": 0.4,
    "memory_mb": 186.2,
    "default_port": 5055,
    "active_port": 5055,
    "wired": true,
    "auto_configured": true,
    "public_url": "https://requests.atlas.example.com",
    "managed_by": "systemd",
    "process": "jellyseerr",
    "health": "healthy",
    "components": [
      {
        "unit": "jellyseerr.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "sonarr": {
    "id": "sonarr",
    "name": "Sonarr",
    "slug": "sonarr",
    "status": "running",
    "version": "4.0.12",
    "installed_version": "4.0.12",
    "latest_version": "4.0.14",
    "update_available": true,
    "update_url": "https://github.com/Sonarr/Sonarr/releases",
    "uptime": "21d 19h 04m",
    "cpu_pct": 1.2,
    "memory_mb": 392,
    "default_port": 8989,
    "active_port": 8989,
    "wired": true,
    "auto_configured": true,
    "managed_by": "systemd",
    "process": "sonarr",
    "health": "healthy",
    "components": [
      {
        "unit": "sonarr.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "radarr": {
    "id": "radarr",
    "name": "Radarr",
    "slug": "radarr",
    "status": "running",
    "version": "5.19.3",
    "installed_version": "5.19.3",
    "latest_version": "5.19.3",
    "uptime": "21d 19h 02m",
    "cpu_pct": 0.9,
    "memory_mb": 356.8,
    "default_port": 7878,
    "active_port": 7878,
    "wired": true,
    "auto_configured": true,
    "managed_by": "systemd",
    "process": "radarr",
    "health": "healthy",
    "components": [
      {
        "unit": "radarr.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "prowlarr": {
    "id": "prowlarr",
    "name": "Prowlarr",
    "slug": "prowlarr",
    "status": "running",
    "version": "1.31.2",
    "installed_version": "1.31.2",
    "latest_version": "1.31.2",
    "uptime": "21d 19h 00m",
    "cpu_pct": 0.4,
    "memory_mb": 214.6,
    "default_port": 9696,
    "active_port": 9696,
    "wired": true,
    "auto_configured": true,
    "managed_by": "systemd",
    "process": "prowlarr",
    "health": "healthy",
    "components": [
      {
        "unit": "prowlarr.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "bazarr": {
    "id": "bazarr",
    "name": "Bazarr",
    "slug": "bazarr",
    "status": "running",
    "version": "1.5.1",
    "installed_version": "1.5.1",
    "latest_version": "1.5.1",
    "uptime": "14d 08h 33m",
    "cpu_pct": 0.3,
    "memory_mb": 168,
    "default_port": 6767,
    "active_port": 6767,
    "wired": true,
    "auto_configured": true,
    "managed_by": "systemd",
    "process": "bazarr",
    "health": "healthy",
    "components": [
      {
        "unit": "bazarr.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "qbittorrent": {
    "id": "qbittorrent",
    "name": "qBittorrent",
    "slug": "qbittorrent",
    "status": "running",
    "version": "5.0.4",
    "installed_version": "5.0.4",
    "latest_version": "5.0.4",
    "uptime": "36d 14h 51m",
    "cpu_pct": 4.5,
    "memory_mb": 1620.4,
    "default_port": 8080,
    "active_port": 8080,
    "wired": true,
    "auto_configured": true,
    "managed_by": "systemd",
    "process": "qbittorrent-nox",
    "health": "healthy",
    "components": [
      {
        "unit": "qbittorrent-nox@aetherflow.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "sabnzbd": {
    "id": "sabnzbd",
    "name": "SABnzbd",
    "slug": "sabnzbd",
    "status": "running",
    "version": "4.4.1",
    "installed_version": "4.4.1",
    "latest_version": "4.4.1",
    "uptime": "31d 02h 14m",
    "cpu_pct": 1.1,
    "memory_mb": 312.5,
    "default_port": 8085,
    "active_port": 8085,
    "wired": true,
    "auto_configured": true,
    "managed_by": "systemd",
    "process": "sabnzbdplus",
    "health": "healthy",
    "components": [
      {
        "unit": "sabnzbd.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "grafana": {
    "id": "grafana",
    "name": "Grafana",
    "slug": "grafana",
    "status": "running",
    "version": "11.5.1",
    "installed_version": "11.5.1",
    "latest_version": "11.6.0",
    "update_available": true,
    "update_url": "https://github.com/grafana/grafana/releases",
    "uptime": "42d 11h 10m",
    "cpu_pct": 0.7,
    "memory_mb": 284.1,
    "default_port": 3000,
    "active_port": 3000,
    "managed_by": "systemd",
    "process": "grafana-server",
    "health": "healthy",
    "components": [
      {
        "unit": "grafana-server.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "prometheus": {
    "id": "prometheus",
    "name": "Prometheus",
    "slug": "prometheus",
    "status": "running",
    "version": "3.2.1",
    "installed_version": "3.2.1",
    "latest_version": "3.2.1",
    "uptime": "42d 11h 12m",
    "cpu_pct": 1.1,
    "memory_mb": 512.7,
    "default_port": 9090,
    "active_port": 9090,
    "managed_by": "systemd",
    "process": "prometheus",
    "health": "healthy",
    "components": [
      {
        "unit": "prometheus.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "vaultwarden": {
    "id": "vaultwarden",
    "name": "Vaultwarden",
    "slug": "vaultwarden",
    "status": "running",
    "version": "1.33.2",
    "installed_version": "1.33.2",
    "latest_version": "1.33.2",
    "uptime": "42d 11h 15m",
    "cpu_pct": 0.2,
    "memory_mb": 68.4,
    "default_port": 8222,
    "active_port": 8222,
    "managed_by": "systemd",
    "process": "vaultwarden",
    "health": "healthy",
    "components": [
      {
        "unit": "vaultwarden.service",
        "status": "running",
        "role": "required"
      }
    ]
  },
  "librespeed": {
    "id": "librespeed",
    "name": "LibreSpeed (Rust)",
    "slug": "librespeed",
    "status": "running",
    "version": "4.0.1",
    "installed_version": "4.0.1",
    "latest_version": "4.0.1",
    "uptime": "42d 11h 18m",
    "cpu_pct": 0.1,
    "memory_mb": 18.6,
    "default_port": 8988,
    "active_port": 8988,
    "managed_by": "systemd",
    "process": "speedtest-backend",
    "health": "healthy",
    "components": [
      {
        "unit": "af-librespeed.service",
        "status": "running",
        "role": "required"
      }
    ]
  }
};

export const STANDARD_TOPOLOGY = {
  "nodes": [
    {
      "id": "aetherflow-api",
      "status": "running",
      "group": "core",
      "details": "Rust control plane · v4.0.1"
    },
    {
      "id": "aetherflow-runner",
      "status": "running",
      "group": "core",
      "details": "Privileged socket daemon"
    },
    {
      "id": "af-transcode-worker",
      "status": "running",
      "group": "cluster",
      "details": "Distributed FFmpeg dispatcher"
    },
    {
      "id": "jellyfin",
      "status": "running",
      "group": "media",
      "details": "12.4.0 · 2 active streams"
    },
    {
      "id": "plex",
      "status": "running",
      "group": "media",
      "details": "1.41.5 · 1 active stream"
    },
    {
      "id": "sonarr",
      "status": "running",
      "group": "arr",
      "details": "4.0.12 · TV automation"
    },
    {
      "id": "radarr",
      "status": "running",
      "group": "arr",
      "details": "5.19.3 · Movie automation"
    },
    {
      "id": "prowlarr",
      "status": "running",
      "group": "arr",
      "details": "1.31.2 · Indexer proxy"
    },
    {
      "id": "qbittorrent",
      "status": "running",
      "group": "downloads",
      "details": "5.0.4 · WireGuard routed"
    },
    {
      "id": "grafana",
      "status": "running",
      "group": "observability",
      "details": "11.5.1 · Dashboards"
    },
    {
      "id": "prometheus",
      "status": "running",
      "group": "observability",
      "details": "3.2.1 · Metrics store"
    }
  ],
  "links": [
    {
      "source": "aetherflow-api",
      "target": "aetherflow-runner"
    },
    {
      "source": "aetherflow-api",
      "target": "af-transcode-worker"
    },
    {
      "source": "aetherflow-api",
      "target": "jellyfin"
    },
    {
      "source": "aetherflow-api",
      "target": "plex"
    },
    {
      "source": "jellyfin",
      "target": "af-transcode-worker"
    },
    {
      "source": "sonarr",
      "target": "prowlarr"
    },
    {
      "source": "radarr",
      "target": "prowlarr"
    },
    {
      "source": "sonarr",
      "target": "qbittorrent"
    },
    {
      "source": "radarr",
      "target": "qbittorrent"
    },
    {
      "source": "grafana",
      "target": "prometheus"
    },
    {
      "source": "prometheus",
      "target": "aetherflow-api"
    }
  ]
};

/** 30 daily capacity samples ending at `nowMs` (same shape as /admin/ai/predictions/history). */
export function capacityHistory30d(nowMs = Date.now()) {
  const sqlUtc = (ms: number) => new Date(ms).toISOString().replace('T', ' ').slice(0, 19);
  const rows: Array<Record<string, number | string>> = [];
  let rx = 4.2 * 1024 ** 4;
  let tx = 2.1 * 1024 ** 4;
  for (let i = 29; i >= 0; i -= 1) {
    const p = (30 - i) / 30;
    rx += Math.round((310 + 90 * Math.sin(p * 6)) * 1024 ** 3);
    tx += Math.round((155 + 45 * Math.cos(p * 5)) * 1024 ** 3);
    rows.push({
      timestamp: sqlUtc(nowMs - i * 86_400_000),
      cpu_avg: Number((26.0 + 7.2 * Math.sin(p * Math.PI * 2.5) + p * 3.5).toFixed(1)),
      mem_used_gb: Number((44.5 + p * 4.8 + 2.1 * Math.cos(p * 8)).toFixed(1)),
      mem_total_gb: 128.0,
      disk_read_bps: Math.round((110 + p * 36 + 22 * Math.sin(p * 7)) * 1_048_576),
      disk_write_bps: Math.round((46 + p * 15 + 11 * Math.cos(p * 9)) * 1_048_576),
      net_rx_bytes: rx,
      net_tx_bytes: tx,
    });
  }
  return rows;
}
