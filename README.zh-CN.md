# dok3search

[한국어](README.md) · [English](README.en.md) · **简体中文** · [日本語](README.ja.md)

dok3search 是面向隔离网络的文档和源代码搜索平台。Rust 服务使用 Tantivy 管理本地索引和持久化索引，并在同一进程中提供 React 网页界面。

[在线演示 · www.doksam.com](https://www.doksam.com/)

[![dok3search 搜索首页](docs/images/dok3search-live.png)](https://www.doksam.com/)

## 快速开始

安装 Node.js、npm 和 Rust 工具链后，在仓库根目录运行以下命令。

```sh
npm --prefix frontend ci
npm --prefix frontend run build
cargo run --locked --manifest-path backend/rust/Cargo.toml -p dok3-server
```

打开 `http://127.0.0.1:8080` 搜索内置示例。开发前端时，在另一个终端运行 `npm --prefix frontend run dev`。Vite 将 `/api` 和 `/health` 请求转发到 `DOK3_API_URL`，默认值为 `http://127.0.0.1:8080`。

## 为文档建立索引

创建 `documents` 目录并放入文件。索引数据存放在单独的目录中。

```sh
mkdir -p documents
DOK3_SOURCE_DIR="$PWD/documents" DOK3_DATA_DIR="$PWD/.dok3-data" DOK3_ENABLE_ADMIN=true \
  cargo run --locked --manifest-path backend/rust/Cargo.toml -p dok3-server
```

| 设置 | 行为 |
| --- | --- |
| 未设置来源目录和数据目录 | 搜索内置示例（`in-memory-fake`）。 |
| `DOK3_SOURCE_DIR` | 启动时建立本地 Tantivy 索引（`tantivy-local`）。 |
| `DOK3_SOURCE_DIR` 和 `DOK3_DATA_DIR` | 重启后保留索引和来源注册信息（`tantivy-persistent`）。通过 `DOK3_REFRESH_INTERVAL_SECS` 设置增量更新间隔。 |

本地目录支持 Markdown、HTML、PDF、DOCX、纯文本以及受支持的源代码文件。PDF 解析器提取文件内嵌的文本。Rust、Java 和 Go 使用 Tree-sitter 提取符号。通过 `/health/ready` 查看运行模式和已索引的文档数。

在持久化模式下设置 `DOK3_ENABLE_ADMIN=true`，即可在 `/admin/sources` 和 `/admin/jobs` 管理来源和索引任务。启用管理功能时，服务必须绑定到 IPv4 回环地址。可注册本地目录、SQLite 文件、PostgreSQL、MySQL 和 MariaDB。注册 PostgreSQL 或 MySQL 系列数据库时，系统保存存放连接字符串的服务端环境变量名。

## API 和智能体集成

| 接口 | 用途 |
| --- | --- |
| `POST /api/v1/search` | 搜索并使用筛选、分类计数和分页。 |
| `GET /api/v1/documents/{id}` | 读取文档信息和章节目录。 |
| `GET /api/v1/documents/{id}/sections/{sid}` | 按字符分页读取章节正文。 |
| `GET /api/v1/documents/{id}/original` | 在原文件可用且有权限时下载。 |
| `GET /api/v1/corpora` | 列出当前调用者可见的语料库。 |
| `--mcp-stdio`、`--acp-stdio` | 通过标准输入输出连接本地智能体。 |
| `POST /mcp` | 通过 HTTP 连接 MCP 客户端，使用 `DOK3_MCP_AUTH_TOKENS` 配置的 Bearer 令牌。通过验证的客户端可访问公开文档。 |

服务设置和 API 用法请参阅[运维手册](docs/manual/dok3search-manual.md)。

## 内置参考资料和部署

可在搜索界面的开发指南中查阅 [Rust 资料](frontend/src/samples/rust-book/README.md)和 [Go 资料](frontend/src/samples/go-reference/README.md)。搜索范围包括标题、正文和代码。静态构建包含指南的正文和图片。

部署方式请参阅 [Kubernetes](deploy/doksam/README.md)、[Podman](deploy/podman-enterprise/README.md) 和 [Windows 服务](deploy/windows/README.md)指南。

## 开发检查

```sh
cargo fmt --manifest-path backend/rust/Cargo.toml --all -- --check
cargo clippy --manifest-path backend/rust/Cargo.toml --workspace --all-targets --locked -- -D warnings
cargo test --manifest-path backend/rust/Cargo.toml --workspace --locked
npm --prefix frontend run build
npm --prefix frontend run test:coverage
python3 scripts/check-design-copy.py
```

[设计仓库](https://github.com/LeeYudok/dok3search-design)保存架构和接口契约规范。随应用提供的设计副本在 [provenance.json](frontend/src/samples/design/provenance.json) 中记录上游提交和文件哈希。

[MIT 许可证](LICENSE) · [变更日志](CHANGELOG.md)
