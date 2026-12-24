// Runs before the app, which is Rust. It starts the app's download, gives the
// loading screen the saved theme, and shows an error if the app cannot start.
(() => {
  // The largest file by far, so ask for it first. A preload link would do the
  // same, but WebKit then downloads it twice. The bootstrap takes the response.
  const { wasm, wasmIntegrity } = document.currentScript.dataset;
  if (wasm) window.afAppWasm = fetch(wasm, { integrity: wasmIntegrity });

  const root = document.documentElement;
  try {
    // Mirrors apply_theme_dom: dark is the default, "system" follows the device.
    const theme = localStorage.getItem('aetherflow-theme');
    if (theme === 'light' || (theme === 'system' && matchMedia('(prefers-color-scheme: light)').matches)) {
      root.classList.replace('dark', 'light');
      root.dataset.theme = 'light';
      document.querySelector('meta[name="theme-color"]').content = '#f4f6fa';
    }
  } catch {
    // Storage can be blocked. Keep the default theme.
  }

  // WebKit does not ask again for a script that failed, not even on a reload.
  // Fetching the scripts once more makes it forget the failure.
  const reload = (event) => {
    event.preventDefault();
    const scripts = [...document.querySelectorAll('script[src], link[rel="modulepreload"]')];
    const fetched = Promise.allSettled(scripts.map((script) => fetch(script.src || script.href)));
    const enough = new Promise((resolve) => { setTimeout(resolve, 5000); });
    Promise.race([fetched, enough]).then(() => location.reload());
  };

  const showFailure = () => {
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', showFailure, { once: true });
      return;
    }
    // The app removes the loading screen once it runs; later errors are its own.
    const loading = document.getElementById('af-boot-loading');
    if (!loading) return;
    loading.remove();
    const failed = document.getElementById('af-boot-failed');
    failed.hidden = false;
    failed.querySelector('a').addEventListener('click', reload);
  };
  // Capturing also sees a script that fails to download, which does not bubble.
  addEventListener('error', (event) => {
    if (event.target === window || event.target instanceof HTMLScriptElement) showFailure();
  }, true);
  addEventListener('unhandledrejection', showFailure);
})();
