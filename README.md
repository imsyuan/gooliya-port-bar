# Gooliya Port Bar

<img src="./assets/logo.png" alt="Gooliya Port Bar logo" width="120" />

A lightweight macOS menu bar app that scans your locally listening ports — npm/Vite/Next/Astro dev servers and Docker containers — and shows them in one popover, with pin, rename, remove, and one-click open in browser.

繁體中文說明: [README.zh-TW.md](./README.zh-TW.md) | 日本語: [README.ja.md](./README.ja.md)

Website: [port-bar.gooliya.com](https://port-bar.gooliya.com/)

<img src="./assets/screenshot.png" alt="Gooliya Port Bar popover screenshot" width="360" />

[![Watch the demo video](./assets/demo-poster.png)](./assets/demo.mp4)

## Features

- Lists all locally listening ports from Node dev servers (`vite`, `astro`, `next`, `tsx`/`ts-node`, ...) and Docker containers (Docker Desktop, OrbStack, Colima, ...)
- Click a port to open it in your default browser
- Opens services by name: every entry gets its own `name.localhost` address (custom name, then project name, then port number), served by a built-in proxy that only accepts connections from your own machine
- Copy the link of any entry with one click
- Reads Docker containers from every runtime that can be reached, and tells you when none responds
- Pin favorites to keep them at the top of the list
- Rename any entry with a custom label
- Remove a service directly from the list — kills the underlying process (npm/node) or stops the Docker container, with a two-step inline confirmation before it acts
- Remove every listed service at once via a header button, with a confirmation dialog before it acts
- Shows how long each service has been running, with a color-coded tag that flags likely-forgotten ones — orange past 3 hours, red past a day
- Auto-refreshes when the popover regains focus, or manually via the refresh button
- Optional launch-at-login
- Lives entirely in the menu bar — no Dock icon
- Single-instance — relaunching the app just focuses the existing popover instead of opening a duplicate

## Recent updates

### v0.4.1 · 2026-12-01
- **Fix:** A stopped service no longer holds its custom name, so you can give that name to a running service.
- **Security:** The local certificate authority now excludes every IP address in addition to allowing only `.localhost`, and it is trusted for TLS only. The 0.4.0 certificate files are deleted automatically.
- **Upgrading:** If you pressed Trust in 0.4.0, delete Gooliya Port Bar Local CA in Keychain Access first, then trust the new one.

### v0.4.0 · 2026-11-30
- **New:** Every service gets its own `name.localhost` address: custom name first, then project name, then port number.
- **New:** HTTPS with a local certificate when port 443 is free, plain HTTP on port 80 otherwise. Only connections from your own machine are accepted.
- **New:** A copy-link button on every row. Duplicate custom names are rejected.
- **Change:** Docker containers are read from every runtime that can be reached (OrbStack, Docker Desktop, Colima, Podman), with a notice when none responds.
- **MCP:** The MCP server shares the same scanner, so it supports multiple Docker runtimes too.

### v0.3.2 · 2026-10-05
- **Fix:** Docker containers are now detected on OrbStack, Colima, and Podman — not just Docker Desktop. Port Bar reads running containers straight from `docker ps` instead of guessing from the process name.
- **Change:** All in-app text is now in English.
- **New:** Refreshed demo video and screenshot.
- **MCP:** The MCP server shares the same scanner, so it gets the Docker fix too.

### v0.3.1 · 2026-09-15
- **Change:** The in-app update prompt is now explicit — it asks before installing.
- **Change:** Credits now show the English name.
- **Docs:** The `npx` install command has its own highlighted code block.

## Install

1. **Download Gooliya Port Bar** — grab the latest `.dmg` from [Releases](https://github.com/imsyuan/gooliya-port-bar/releases/latest). The same file works on both **Apple Silicon** and **Intel** Macs.
2. **Install it** — drag `Gooliya Port Bar.app` into your Applications folder, then double-click to open it. The first time, macOS will ask you to confirm — go to **System Settings → Privacy & Security** and click **Open Anyway**, then confirm with your password or Touch ID. You won't be asked again after that.

   <details>
   <summary>See the install screenshots</summary>
   <br>

   <img src="./assets/install-1.png" width="200" alt="Drag Gooliya Port Bar.app into the Applications folder" />
   <img src="./assets/install-2.png" width="200" alt="The confirmation prompt shown on first launch" />
   <img src="./assets/install-3.png" width="200" alt="Click Open Anyway in Privacy & Security settings" />
   <img src="./assets/install-4.png" width="200" alt="Confirm opening the app" />
   <img src="./assets/install-5.png" width="200" alt="Authenticate with your password or Touch ID" />

   </details>

3. **Start using it** — once open, the app lives in your menu bar. Local dev servers and Docker containers are scanned automatically; click one to open it in your browser.

## For AI coding agents (MCP)

Gooliya Port Bar also ships a standalone, read-only [MCP](https://modelcontextprotocol.io/) server (`@gooliya/port-bar-mcp`) so an AI coding agent like Claude Code can check what's listening without you having to open the GUI. It talks stdio, doesn't open any network port, and only exposes two tools — `list_ports` and `list_idle_ports` — with no way to close or remove anything.

No install needed:

```bash
npx -y @gooliya/port-bar-mcp
```

To wire it into an MCP client (e.g. Claude Code), point its config at the same command, e.g. in `.mcp.json`:

```json
{
  "mcpServers": {
    "port-bar": {
      "command": "npx",
      "args": ["-y", "@gooliya/port-bar-mcp"]
    }
  }
}
```

## Tech Stack

- [Tauri v2](https://tauri.app/) (Rust) for the native shell, tray icon, and window management
- [SvelteKit](https://svelte.dev/) + [Svelte 5](https://svelte.dev/) (runes) for the UI, built as a static SPA
- Port scanning via `lsof` and process inspection via `ps` / `docker ps` on the Rust side

## Development

Requires Node.js and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) (Rust toolchain, etc.) for your platform.

This repo ships a `pre-push` hook that scans outgoing commits for leaked secrets with [gitleaks](https://github.com/gitleaks/gitleaks) (`brew install gitleaks`) before allowing a push. Enable it once after cloning:

```bash
git config core.hooksPath .githooks
```

```bash
npm install

# Full app (Rust + native window) — required to exercise Tauri commands
npm run tauri dev

# Frontend only, in a regular browser tab (no Tauri backend, invoke() calls will fail)
npm run dev

# Type-check the frontend
npm run check
```

## Build

```bash
npm run tauri build
```

Rust unit tests live in `src-tauri/src/lib.rs`:

```bash
cd src-tauri
cargo test
```

## Sponsor

If Gooliya Port Bar saves you time, consider buying me a coffee ☕️

[<img src="https://cdn.buymeacoffee.com/buttons/v2/default-yellow.png" alt="Buy Me A Coffee" height="41" width="174">](https://buymeacoffee.com/gooliya)

## License

[MIT](./LICENSE)
