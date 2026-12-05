# dok3search

[한국어](README.md) · [English](README.en.md) · [简体中文](README.zh-CN.md) · **日本語**

dok3search は、閉域網で文書とソースコードを検索するためのプラットフォームです。Rust サーバーが Tantivy でローカル索引と永続索引を管理し、同じプロセスで React の Web UI を配信します。

[公開デモ · www.doksam.com](https://www.doksam.com/)

[![dok3search の検索ホーム](docs/images/dok3search-live.png)](https://www.doksam.com/)

## クイックスタート

Node.js、npm、Rust ツールチェーンをインストールし、リポジトリのルートで以下を実行します。

```sh
npm --prefix frontend ci
npm --prefix frontend run build
cargo run --locked --manifest-path backend/rust/Cargo.toml -p dok3-server
```

`http://127.0.0.1:8080` を開くと、同梱のサンプルを検索できます。フロントエンドを開発するときは、別のターミナルで `npm --prefix frontend run dev` を実行します。Vite は `/api` と `/health` のリクエストを `DOK3_API_URL` に転送します。既定値は `http://127.0.0.1:8080` です。

## 文書の索引作成

`documents` ディレクトリを作成し、ファイルを置きます。索引データは別のディレクトリに保存します。

```sh
mkdir -p documents
DOK3_SOURCE_DIR="$PWD/documents" DOK3_DATA_DIR="$PWD/.dok3-data" DOK3_ENABLE_ADMIN=true \
  cargo run --locked --manifest-path backend/rust/Cargo.toml -p dok3-server
```

| 設定 | 動作 |
| --- | --- |
| ソースとデータのディレクトリを未設定 | 同梱のサンプルを検索します（`in-memory-fake`）。 |
| `DOK3_SOURCE_DIR` | 起動時にローカルの Tantivy 索引を作成します（`tantivy-local`）。 |
| `DOK3_SOURCE_DIR` と `DOK3_DATA_DIR` | 再起動後も索引とソースの登録情報を保持します（`tantivy-persistent`）。`DOK3_REFRESH_INTERVAL_SECS` で差分更新の間隔を設定できます。 |

ローカルフォルダーでは Markdown、HTML、PDF、DOCX、プレーンテキスト、および対応するソースコードファイルを読み込めます。PDF からは埋め込まれたテキストを抽出します。Rust、Java、Go のシンボルは Tree-sitter で抽出します。`/health/ready` で実行モードと索引済みの文書数を確認できます。

永続モードで `DOK3_ENABLE_ADMIN=true` を設定すると、`/admin/sources` と `/admin/jobs` でソースと索引ジョブを管理できます。管理機能を有効にする場合は、IPv4 ループバックアドレスへのバインドが必要です。ローカルフォルダー、SQLite ファイル、PostgreSQL、MySQL、MariaDB を登録できます。PostgreSQL と MySQL 系では、接続文字列を格納するサーバー側の環境変数名を保存します。

## API とエージェント連携

| インターフェース | 用途 |
| --- | --- |
| `POST /api/v1/search` | フィルター、分類別の件数、ページ移動に対応する検索です。 |
| `GET /api/v1/documents/{id}` | 文書情報とセクションの目次を取得します。 |
| `GET /api/v1/documents/{id}/sections/{sid}` | セクション本文を文字単位で分割して取得します。 |
| `GET /api/v1/documents/{id}/original` | 原本があり、閲覧権限がある場合にダウンロードします。 |
| `GET /api/v1/corpora` | 現在の呼び出し元が閲覧できるコーパスを取得します。 |
| `--mcp-stdio`、`--acp-stdio` | 標準入出力でローカルエージェントを接続します。 |
| `POST /mcp` | `DOK3_MCP_AUTH_TOKENS` で設定した Bearer トークンを使い、HTTP で MCP クライアントを接続します。認証済みのクライアントは公開文書を参照できます。 |

サーバーの設定と API の使い方は[運用マニュアル](docs/manual/dok3search-manual.md)を参照してください。

## 同梱の参考資料とデプロイ

検索画面の開発ガイドで [Rust の資料](frontend/src/samples/rust-book/README.md)と [Go の資料](frontend/src/samples/go-reference/README.md)を参照できます。タイトル、本文、コードが検索対象です。静的ビルドには資料の本文と画像が含まれます。

デプロイ手順は [Kubernetes](deploy/doksam/README.md)、[Podman](deploy/podman-enterprise/README.md)、[Windows サービス](deploy/windows/README.md)の各文書を参照してください。

## 開発時のチェック

```sh
cargo fmt --manifest-path backend/rust/Cargo.toml --all -- --check
cargo clippy --manifest-path backend/rust/Cargo.toml --workspace --all-targets --locked -- -D warnings
cargo test --manifest-path backend/rust/Cargo.toml --workspace --locked
npm --prefix frontend run build
npm --prefix frontend run test:coverage
python3 scripts/check-design-copy.py
```

アーキテクチャと契約仕様の原本は[設計リポジトリ](https://github.com/LeeYudok/dok3search-design)にあります。同梱した設計資料の原本コミットとファイルハッシュは [provenance.json](frontend/src/samples/design/provenance.json) に記録しています。

[MIT ライセンス](LICENSE) · [変更履歴](CHANGELOG.md)
