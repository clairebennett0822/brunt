# brunt

[English](../README.md) | [简体中文](README.zh-CN.md) | **日本語** | [한국어](README.ko.md)

**Bruno（OpenCollection YAML）の HTTP リクエストをターミナルから直接負荷テストし、Coordinated Omission 補正済みの計測・CI 回帰ゲート・失敗リクエストのその場デバッグを行える CLI ツールです。**

![brunt ライブTUIダッシュボード・機密マスク済み失敗インスペクタ・その場編集再送デモ](assets/demo.gif)

## なぜ `brunt` なのか？

APIリクエストがすでに [Bruno](https://www.usebruno.com/)（OpenCollection YAML）としてGit管理されているなら、負荷テストのためにログインやチェックアウトのフローを別のJavaScriptスイートへ書き直す必要はありません。

`brunt` は単一のRustバイナリと共通の HTTP/1.1・HTTP/2（`hyper` + `rustls`）トランスポートで、単発デバッグと負荷テストの両方を実現します。

- **既存の HTTP リクエストを再利用** — 単一の OpenCollection YAML、ディレクトリ形式のコレクション、`curl` コマンド、URL 直指定、または `brunt.yml` のマルチステップシナリオ（統計から除外される VU ごとの `setup`、コレクション/フォルダ認証の継承、宣言的な `runtime.actions` / `assertions`、単純な `bru.setVar` の静的変換）をそのまま実行。事前に `brunt check` を走らせれば、実行可能なリクエスト・ローカル変数だけが必要なリクエスト・非対応機能を含むリクエストを明確に区別できます。
- **信頼できるレイテンシ計測** — 固定同時接続（`-c`）と固定到着レート（`--rate`）に対応し、**Coordinated Omission（協調的省略）補正をデフォルトで有効化**。`HdrHistogram` によるパーセンタイル集計、VUごとの変数/Cookie分離、ウォームアップ除外、クライアント側ボトルネック警告を備えます。
- **その場で失敗をデバッグ** — スループット・レイテンシ分布・`--fail-if` の判定を表示する `ratatui` 製ライブダッシュボード上で、`[Enter]` から原因別にまとめたマスク済みの失敗リクエスト/レスポンスを確認、`[e]` で `$EDITOR` を開いてYAMLを修正・即座に再送、`[+/-]` で実行中にVU数を調整できます。
- **CI向け回帰ゲート** — パイプ出力やCI環境ではTUIを自動無効化。構造化JSONレポート出力（`--json` / `-o report.json`）、ベースライン比較（`brunt compare`）、`--fail-if` しきい値判定（終了コード `0` 成功 / `1` しきい値違反 / `2` 引数・設定エラー）を提供します。
- **デフォルトで安全** — `--allow-host` または `brunt.yml` の `allow_hosts` で明示許可しない限りリモートホストへの負荷送信を拒否し、認証ヘッダーやトークン・クエリ内の機密値を自動マスクします。

## インストール

### ソースからビルド（`cargo`）

Rust 1.85 以降（edition 2024）が必要です：

```bash
cargo install --git https://github.com/clairebennett0822/brunt brunt
```

### ビルド済みバイナリ

Linux（`x86_64`）、macOS（`aarch64` / `x86_64`）、Windows（`x86_64`）向けのアーカイブと `SHA256SUMS.txt` を [GitHub Releases](https://github.com/clairebennett0822/brunt/releases) からダウンロードできます。

> **macOS に関する注意**：ビルド済みの macOS バイナリは署名・公証されていません。ブラウザからダウンロードすると Gatekeeper にブロックされる場合があるため、展開後に `xattr -d com.apple.quarantine ./brunt` を実行するか、`cargo` でソースからインストールしてください。

## クイックスタート

リポジトリ同梱のサンプルコレクション [`examples/shop/`](../examples/shop/) で試せます。まずデモサーバーを起動します（必要なのは Node.js だけです）：

```bash
node examples/shop/server.mjs
```

次に、別のターミナルで実行します：

```bash
# 単一の OpenCollection YAML リクエストから試す
brunt check examples/shop/auth/login.yml --env local
brunt send examples/shop/auth/login.yml --env local
brunt load examples/shop/auth/login.yml --env local -c 10 -d 5s

# 不足しているローカル変数やシークレットを --var で渡す
brunt check examples/shop/orders/list.yml --env local --var token=demo-token

# マルチステップシナリオの事前チェックと負荷テスト（非対応スクリプトを行番号付きで報告）
brunt check examples/shop --scenario checkout
brunt load examples/shop --scenario checkout

# デモサーバーに対して curl コマンドから直接負荷テスト
brunt load 'curl -H "Authorization: Bearer demo-token" http://127.0.0.1:8080/orders' -c 20 -d 15s

# 固定到着レート（CO補正デフォルト有効、最大20 VU）
brunt load examples/shop --scenario checkout --rate 50 -c 20 -d 10s

# ライブTUIやテキスト要約を保ちつつJSONベースラインを保存
brunt load examples/shop --scenario checkout -o main.json

# ベースライン比較とCIしきい値ゲート
brunt load examples/shop --scenario checkout --baseline main.json -o now.json --fail-if 'p99 > +20%' --fail-if 'error_rate > 1%'
brunt compare main.json now.json
```

### 自分のコレクションでの一般的な使い方

```bash
# コレクションなしで任意の URL を単発送信
brunt send https://httpbin.org/get

# 単一の OpenCollection YAML またはディレクトリを負荷テスト
brunt load users/list.yml -c 50 -d 30s

# リモートホストを明示的に許可して負荷テスト（安全のためデフォルトでは拒否）
brunt load --scenario checkout --allow-host staging.example.com
```

### ライブTUI操作

- `Enter` — 失敗インスペクタを開く（ステップと原因ごとにグループ化）
- `↑` / `↓` と `←` / `→` — 失敗の原因と、そのサンプルを選択
- `e` — `$VISUAL` / `$EDITOR` で失敗リクエストのYAMLを開き、保存後に即再送
- `+` / `-` — 実行中に仮想ユーザー数を増減
- `q` / `Ctrl-C` — 終了して最終サマリーを表示

## 対応範囲

`brunt` はディレクトリ形式の OpenCollection YAML における宣言的な HTTP サブセットを対象としており、非対応の機能を黙ってスキップせずファイルパスと行番号付きで即座に失敗します。

**対応済み：**

- **入力形式**：ディレクトリ形式の OpenCollection YAML コレクション（`opencollection.yml`、`folder.yml`、個別リクエスト `.yml`、`environments/*.yml`）、単一リクエスト `.yml`、`curl` コマンド、HTTP/HTTPS URL 直指定、および任意の `brunt.yml` シナリオ。
- **HTTP・認証**：HTTP/1.1 & HTTP/2、パス/クエリパラメータ、JSON/テキスト/XML/SPARQL/form-urlencoded/multipart ボディ、コレクション/フォルダ継承を含む `none` / `bearer` / `basic` / `apikey` 認証。
- **変数・ランタイム**：`{{var}}` と `{{process.env.NAME}}` テンプレート、組み込み動的プレースホルダー（`{{$guid}}`、`{{$timestamp}}`、`{{$randomInt}}` など）、宣言的な `runtime.actions`（`set-variable`）および `runtime.assertions`、単純な `bru.setVar` / `bru.setEnvVar` の静的変換。
- **負荷モデル**：固定同時接続（`-c`）と固定到着レート（`--rate`）、デフォルトの Coordinated Omission 補正およびウォームアップ除外。

**未対応：**

- 任意の JavaScript スクリプト（単純な `bru.setVar` / `bru.setEnvVar` を超える `pre-request`・`post-response`・`tests`・visualization）。
- HTTP 以外のリクエスト種別（`gRPC`、`WebSocket`、`GraphQL`）。
- 単一ファイルにバンドルされた OpenCollection（`bundled: true` / インライン `items:`）および旧形式の Bruno `.bru` / `bruno.json` コレクション。
- OAuth 2.0 / AWS SigV4 認証フロー、段階的なランプアップ（ramp-up）、CSV などの外部テストデータ入力。

負荷テスト前に `brunt check <collection-or-file>` を実行すると、`[VARS]`（対応済みだが `--env` や `--var KEY=VALUE` の指定のみ必要）と `[FAIL]`（非対応機能のファイル・行番号）を分けて確認できます。

## ベンチマークと精度検証

`./scripts/bench.sh 10 50` によるローカル再現結果（Apple Silicon `arm64`, macOS, `oha 1.17.0`, `wrk 4.2.0`）：

**スループット（50接続、10秒、遅延なしサーバー）**

| ツール | Requests/s | p50 (ms) | p90 (ms) | p99 (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `brunt` | 233,199 | 0.207 | 0.296 | 0.388 |
| `oha` | 226,306 | 0.216 | 0.272 | 0.357 |
| `wrk` | 255,068 | 0.145 | 0.221 | 0.289 |

**固定レート Coordinated Omission 検証（20 req/s、1接続、基本20ms + 50回に1回1秒ストール）**

| ツール | Requests/s | p50 (ms) | p90 (ms) | p99 (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `brunt`（デフォルトCO補正） | 19 | 263.935 | 889.343 | 1001.983 |
| `oha --latency-correction` | 19 | 262.902 | 888.155 | 1001.898 |
| `oha`（補正なし） | 19 | 21.923 | 22.025 | 1001.690 |

詳細は [`docs/benchmarks.md`](benchmarks.md) を参照してください。

## アーキテクチャと開発

設計方針は [ARCHITECTURE.md](../ARCHITECTURE.md)、変更履歴は [CHANGELOG.md](../CHANGELOG.md) を参照してください。

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`brunt` の一部は AI コーディング支援を用いて開発されています。テストは CI で実行され、ベンチマークは手動実行ですが `scripts/bench.sh` で再現できます。

## ライセンス

以下のいずれかのライセンスを選択して利用できます：

- Apache License, Version 2.0（[LICENSE-APACHE](../LICENSE-APACHE)）
- MIT License（[LICENSE-MIT](../LICENSE-MIT)）
