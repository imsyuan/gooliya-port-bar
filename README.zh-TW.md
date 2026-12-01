# Gooliya Port Bar

<img src="./assets/logo.png" alt="Gooliya Port Bar logo" width="120" />

一個輕量的 macOS 選單列(menu bar)小工具,自動掃描本機正在監聽的 port —— npm/Vite/Next/Astro 開發伺服器以及 Docker container —— 集中顯示在一個小視窗裡,支援釘選、改名、移除、一鍵在瀏覽器開啟。

English: [README.md](./README.md) | 日本語: [README.ja.md](./README.ja.md)

官網: [port-bar.gooliya.com](https://port-bar.gooliya.com/)

<img src="./assets/screenshot.png" alt="Gooliya Port Bar 彈出視窗截圖" width="360" />

[![觀看操作影片](./assets/demo-poster.png)](./assets/demo.mp4)

## 功能

- 列出本機所有正在監聽的 port,包含 Node 開發伺服器(`vite`、`astro`、`next`、`tsx`/`ts-node` 等)與 Docker container(Docker Desktop、OrbStack、Colima 等)
- 點擊 port 項目直接用預設瀏覽器開啟
- 用名字打開服務:每個項目自動得到一個 `名稱.localhost` 網址(自訂名稱 → 專案名稱 → port 號),由內建 proxy 轉送,只接受自己這台電腦的連線
- 一鍵複製任一項目的連結
- 從每一個連得到的 runtime 讀取 Docker container,都連不上時會顯示提示
- 釘選常用項目,固定在清單最上方
- 幫任一項目自訂顯示名稱
- 直接在清單裡移除服務 —— 終止對應的行程(npm/node)或停止 Docker container,執行前有二段式內嵌確認
- 在標題列一鍵移除目前所有服務,執行前會跳出確認視窗
- 顯示每個服務已經跑多久,存活越久顏色標籤會變色提醒你可能忘記關了 —— 超過 3 小時變橘色,超過 1 天變紅色
- 視窗重新取得焦點時自動重新掃描,也可手動點擊重新整理
- 可選擇開機自動啟動
- 完全常駐選單列,不佔用 Dock
- 單一實例執行 —— 重複啟動 app 只會把現有視窗喚醒並取得焦點,不會開出重複的實例

## 近期更新

### v0.4.1 · 2026-12-01
- **修正:** 已經停止的服務不再佔用自訂名稱,可以把同一個名字改給正在執行的服務。
- **安全性:** 本機憑證除了只允許 `.localhost`,也排除所有 IP 位址,而且只信任用於 TLS。0.4.0 的舊憑證檔會自動刪除。
- **升級提醒:** 如果在 0.4.0 按過 Trust,請先到「鑰匙圈存取」刪除 Gooliya Port Bar Local CA,再重新信任一次。

### v0.4.0 · 2026-11-30
- **新增:** 每個服務自動得到一個 `名稱.localhost` 網址。順序是自訂名稱、專案名稱、Port 號碼。
- **新增:** 443 沒有被佔用時使用 HTTPS 與本機憑證,被佔用時改用 80 的 HTTP。只接受自己這台電腦的連線。
- **新增:** 每一列都有複製連結按鈕,重複的自訂名稱會被擋下。
- **變更:** Docker Container 改為從每一個連得到的 runtime 讀取(OrbStack、Docker Desktop、Colima、Podman),都連不上時會顯示提示。
- **MCP:** MCP server 與 App 共用同一套掃描邏輯,同樣支援多個 Docker runtime。

### v0.3.2 · 2026-10-05
- **修正:** Docker container 現在在 OrbStack、Colima、Podman 下也能偵測,不再只支援 Docker Desktop。Port Bar 改為直接讀取 `docker ps`,不再用行程名稱推測。
- **變更:** App 內所有文字改為英文。
- **更新:** 重新製作 demo 影片與截圖。
- **MCP:** MCP server 與 App 共用同一套掃描邏輯,同樣獲得 Docker 修正。

### v0.3.1 · 2026-09-15
- **變更:** App 內更新提示改為明確詢問,安裝前會先徵求你的同意。
- **變更:** 致謝名單改用英文名。
- **文件:** `npx` 安裝指令獨立成醒目的程式碼區塊。

## 安裝

1. **下載 Gooliya Port Bar** —— 到 [Releases](https://github.com/imsyuan/gooliya-port-bar/releases/latest) 下載最新的 `.dmg`,同一個檔案同時支援 **Apple Silicon** 與 **Intel** Mac。
2. **安裝** —— 把 `Gooliya Port Bar.app` 拖進 Applications 資料夾,雙擊打開。第一次執行時系統會提示確認,到「**系統設定 → 隱私權與安全性**」點一下「**強制打開**」,輸入密碼或用 Touch ID 確認即可,之後開啟都不會再詢問。

   <details>
   <summary>查看安裝步驟圖解</summary>
   <br>

   <img src="./assets/install-1.png" width="200" alt="把 Gooliya Port Bar.app 拖進 Applications 資料夾" />
   <img src="./assets/install-2.png" width="200" alt="第一次打開時系統顯示的確認提示" />
   <img src="./assets/install-3.png" width="200" alt="在系統設定的隱私權與安全性頁面點一下強制打開" />
   <img src="./assets/install-4.png" width="200" alt="再次確認要打開這個 App" />
   <img src="./assets/install-5.png" width="200" alt="輸入密碼或使用 Touch ID 完成授權" />

   </details>

3. **開始使用** —— 打開後 app 會常駐在選單列,本機正在跑的開發伺服器與 Docker container 會自動被掃描出來,點擊就能在瀏覽器打開。

## 給 AI coding agent 用(MCP)

Gooliya Port Bar 也附了一個獨立、唯讀的 [MCP](https://modelcontextprotocol.io/) server(`@gooliya/port-bar-mcp`),讓 Claude Code 這類 AI coding agent 不用打開 GUI 就能查詢目前有哪些 port 在跑。走 stdio,不開任何網路 port,只曝露兩個工具 —— `list_ports`、`list_idle_ports`,沒有任何關閉/移除的能力。

不用安裝:

```bash
npx -y @gooliya/port-bar-mcp
```

要接進 MCP client(例如 Claude Code),把設定指向同一行指令就好,例如寫進 `.mcp.json`:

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

## 技術架構

- [Tauri v2](https://tauri.app/)(Rust)負責原生視窗、tray icon 與視窗管理
- [SvelteKit](https://svelte.dev/) + [Svelte 5](https://svelte.dev/)(runes)負責介面,以靜態 SPA 方式建置
- Port 掃描透過 `lsof`,行程資訊透過 `ps` / `docker ps`(皆在 Rust 端執行)

## 開發

需要 Node.js,以及你的平台對應的 [Tauri 前置需求](https://v2.tauri.app/start/prerequisites/)(Rust 工具鏈等)。

這個 repo 附了一個 `pre-push` hook,用 [gitleaks](https://github.com/gitleaks/gitleaks)(`brew install gitleaks`)在 push 之前掃描有沒有外洩的密鑰。clone 完之後跑一次即可啟用:

```bash
git config core.hooksPath .githooks
```

安裝相依套件:

```bash
npm install
```

完整 app(Rust + 原生視窗)—— 要測試 Tauri command 一定要用這個:

```bash
npm run tauri dev
```

只跑前端,在一般瀏覽器分頁開(沒有 Tauri 後端,`invoke()` 呼叫會失敗):

```bash
npm run dev
```

前端型別檢查:

```bash
npm run check
```

## 建置

```bash
npm run tauri build
```

Rust 單元測試放在 `src-tauri/src/lib.rs`:

```bash
cd src-tauri
cargo test
```

## 贊助

如果 Gooliya Port Bar 幫你省下時間，歡迎請我喝杯咖啡 ☕️

[<img src="https://cdn.buymeacoffee.com/buttons/v2/default-yellow.png" alt="Buy Me A Coffee" height="41" width="174">](https://buymeacoffee.com/gooliya)

## 授權

[MIT](./LICENSE)
