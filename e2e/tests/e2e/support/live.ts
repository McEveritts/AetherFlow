/** Every live spec imports this file first, so a run without an API stops before any test. */
if (!process.env.PLAYWRIGHT_BASE_URL && !process.argv.includes('--list')) {
  const error = new Error('Live specs need a real API: run scripts/run_embedded_e2e.sh with --playwright (docs/testing.md, section 5). "npm run test:e2e" in e2e/ runs all other specs without one.');
  error.stack = error.message;
  throw error;
}

export {};
