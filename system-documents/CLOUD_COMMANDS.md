# Clean Cloud commands: `cleen deploy`, `live`, `status`, `logs`, `login`, `logout`

**Since:** cleen 0.5.42. **Code:** `src/commands/cloud.rs` (commands and words), `src/core/cloud/` (API client, sign-in storage, bundle).
**Cloud's side:** `clean-cloud/system-documents/TERMINAL_API.md` (the API) and `BUNDLE_FORMAT.md` (the bundle).

## 1. Commands

| Command | Does |
|---|---|
| `cleen deploy [--app N]` | Signs in first if needed (browser), builds `main.cln`, packs a format-1 bundle, uploads it to the app's free test version and waits until it answers. |
| `cleen live [--app N]` | Shows the price, then sends the tested version live. No card yet: opens the go-live page and waits. |
| `cleen live --stop [--app N]` | Takes the live app offline; the test version stays. |
| `cleen status [--app N]` | Live and test addresses, answering or not, visits this week, bill, "test is newer than live". |
| `cleen logs [--live] [--last N] [--app N]` | The test version's (or live app's) last lines; `N` 1–1000, default 100. |
| `cleen login` / `cleen logout` | Sign in or out without deploying. |

- **App name:** the folder's name made into a Cloud name (`My Booking` → `my-booking`: 3–32 of `a-z 0-9 -`, not ending in `-preview`), or `--app`.
- **Sign-in:** only on the connect page in the browser; the terminal never asks for a code or secret. The token is kept in `~/.cleen/cloud.json` (mode 0600). `CLEAN_CLOUD_TOKEN` overrides it (CI) and is never saved. `CLEAN_CLOUD_URL` points cleen at another Cloud (default `https://deploy.cleanlanguage.dev`).
- **Browser:** opened unless there is none here (CI, an SSH session, Linux without a display, or `CLEEN_NO_BROWSER=1`); then the link is printed.
- **Waiting requests:** a sign-in or go-live page that is still open is kept in `~/.cleen/cloud-pending.json` (mode 0600), so running the command again continues it instead of starting over.

## 2. Building the bundle

`cleen deploy` runs `~/.cleen/bin/cln compile --plugins -o <temp>/dist/server.wasm main.cln` in the app's folder, so nothing is written into the project. It then lays out the bundle as `BUNDLE_FORMAT.md` §2 says: `dist/server.wasm`, `dist/build-manifest.json`, `dist/frontend.wasm` when the manifest lists it, `public/**`, and `runtime/frame-ui-loader.js` (from `~/.cleen/plugins/frame.ui/runtime/loader.js`) when the app uses frame.ui.

The manager does not read `.cln` source (its architecture rule). It learns from the compiler's output:

- `needs_database`: the compiled `server.wasm` imports a `_db_*` host function.
- `[toolchain.plugins]`: each installed plugin that alone declares (in its `plugin.toml` `[bridge]`) a function the app imports, plus each plugin the build manifest names (`source_plugin`, `plugin_target`, `declared_by_plugin`, `build_state` keys). Versions from `.active-version`.
- `[toolchain] server`: the local `clean-server` version when Cloud's `GET /v1/toolchain` lists it, else the newest version Cloud lists.

Cloud's limits from `GET /v1/toolchain` are checked before uploading.

## 3. `--json`

With `--json` a command prints **one JSON object** on stdout and nothing else. It never waits long for a person: when the person must act in the browser it answers at once with `waiting_for` and the link, and `next` is the command that continues (it waits up to 100 seconds, then answers `waiting_for` again).

Exit codes: **0** done, **1** failed, **2** waiting for the person.

Every answer has:

```json
{"ok": true, "command": "deploy", "...": "...", "next": "cleen live --json"}
{"ok": false, "error": "<code>", "message": "<words for the person>", "command": "...", "...": "...", "next": "cleen ... --json" | null}
{"ok": false, "waiting_for": "sign_in" | "go_live_page", "message": "...", "command": "...", "...": "...", "next": "cleen ... --json"}
```

`next` always includes `--json`, so it can be run as it is.

### 3.1 Waiting for the person

```json
{"ok": false, "waiting_for": "sign_in",
 "message": "Open the link and sign in with your email (or press Connect if you're signed in to Clean Cloud already). Check the page shows the same code.",
 "command": "deploy", "url": "https://deploy.cleanlanguage.dev/connect?code=HXKQ-4821", "code": "HXKQ-4821",
 "expires_in": 900, "browser_opened": true, "next": "cleen login --json"}

{"ok": false, "waiting_for": "go_live_page",
 "message": "Going live needs a card first. Open the go-live page, add it, and press Continue.",
 "command": "live", "project": "booking", "go_live_url": "https://deploy.cleanlanguage.dev/apps/…/go-live?request=…",
 "request_id": "…", "price": {…TERMINAL_API.md §4.9…}, "browser_opened": true, "next": "cleen live --json"}
```

### 3.2 `deploy`

```json
{"ok": true, "command": "deploy", "project": "booking", "deploy_id": "…",
 "test_address": "https://booking-preview.run.cleanlanguage.dev",
 "sleeps_after_minutes": 30, "visitor_cap_per_day": 100, "seconds": 4,
 "signed_in": {"email": "you@example.com", "just_now": false},
 "bundle": {"bytes": 1600000, "files": 3, "compiler": "0.33.249", "server": "1.9.153",
            "plugins": {"frame.server": "3.1.2"}, "needs_database": true},
 "live": false, "go_live_price": {…§4.9 price, or null…}, "next": "cleen live --json"}
```

Errors: `build_failed` (with `diagnostics`, the compiler's JSON diagnostics, and `compiler_output`), `no_app` (no `main.cln`), `no_compiler`, `bundle_too_large`, `start_failed` (with `deploy_id`, `previous_runs`, `test_address`, `logs`), `test_limit` (with `projects`), `name_taken`, `invalid_name`, `bundle_*` (Cloud refused the bundle: a cleen bug), `signed_out`, `unauthorized`, `unreachable`, `denied`, `expired`, `no_server`.

### 3.3 `live`

```json
{"ok": true, "command": "live", "project": "booking", "status": "live",
 "address": "https://booking.run.cleanlanguage.dev", "first_time": true, "deploy_id": "…",
 "price": {…§4.9…}, "manage_url": "https://deploy.cleanlanguage.dev/apps/…", "next": "cleen deploy --json"}

{"ok": false, "error": "start_failed", "message": "no healthy answer within 30s (GET / answered 500)",
 "command": "live", "project": "booking", "deploy_id": "…",
 "visitors_see": "previous_version" | "nothing_yet",
 "live_address": "https://booking.run.cleanlanguage.dev", "live_answering": true,
 "logs": ["…the app's last lines…"], "next": "cleen deploy --json"}
```

Other errors: `cancelled` (Not now on the go-live page), `nothing_to_promote`, `needs_plan` (with `account_url`), `unavailable`, `not_found` (with `projects`), `signed_out`, `unauthorized`, `unreachable`.

### 3.4 `live --stop`

```json
{"ok": true, "command": "live --stop", "project": "booking", "status": "offline",
 "test_address": "https://booking-preview.run.cleanlanguage.dev", "inside_free_days": true, "next": "cleen live --json"}
```

Errors: `not_live`, `not_found`, `signed_out`, `unauthorized`, `unreachable`.

### 3.5 `status`

Cloud's `GET /v1/projects/:name` answer (TERMINAL_API.md §4.13) as it is, with `ok`, `command`, `project` and `next`:

```json
{"ok": true, "command": "status", "name": "booking", "title": "Booking",
 "test": {"address": "…", "state": "awake|asleep|capped|paused|none", "answering": true, "updated_at": "…", "visitors_this_week": 4},
 "live": {"address": "…", "state": "online|not_responding|offline|none", "answering": true, "updated_at": "…", "visitors_this_week": 120, "own_addresses": []},
 "test_is_newer": true, "bill": {…or null…}, "manage_url": "…", "project": "booking", "next": "cleen live --json"}
```

### 3.6 `logs`

```json
{"ok": true, "command": "logs", "project": "booking", "which": "test" | "live", "deploy_id": "…",
 "lines": ["listening on 127.0.0.1:20114", "GET / 200 3ms"], "next": null}
```

Terminal color codes are removed from the lines (here and in `start_failed` logs). Errors: `nothing_ran`, `not_found`, `signed_out`, `unauthorized`, `unreachable`.

### 3.7 `login`, `logout`

```json
{"ok": true, "command": "login", "email": "you@example.com", "test_versions": {"used": 1, "limit": 3}, "already": false, "next": "cleen deploy --json"}
{"ok": true, "command": "logout", "signed_out": true, "email": "you@example.com", "key_revoked": true, "env_token_set": false, "next": "cleen login --json"}
```

`key_revoked: false` means Cloud couldn't be reached: the local sign-in is gone, but the key still works on Cloud until it is removed under Connections.

## 4. Words

The terminal words follow the developer-journey screens: 3a (first deploy and sign-in), 3d (test version is up), 5a (`cleen live` when the new version won't start: visitors first, then the app's last lines, then how to fix), 5b (status). Rules: the free step first, the price before any charge, plain words, the next command on the last line.
