# dok3search

**English** · [한국어](README.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md)

dok3search is an offline document and source code search platform. Its Rust server uses Tantivy for local and persistent indexes and can serve the React web interface from the same process.

[Live demo · www.doksam.com](https://www.doksam.com/)

[![dok3search search home](docs/images/dok3search-live.png)](https://www.doksam.com/)

## Quick start

Run these commands from the repository root with Node.js, npm, and the Rust toolchain installed.

```sh
npm --prefix frontend ci
npm --prefix frontend run build
cargo run --locked --manifest-path backend/rust/Cargo.toml -p dok3-server
```

Open `http://127.0.0.1:8080` to search the bundled samples. For frontend development, run `npm --prefix frontend run dev` in a separate terminal. Vite proxies `/api` and `/health` to `DOK3_API_URL`, which defaults to `http://127.0.0.1:8080`.

## Index your documents

Create a `documents` directory and put a few files in it. Run the server with a separate directory for persistent data.

```sh
mkdir -p documents
DOK3_SOURCE_DIR="$PWD/documents" DOK3_DATA_DIR="$PWD/.dok3-data" DOK3_ENABLE_ADMIN=true \
  cargo run --locked --manifest-path backend/rust/Cargo.toml -p dok3-server
```

| Settings | Behavior |
| --- | --- |
| Source and data directories unset | Searches bundled samples (`in-memory-fake`). |
| `DOK3_SOURCE_DIR` | Builds a local Tantivy index on startup (`tantivy-local`). |
| `DOK3_SOURCE_DIR` and `DOK3_DATA_DIR` | Persists the index and source registry across restarts (`tantivy-persistent`). Set `DOK3_REFRESH_INTERVAL_SECS` to schedule incremental refreshes. |

Local folders support Markdown, HTML, PDF, DOCX, plain text and supported source code files. PDF extraction reads embedded text. Rust, Java, and Go symbol extraction uses Tree-sitter. Check `/health/ready` for the active mode and document count.

In persistent mode, `DOK3_ENABLE_ADMIN=true` enables source registration and indexing jobs at `/admin/sources` and `/admin/jobs`. The server requires an IPv4 loopback bind when admin is enabled. You can register local folders, SQLite files, PostgreSQL databases, and MySQL or MariaDB databases. PostgreSQL and MySQL registrations store the name of the server environment variable holding the connection string.

## API and agent integration

| Interface | Use |
| --- | --- |
| `POST /api/v1/search` | Search with filters, facets, and pagination. |
| `GET /api/v1/documents/{id}` | Read document metadata and the section outline. |
| `GET /api/v1/documents/{id}/sections/{sid}` | Read a section with character-based pagination. |
| `GET /api/v1/documents/{id}/original` | Download the original file when available and authorized. |
| `GET /api/v1/corpora` | List corpora visible to the current caller. |
| `--mcp-stdio`, `--acp-stdio` | Connect a local agent over standard input and output. |
| `POST /mcp` | Connect an MCP client over HTTP using a Bearer token configured in `DOK3_MCP_AUTH_TOKENS`. Authenticated clients access public documents. |

See the [operator manual](docs/manual/dok3search-manual.md) for server settings and API usage.

## Bundled reference material and deployment

The bundled [Rust guide](frontend/src/samples/rust-book/README.md) and [Go guide](frontend/src/samples/go-reference/README.md) are available under Development Guides in the search UI. Search results include titles, text, and code. The static build includes the guide text and images.

See the deployment guides for [Kubernetes](deploy/doksam/README.md), [Podman](deploy/podman-enterprise/README.md), and [Windows Service](deploy/windows/README.md).

## Development checks

```sh
cargo fmt --manifest-path backend/rust/Cargo.toml --all -- --check
cargo clippy --manifest-path backend/rust/Cargo.toml --workspace --all-targets --locked -- -D warnings
cargo test --manifest-path backend/rust/Cargo.toml --workspace --locked
npm --prefix frontend run build
npm --prefix frontend run test:coverage
python3 scripts/check-design-copy.py
```

The [design repository](https://github.com/LeeYudok/dok3search-design) holds the architecture and contract specifications. The bundled design copy records its upstream commit and file hashes in [provenance.json](frontend/src/samples/design/provenance.json).

[MIT license](LICENSE) · [Changelog](CHANGELOG.md)
