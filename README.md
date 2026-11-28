# dok3search

**한국어** · [English](README.en.md) · [简体中文](README.zh-CN.md) · [日本語](README.ja.md)

dok3search는 폐쇄망에서 문서와 소스 코드를 찾는 검색 플랫폼입니다. Rust 서버가 Tantivy로 로컬·영속 색인을 관리하고, 같은 프로세스에서 React 웹 화면을 제공합니다.

Offline document and source code search for air-gapped environments, powered by Rust and Tantivy.

[실제 사이트 · www.doksam.com](https://www.doksam.com/)

[![dok3search 검색 홈](docs/images/dok3search-live.png)](https://www.doksam.com/)

## 빠른 시작

Node.js, npm과 Rust 툴체인을 설치한 뒤 저장소 루트에서 실행합니다.

```sh
npm --prefix frontend ci
npm --prefix frontend run build
cargo run --locked --manifest-path backend/rust/Cargo.toml -p dok3-server
```

`http://127.0.0.1:8080`을 열어 내장 샘플을 검색합니다. 화면을 개발하려면 별도 터미널에서 `npm --prefix frontend run dev`를 실행합니다. Vite는 `/api`와 `/health` 요청을 `DOK3_API_URL`로 전달합니다. 기본값은 `http://127.0.0.1:8080`입니다.

## 문서 색인

`documents` 폴더를 만들고 파일을 넣습니다. 색인 데이터는 별도 폴더에 저장합니다.

```sh
mkdir -p documents
DOK3_SOURCE_DIR="$PWD/documents" DOK3_DATA_DIR="$PWD/.dok3-data" DOK3_ENABLE_ADMIN=true \
  cargo run --locked --manifest-path backend/rust/Cargo.toml -p dok3-server
```

| 설정 | 동작 |
| --- | --- |
| 소스·데이터 폴더 미설정 | 내장 샘플을 검색합니다(`in-memory-fake`). |
| `DOK3_SOURCE_DIR` | 시작할 때 로컬 Tantivy 색인을 만듭니다(`tantivy-local`). |
| `DOK3_SOURCE_DIR`과 `DOK3_DATA_DIR` | 색인과 소스 등록 정보를 재시작 후에도 유지합니다(`tantivy-persistent`). `DOK3_REFRESH_INTERVAL_SECS`로 증분 갱신 주기를 설정합니다. |

로컬 폴더에서 Markdown, HTML, PDF, DOCX, 일반 텍스트와 지원되는 소스 코드 파일을 읽습니다. PDF는 내장 텍스트를 추출합니다. Rust·Java·Go의 심볼은 Tree-sitter로 추출합니다. 실행 모드와 색인 문서 수는 `/health/ready`에서 확인합니다.

영속 모드에서 `DOK3_ENABLE_ADMIN=true`로 설정하면 `/admin/sources`와 `/admin/jobs`에서 소스와 색인 작업을 관리합니다. 관리자 기능을 켜면 서버는 IPv4 루프백에만 바인딩할 수 있습니다. 로컬 폴더, SQLite 파일, PostgreSQL, MySQL·MariaDB를 등록할 수 있습니다. PostgreSQL과 MySQL 계열은 접속 문자열이 들어 있는 서버 환경 변수의 이름을 저장합니다.

## API와 에이전트 연동

| 인터페이스 | 용도 |
| --- | --- |
| `POST /api/v1/search` | 필터와 분류별 집계, 페이지 이동을 지원하는 검색입니다. |
| `GET /api/v1/documents/{id}` | 문서 정보와 절 목차를 읽습니다. |
| `GET /api/v1/documents/{id}/sections/{sid}` | 절 본문을 문자 단위로 나눠 읽습니다. |
| `GET /api/v1/documents/{id}/original` | 원본이 있고 열람 권한이 있으면 내려받습니다. |
| `GET /api/v1/corpora` | 현재 호출자가 볼 수 있는 코퍼스 목록을 조회합니다. |
| `--mcp-stdio`, `--acp-stdio` | 표준 입출력으로 로컬 에이전트를 연결합니다. |
| `POST /mcp` | `DOK3_MCP_AUTH_TOKENS`로 설정한 Bearer 토큰을 사용해 HTTP로 연결합니다. 인증한 클라이언트는 공개 문서를 읽을 수 있습니다. |

서버 설정과 API 사용법은 [운영 매뉴얼](docs/manual/dok3search-manual.md)을 참고하세요.

## 내장 참고 자료와 배포

검색 화면의 개발 가이드에서 [Rust 자료](frontend/src/samples/rust-book/README.md)와 [Go 자료](frontend/src/samples/go-reference/README.md)를 찾을 수 있습니다. 검색 대상에는 제목·본문·코드가 포함됩니다. 정적 빌드에는 자료 본문과 그림이 들어갑니다.

배포 방법은 [Kubernetes](deploy/doksam/README.md), [Podman](deploy/podman-enterprise/README.md), [Windows 서비스](deploy/windows/README.md) 문서를 참고하세요.

## 개발 검증

```sh
cargo fmt --manifest-path backend/rust/Cargo.toml --all -- --check
cargo clippy --manifest-path backend/rust/Cargo.toml --workspace --all-targets --locked -- -D warnings
cargo test --manifest-path backend/rust/Cargo.toml --workspace --locked
npm --prefix frontend run build
npm --prefix frontend run test:coverage
python3 scripts/check-design-copy.py
```

아키텍처와 계약 명세의 원본은 [설계 저장소](https://github.com/LeeYudok/dok3search-design)에 있습니다. 앱에 포함한 설계 사본의 원본 커밋과 파일 해시는 [provenance.json](frontend/src/samples/design/provenance.json)에서 확인할 수 있습니다.

[MIT 라이선스](LICENSE) · [변경 이력](CHANGELOG.md)
