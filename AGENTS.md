# Working in this repository

For everyone who changes AetherFlow, people and coding agents. The full test guide is [docs/testing.md](docs/testing.md); [docs/README.md](docs/README.md) lists all other guides.

## Where things are

| Looking for | Place |
| :--- | :--- |
| HTTP routes and handlers | `backend-rs/crates/af-api/src/routes.rs` and `routes/`; the API description is `config/openapi-v1.yaml` |
| Types that the server and the dashboard share | `backend-rs/crates/af-models/` |
| Database and migrations | `backend-rs/crates/af-db/src/` and `migrations/` in it |
| Work that needs root, package installs | `backend-rs/crates/af-runner/` |
| Dashboard pages | `frontend-rs/crates/af-web-app/src/tabs/`; for Streaming and Cluster `frontend-rs/crates/af-web-tab-streaming/` and `af-web-tab-cluster/` |
| Dashboard state, forms and API calls that several pages use | `frontend-rs/crates/af-web-shared/` |
| Shared dashboard components, styles | `frontend-rs/crates/af-web-ui/`, `frontend-rs/styles/input.css` |
| Dashboard text, one file per language | `frontend-rs/crates/af-web-core/catalogs/` |
| Marketplace apps | `config/packages.json`, `packages/package/install/`, `packages/package/remove/` |
| Browser tests and their mocked API | `e2e/tests/e2e/` and `support/mockAetherFlow.ts` in it |
| Design rules (no test checks them) | [docs/design-system.md](docs/design-system.md) |
| What CI runs | `.gitea/workflows/ci.yml` |

`git grep -n 'fn name'` finds a function in about a second.

## What to run

Check the crates you changed, with Clippy and their tests, and push. The pipeline of the merge request runs everything else, so do not run the full set of checks yourself first. The times are medians from a busy shared machine. One run in ten takes two to three times as long, and the first build in a new checkout takes longer too.

| You changed | Run | Time |
| :--- | :--- | :--- |
| Any Rust | `cargo fmt --manifest-path frontend-rs/Cargo.toml --all`, or `backend-rs/Cargo.toml` | 10 s |
| A dashboard page | `RUSTFLAGS="--cfg erase_components" cargo clippy --manifest-path frontend-rs/Cargo.toml -p af-web-app --target wasm32-unknown-unknown --locked -- -D warnings` | 1 min |
| Dashboard logic with tests | `RUSTFLAGS="--cfg erase_components" cargo test --manifest-path frontend-rs/Cargo.toml -p af-web-app --locked NAME` | 1 min |
| Dashboard text | `RUSTFLAGS="--cfg erase_components" cargo test --manifest-path frontend-rs/Cargo.toml -p af-web-core --locked` | 1 min |
| The API | in `backend-rs/`: `cargo clippy -p af-api --all-targets --locked -- -D warnings` | 2 min |
| | in `backend-rs/`: `cargo nextest run -p af-api --locked NAME`, with the four settings from section 1 of the test guide | 2 min |
| Another server crate | the same two commands with its name | 1 min |
| An installer or shell script | `python3 tests/check_shell_hygiene.py` | 2 s |
| Python, packages, releases | `AETHERFLOW_SKIP_ENV_FILES=1 python3 tests/run_parallel_tests.py --pattern 'test_NAME*.py'` | 5 s |
| | the same without `--pattern`, for all suites, when many packages change | 3 min |
| A browser test | in `e2e/`: `npm run typecheck` | 15 s |
| A page with a browser test | in `e2e/`: `npx playwright test tests/e2e/NAME.spec.ts --project=chromium --workers=4` | 25 s |

`af-web-app` holds every page except Streaming and Cluster, so each check of a page compiles all of them. Collect your edits, then check once. For Streaming and Cluster, put `af-web-tab-streaming` or `af-web-tab-cluster` into the commands instead, which then take seconds. With the `RUSTFLAGS` in these commands, Clippy does about a third of the work. They are only for `frontend-rs/`. Some errors in views show up only without them, and the pipeline finds those: see [Faster Checks While You Work](docs/testing.md#faster-checks-while-you-work).

Start cargo commands (except `cargo fmt`), the build of the dashboard, and scripts that contain them through `scripts/build_slot.py`, from the folder where you would run the command itself: `../scripts/build_slot.py cargo clippy -p af-api --all-targets --locked -- -D warnings`. It waits until the machine has room and limits the memory of the build. Settings such as `RUSTFLAGS=…` go in front of it. Do not put it into `flock` or a wait loop. If it says that the build needed more memory, repeat it with the `--mem` it suggests. More in [Sharing One Machine](docs/testing.md#sharing-one-machine).

`bash scripts/build_wasm_frontend.sh --fast --stage` builds the dashboard into `web/dist/` for browser tests and pictures (1 min, the first time 5 to 10 min). Without `--fast` you get the release form (20 min), which you need only to measure size or speed. The script finds the WASM tools by itself, and `bash scripts/install_wasm_build_tools.sh --ensure` installs them. Do not call `trunk` directly.

A new checkout has no npm packages. Run `npm ci` in the repository root (1 min) before anything in `e2e/` or `apps/website/`.

Browser tests need a built dashboard in `web/dist/`, or in the folder that `AETHERFLOW_WEB_DIST` names, and no API. Do not write your own server or helper for them. Only `*.live.spec.ts` need the API: run them with `scripts/run_embedded_e2e.sh --playwright`. If a test fails while `uptime` shows more load than the machine has CPUs, repeat that test alone before you look for a bug.

To look at pages, run `node scripts/docs/capture_screenshots.mjs --out DIR --no-optimize --tabs settings --size 390x844,1440x900`. Without `--out` it overwrites the pictures in `docs/assets/`. To click, measure or change an API answer on many pages, add `--probe FILE` instead of writing a new script. [Its README](scripts/docs/README.md) has an example.

## What not to run

- `grep -r` or `find` over the whole tree. They read gigabytes of build output, and single searches took up to an hour. `git grep` reads only the tracked files.
- `cargo check` before or after `cargo clippy` for the same target. Clippy does all of it.
- The same check again to see other lines of its output. Write the output to a file the first time, and read the file.
- A build behind a short `timeout`. If the limit is too low, all of the time is lost.
- Two cargo commands on one target folder. The second only waits for the first.
- The same build once per helper. When several helpers work in one checkout, one of them builds and checks, and the others use that result.
- A new target folder while this checkout has one that no cargo command is using. A new one starts from nothing.

In Claude Code and Antigravity, `scripts/agent_guard.py` refuses such a `grep` and some waits that can never end. `python3 scripts/agent_guard.py --explain 'COMMAND'` shows what it would do. `AGENT_GUARD=off` in the environment turns it off.

## Waiting for a long job

Start everything over two minutes in the background, with its output in a file, and do other work until it ends. If your tool has no background jobs of its own:

```bash
job=$(mktemp -d); echo "$job"
nohup sh -c 'COMMAND > "$0/log" 2>&1; echo $? > "$0/exit"' "$job" > /dev/null 2>&1 &
echo $!                                                          # the PID for the next line
while kill -0 PID 2> /dev/null; do sleep 2; done; cat JOB/exit   # later; no such file: it was stopped
```

- Never wait with `pgrep -f NAME`. The waiting shell has NAME in its own command line, finds itself and waits forever.
- Do not put a slow command in one message with quick ones. You get no answer until the slowest is done.
- Stop your own background commands and servers before your final message. A helper with a running command counts as unfinished, and whoever started it keeps waiting.

## Rules for changes

- Branch from `nightly` and open the merge request against `nightly`. Start the commit subject with a type, such as `fix(e2e): …`.
- Everything here is public: no host names, private paths, addresses or secrets in files or commit messages.
- New dashboard text needs an entry in all six language files. To change a text, change its value and keep its key.
- Request and response bodies belong in `af-models`. The server is Rust only, and CI fails if a Go file is added.
