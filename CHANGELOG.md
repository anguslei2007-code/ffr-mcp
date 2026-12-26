# Changelog

## 3.3.0 — 2026-12-26

Security & robustness hardening (from an external review):

- **MCP stdin conflict**: over MCP, `write stdin=true` and `run stdin="-"` are now rejected with an ordinary error (host stdin is the JSON-RPC channel — previously this deadlocked the whole server). CLI stdin still works.
- **Numeric bounds**: `watch --seconds` and `--budget` (`du`/`big`/`recent`/`find`/`report`) are validated as finite 0..86400; `restart --wait` 0..3600. Values like `1e308` previously aborted the process (`panic=abort`) and now return a normal error.
- **`write --old/--new` patch is byte-exact** (binary safe; no more UTF-8 lossy rewrite of the whole file).
- **`mv`** refuses to overwrite an existing destination unless `--force`; the copy+delete fallback now happens only on a real cross-device error.
- **`cp -r`** refuses to copy a directory into itself.
- **`job`**: stores and verifies the process creation time (PID-reuse-safe alive/stop); `job logs` streams, `--tail` reads backwards in chunks instead of loading the whole log.
- **MCP protocol/schema**: `initialize` negotiates one of the supported protocol versions (`2026-07-28`, `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`; fallback `2025-03-26`) instead of echoing arbitrary strings; `index.exclude` accepts a single string glob; `batch` description matches its `{results: [...]}` shape; schemas allow `exclude` string|array and `mv.force`.
- **`fetch`**: `http://`/`https://` URLs only, `--` terminator, `--proto`/`--proto-redir =http,https`, max 10 redirects.
- **`run` timeout** kills the whole process tree on Windows (`taskkill /T /F`, exit 124).
- Added `tests/test_ffr.py` (38 checks: MCP protocol/schema, filesystem safety, FFI smoke).

## 3.2.1 — 2026-12-26

- `restart`: relaunching MSIX/Store packaged apps goes through `explorer.exe shell:AppsFolder\<AUMID>` (AUMID from `GetApplicationUserModelId`); a direct `CreateProcess` of a packaged exe starts it window-less.

## 3.2.0 — 2026-12-26

- New `restart` CLI command / MCP tool: kill processes by image name or pid (critical-process guards), then delay-relaunch the main instance via a detached helper that survives the parent's kill-on-close job. 36 tools total.

## 3.1.0 — 2026-12-25

- Host-side action tools (21 new MCP tools, 35 total): `run write cp mv rm mkdir touch reg eventlog svc net sysinfo handles windows clip screen schedule open fetch job batch`.

## 3.0.0 — 2026-12-25

- Rust port of ff (Python 2.2): 14 read-only file/search tools (`ls stat du report big recent find grep read index diff query watch usn`), MCP stdio server, CLI.
