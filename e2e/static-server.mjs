/**
 * Serves a built web bundle the way aetherflow-api does, without the API.
 *
 * Status codes, headers, compressed files and the app fallback follow
 * backend-rs/crates/af-api/src/embed.rs and security_headers_middleware in
 * routes.rs. tests/test_e2e_static_server.py fails when they drift apart.
 *
 * No API runs behind it. A request that no fixture answered gets what a
 * signed-out browser gets from the real API, so a spec that forgot a mock
 * fails here too.
 */
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';

const NO_CACHE = 'no-cache, no-store, must-revalidate';
const IMMUTABLE = 'public, max-age=31536000, immutable';
const MAX_ASSET_BYTES = 32 * 1024 * 1024;

const COMPRESSIBLE = /\.(wasm|js|css|json|svg)$/;
const API_PATH = /^(api|ws)(\/|$)/;
const SIGNED_IN_PATH = /^(api\/(v1\/)?(auth|admin|peers)|plugins\/[^/]+\/(ui|proxy))(\/|$)/;
// Answered by the API itself, never by the app.
const SERVICE_PATH = /^(health(\/(live|ready))?|metrics|\.well-known\/openid-configuration)$/;
const ASSET_DIRECTORY = /^(assets|locales|img|images|fonts)(\/|$)/;

const TYPES = {
  css: 'text/css',
  gz: 'application/gzip',
  html: 'text/html',
  ico: 'image/x-icon',
  jpeg: 'image/jpeg',
  jpg: 'image/jpeg',
  js: 'text/javascript',
  json: 'application/json',
  mjs: 'text/javascript',
  png: 'image/png',
  svg: 'image/svg+xml',
  txt: 'text/plain',
  wasm: 'application/wasm',
  webp: 'image/webp',
  woff: 'font/woff',
  woff2: 'font/woff2',
};

/** The decoded path without empty and "." parts, or null when the API refuses it. */
function cleanPath(target) {
  let decoded;
  try {
    decoded = decodeURIComponent(target.split('?', 1)[0]);
  } catch {
    return null;
  }
  if (/[\\\u0000-\u001f\u007f-\u009f]/.test(decoded)) return null;
  const parts = decoded.split('/').filter((part) => part !== '' && part !== '.');
  if (parts.includes('..')) return null;
  return parts.join('/') || 'index.html';
}

function cacheControl(file) {
  if (file === 'sw.js' || file === 'manifest.json' || file.startsWith('locales/') || file.endsWith('.html')) {
    return NO_CACHE;
  }
  const hashed = path.posix.basename(file).split(/[-_.]/).some((part) => /^[0-9a-f]{8,}$/i.test(part));
  return hashed ? IMMUTABLE : 'public, max-age=3600';
}

function accepts(header, wanted) {
  const quality = { exact: undefined, any: undefined };
  for (const entry of header.split(',')) {
    const [name, ...parameters] = entry.split(';').map((part) => part.trim().toLowerCase());
    const slot = name === wanted ? 'exact' : name === '*' ? 'any' : null;
    if (!slot) continue;
    const q = parameters.find((parameter) => /^q\s*=/.test(parameter));
    quality[slot] = Math.max(quality[slot] ?? 0, q ? Number(q.split('=')[1]) || 0 : 1);
  }
  if (wanted === 'identity') return (quality.exact ?? quality.any ?? 1) > 0;
  return (quality.exact ?? quality.any ?? 0) > 0;
}

/** The file's bytes, or null when it is missing, too large, a link, or not a file. */
function readAsset(root, file) {
  const target = path.join(root, file);
  try {
    if (fs.realpathSync(target) !== target) return null;
    const stat = fs.statSync(target);
    return stat.isFile() && stat.size <= MAX_ASSET_BYTES ? fs.readFileSync(target) : null;
  } catch {
    return null;
  }
}

function jsonAnswer(status, body, headers = {}) {
  return { status, headers: { 'content-type': 'application/json', ...headers }, body: Buffer.from(JSON.stringify(body)) };
}

const notFound = (message) => jsonAnswer(404, { error: 'not_found', message }, { 'cache-control': NO_CACHE });

function answer(root, method, target, acceptEncoding) {
  const file = cleanPath(target);
  if (file === null) return notFound('The requested path does not exist.');
  if (SIGNED_IN_PATH.test(file)) return jsonAnswer(401, { code: 'UNAUTHORIZED', message: 'Unauthorized' });
  if (API_PATH.test(file)) return notFound('The requested API endpoint does not exist.');
  if (SERVICE_PATH.test(file)) return notFound('This test server runs no API.');
  if (method !== 'GET' && method !== 'HEAD') {
    return { status: 405, headers: { allow: 'GET, HEAD' }, body: Buffer.alloc(0) };
  }

  const found = (name, body, headers = {}) => ({
    status: 200,
    headers: {
      'content-type': TYPES[path.extname(name).slice(1).toLowerCase()] ?? 'application/octet-stream',
      'cache-control': cacheControl(name),
      vary: 'Accept-Encoding',
      ...headers,
    },
    body,
  });
  if (COMPRESSIBLE.test(file)) {
    for (const [encoding, extension] of [['br', 'br'], ['gzip', 'gz']]) {
      const body = accepts(acceptEncoding, encoding) ? readAsset(root, `${file}.${extension}`) : null;
      if (body) return found(file, body, { 'content-encoding': encoding });
    }
  }
  // Unknown pages belong to the app's own router; unknown files do not exist.
  const isPage = !ASSET_DIRECTORY.test(file) && !path.posix.basename(file).includes('.');
  const body = readAsset(root, file);
  if (!body && !isPage) return notFound('The requested static asset does not exist.');
  if (!accepts(acceptEncoding, 'identity')) {
    return { status: 406, headers: { vary: 'Accept-Encoding', 'cache-control': NO_CACHE }, body: Buffer.alloc(0) };
  }
  return body ? found(file, body) : found('index.html', readAsset(root, 'index.html') ?? Buffer.alloc(0));
}

function contentSecurityPolicy(status, target, host) {
  if (status !== 200 || target.startsWith('/api/')) {
    return "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
  }
  const connect = `'self' ws://${host} wss://${host}`;
  return `default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; style-src 'self'; img-src 'self' data: blob: https:; media-src 'self' blob:; connect-src ${connect}; object-src 'none'; base-uri 'self'; frame-ancestors 'none'`;
}

/**
 * Serves `directory` on a free loopback port.
 * @param {string} directory
 */
export async function startStaticServer(directory) {
  if (!fs.existsSync(path.join(directory, 'index.html'))) {
    const error = new Error(`No web bundle in ${path.resolve(directory)}. Run "bash scripts/build_wasm_frontend.sh --fast --stage" in the repository root, or set AETHERFLOW_WEB_DIST to a folder with a built bundle.`);
    error.stack = error.message;
    throw error;
  }
  const root = fs.realpathSync(directory);
  const server = http.createServer((request, response) => {
    const target = request.url ?? '/';
    const host = request.headers.host ?? '';
    const known = /^(localhost|127\.0\.0\.1)(:\d+)?$/i.test(host);
    const { status, headers, body } = known
      ? answer(root, request.method, target, String(request.headers['accept-encoding'] ?? ''))
      : jsonAnswer(400, { code: 'INVALID_HOST', message: 'Untrusted Host header' });
    response.writeHead(status, {
      ...headers,
      vary: [headers.vary, 'origin, access-control-request-method, access-control-request-headers'].filter(Boolean),
      'content-length': body.length,
      'content-security-policy': contentSecurityPolicy(status, target, host),
      'access-control-allow-credentials': 'true',
      'permissions-policy': 'camera=(), microphone=(), geolocation=(), payment=()',
      'referrer-policy': 'strict-origin-when-cross-origin',
      'strict-transport-security': 'max-age=31536000; includeSubDomains',
      'x-api-version': 'v1',
      'x-content-type-options': 'nosniff',
      'x-frame-options': 'DENY',
      'x-xss-protection': '1; mode=block',
    });
    response.end(request.method === 'HEAD' ? undefined : body);
  });
  // The API never closes an idle connection; a close would race the next request.
  server.keepAliveTimeout = 0;
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    close: () => new Promise((resolve) => {
      server.close(resolve);
      server.closeAllConnections();
    }),
  };
}

/** Playwright's global setup when no PLAYWRIGHT_BASE_URL is given: serves the bundle until the run ends. */
export default async function serveBundle() {
  const { url, close } = await startStaticServer(
    process.env.AETHERFLOW_WEB_DIST || path.join(import.meta.dirname, '../web/dist'),
  );
  // Playwright reads its config again in every worker, and workers inherit this.
  process.env.AETHERFLOW_E2E_BUNDLE_URL = url;
  return close;
}
