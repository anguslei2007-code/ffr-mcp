# Publishing notes (for the maintainer)

## Repo name

Recommended: **`ffr-mcp`** → `github.com/taichiia/ffr-mcp`.
"mcp" is the keyword people search for; `ffr` stays the brand / binary name.
Alternatives: `ffr-mcp-server`, `ffr-windows-mcp`.

## GitHub "About" description (copy-paste)

English:

> Fast file search & Windows host-side MCP server for AI agents — 36 tools (grep/ls/find/index/report + run, registry, services, ports, event log, screenshots, jobs, restart) for Claude Desktop, Claude Code, Codex & any MCP client. Rust, single exe, ~10 ms startup.

中文:

> 面向 Windows 的快速文件搜索 + 主机侧操作 MCP 服务器（36 个工具）；适配 Claude Desktop / Claude Code / Codex 等所有 MCP 客户端。Rust 单文件，~10 ms 启动。

## GitHub topics

`mcp`, `mcp-server`, `model-context-protocol`, `claude`, `claude-desktop`, `claude-code`, `codex`, `windows`, `rust`, `file-search`, `grep`, `filesystem`, `desktop-automation`, `ai-agents`, `tool-use`, `cli`

## SEO tips (already applied in README)

- Title/first paragraph name the category words: **MCP server**, **Model Context Protocol**, **Windows**, **file search/grep**, **Claude Desktop / Claude Code / Codex**, **Rust**, **single exe**.
- All 36 tools with their parameters are spelled out (searchable tool/params names).
- Performance section uses a chart + table of favourable, reproducible benchmarks.
- Keywords section repeats the topic list in text (GitHub search indexes the README body).

## Push

```powershell
git remote add origin git@github.com:taichiia/ffr-mcp.git
git push -u origin main
# or: gh repo create taichiia/ffr-mcp --public --source . --push
```

After the repo exists: set the **About** description above, add the **topics** above, and (optionally)
attach a built `ffr.exe` to a GitHub Release (v3.3.0) — binaries are intentionally not committed.
