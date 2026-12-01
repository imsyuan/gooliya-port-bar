# Gooliya Port Bar

<img src="./assets/logo.png" alt="Gooliya Port Bar logo" width="120" />

軽量な macOS メニューバー(menu bar)アプリです。ローカルでリッスン中のポート —— npm/Vite/Next/Astro の開発サーバーや Docker コンテナ —— を自動でスキャンし、1つのポップアップにまとめて表示します。ピン留め、名前変更、削除、ブラウザでのワンクリック起動に対応。

English: [README.md](./README.md) | 繁體中文: [README.zh-TW.md](./README.zh-TW.md)

公式サイト: [port-bar.gooliya.com](https://port-bar.gooliya.com/)

<img src="./assets/screenshot.png" alt="Gooliya Port Bar のポップアップ画面" width="360" />

[![デモ動画を見る](./assets/demo-poster.png)](./assets/demo.mp4)

## 機能

- ローカルでリッスン中の全ポートを一覧表示。Node の開発サーバー(`vite`、`astro`、`next`、`tsx`/`ts-node` など)と Docker コンテナ(Docker Desktop、OrbStack、Colima など)に対応
- ポートをクリックするだけで既定のブラウザで開ける
- 名前でサービスを開ける:各項目に `名前.localhost` の URL を自動で割り当てる(カスタム名 → プロジェクト名 → ポート番号)。内蔵プロキシが中継し、自分のマシンからの接続だけを受け付ける
- 各項目のリンクをワンクリックでコピー
- 接続できるすべてのランタイムから Docker コンテナを取得し、どれにも接続できない場合は案内を表示
- よく使う項目をピン留めして、一覧の一番上に固定
- 各項目に分かりやすい表示名を設定できる
- 一覧から直接サービスを削除 —— 対応するプロセス(npm/node)を終了するか Docker コンテナを停止する。実行前に二段階のインライン確認あり
- ヘッダーのボタンで一覧中のすべてのサービスを一括削除。実行前に確認ダイアログを表示
- 各サービスの稼働時間を表示し、放置されていそうなものは色付きタグで知らせる —— 3時間経過でオレンジ、1日経過で赤に変化
- ウィンドウがフォーカスを取り戻すと自動で再スキャン。手動での更新にも対応
- ログイン時の自動起動をオプションで設定可能
- 完全にメニューバーに常駐し、Dock は占有しない
- 単一インスタンスで動作 —— 再度起動しても新しいインスタンスは開かず、既存のウィンドウが前面に表示される

## 最近のアップデート

### v0.4.1 · 2026-12-01
- **修正:** 停止中のサービスがカスタム名を占有しなくなり、同じ名前を起動中のサービスに付けられるようになりました。
- **セキュリティ:** ローカル認証局は `.localhost` のみを許可することに加え、すべての IP アドレスを除外し、TLS 用途に限って信頼されます。0.4.0 の証明書ファイルは自動で削除されます。
- **アップデート時の注意:** 0.4.0 で Trust を押した場合は、先に「キーチェーンアクセス」で Gooliya Port Bar Local CA を削除し、もう一度信頼してください。

### v0.4.0 · 2026-11-30
- **新機能:** 各サービスに `名前.localhost` の URL を自動で割り当てます。優先順位はカスタム名、プロジェクト名、ポート番号です。
- **新機能:** 443 が空いている場合はローカル証明書による HTTPS、使用中の場合は 80 の HTTP を使います。自分のマシンからの接続だけを受け付けます。
- **新機能:** 各行にリンクのコピーボタンを追加しました。カスタム名の重複は保存できません。
- **変更:** Docker コンテナを、接続できるすべてのランタイム（OrbStack、Docker Desktop、Colima、Podman）から取得するようにしました。どれにも接続できない場合は案内を表示します。
- **MCP:** MCP サーバーも同じスキャナーを使うため、複数の Docker ランタイムに対応します。

### v0.3.2 · 2026-10-05
- **修正:** Docker Desktop だけでなく OrbStack、Colima、Podman でも Docker コンテナを検出できるようになりました。プロセス名からの推測をやめ、`docker ps` を直接読み取ります。
- **変更:** アプリ内のテキストをすべて英語に統一しました。
- **更新:** デモ動画とスクリーンショットを刷新しました。
- **MCP:** MCP サーバーも同じスキャナーを使うため、Docker の修正が反映されます。

### v0.3.1 · 2026-09-15
- **変更:** アプリ内アップデートの案内を明示的にし、インストール前に確認するようにしました。
- **変更:** クレジットを英語名表記に変更しました。
- **ドキュメント:** `npx` のインストールコマンドを専用のコードブロックにしました。

## インストール

1. **Gooliya Port Bar をダウンロード** —— [Releases](https://github.com/imsyuan/gooliya-port-bar/releases/latest) から最新の `.dmg` を入手してください。同じファイルが **Apple Silicon** と **Intel** の両方の Mac に対応しています。
2. **インストール** —— `Gooliya Port Bar.app` を Applications フォルダにドラッグし、ダブルクリックで開いてください。初回起動時は確認画面が表示されるので、「**システム設定 → プライバシーとセキュリティ**」で「**このまま開く**」をクリックし、パスワードまたは Touch ID で確認すれば完了です。以降は確認なしで開けます。

   <details>
   <summary>インストール手順の画像を見る</summary>
   <br>

   <img src="./assets/install-1.png" width="200" alt="Gooliya Port Bar.app を Applications フォルダにドラッグ" />
   <img src="./assets/install-2.png" width="200" alt="初回起動時に表示される確認画面" />
   <img src="./assets/install-3.png" width="200" alt="プライバシーとセキュリティ設定で「このまま開く」をクリック" />
   <img src="./assets/install-4.png" width="200" alt="開くことを再確認" />
   <img src="./assets/install-5.png" width="200" alt="パスワードまたは Touch ID で認証" />

   </details>

3. **使ってみる** —— 起動するとメニューバーに常駐します。ローカルの開発サーバーや Docker コンテナが自動でスキャンされ、クリックするだけでブラウザで開けます。

## AI コーディングエージェント向け(MCP)

Gooliya Port Bar には、読み取り専用の独立した [MCP](https://modelcontextprotocol.io/) サーバー(`@gooliya/port-bar-mcp`)も同梱されています。Claude Code のような AI コーディングエージェントが、GUI を開かなくても現在リッスン中のポートを確認できます。通信は stdio のみでネットワークポートは一切開かず、公開するツールも `list_ports` と `list_idle_ports` の2つだけ —— サービスを閉じたり削除したりする手段は提供していません。

インストール不要:

```bash
npx -y @gooliya/port-bar-mcp
```

MCP クライアント(例:Claude Code)に組み込む場合は、設定を同じコマンドに向けてください。例えば `.mcp.json`:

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

## 技術スタック

- [Tauri v2](https://tauri.app/)(Rust)— ネイティブシェル、tray icon、ウィンドウ管理を担当
- [SvelteKit](https://svelte.dev/) + [Svelte 5](https://svelte.dev/)(runes)— UI を担当し、静的 SPA としてビルド
- ポートスキャンは `lsof`、プロセス情報の取得は `ps` / `docker ps`(いずれも Rust 側で実行)

## 開発

Node.js と、お使いのプラットフォーム向けの [Tauri の前提条件](https://v2.tauri.app/start/prerequisites/)(Rust ツールチェーンなど)が必要です。

この repo には `pre-push` フックが同梱されており、push する前に [gitleaks](https://github.com/gitleaks/gitleaks)(`brew install gitleaks`)で外部に漏れた秘密情報がないかスキャンします。clone 後に一度だけ実行して有効化してください:

```bash
git config core.hooksPath .githooks
```

依存パッケージのインストール:

```bash
npm install
```

フルアプリ(Rust + ネイティブウィンドウ)—— Tauri のコマンドを動かすにはこちらが必須:

```bash
npm run tauri dev
```

フロントエンドのみ、通常のブラウザタブで実行(Tauri バックエンドなし、`invoke()` は失敗します):

```bash
npm run dev
```

フロントエンドの型チェック:

```bash
npm run check
```

## ビルド

```bash
npm run tauri build
```

Rust のユニットテストは `src-tauri/src/lib.rs` にあります:

```bash
cd src-tauri
cargo test
```

## スポンサー

Gooliya Port Bar が役に立ったら、コーヒーをおごっていただけると嬉しいです ☕️

[<img src="https://cdn.buymeacoffee.com/buttons/v2/default-yellow.png" alt="Buy Me A Coffee" height="41" width="174">](https://buymeacoffee.com/gooliya)

## ライセンス

[MIT](./LICENSE)
