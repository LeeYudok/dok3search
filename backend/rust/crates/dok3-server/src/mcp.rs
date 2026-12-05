//! MCP runtime wiring for the `dok3search` binary.
//!
//! - HTTP: mounts the `dok3-agent` Streamable HTTP router (`POST /mcp`) on the same Axum app as
//!   `/api/v1/*` and `/health/ready`, sharing one [`SearchService`].
//! - stdio: `--mcp-stdio` serves newline-delimited JSON-RPC on stdin/stdout instead of HTTP.
//!
//! HTTP requires a Bearer token. Both transports use the public document scope.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use dok3_agent::{
    AcpAdapter, McpServer, PrincipalResolver, build_agent_router_with_auth, build_mcp_router,
};
use dok3_api::AuthConfig;
use dok3_api::auth::AuthRejection;
use dok3_api::{ApiState, Router, build_router_with_extra};
use dok3_core::Dok3Error;
use dok3_domain::Principal;
use dok3_search::SearchService;

/// CLI flag selecting stdio MCP mode instead of the HTTP server.
pub const MCP_STDIO_FLAG: &str = "--mcp-stdio";

/// CLI flag selecting stdio ACP mode instead of the HTTP server.
pub const ACP_STDIO_FLAG: &str = "--acp-stdio";

/// CLI flag selecting the Windows SCM service entrypoint.
pub const WINDOWS_SERVICE_FLAG: &str = "--windows-service";

/// Process run mode selected by CLI flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliMode {
    /// Default HTTP server with console (Ctrl-C) shutdown.
    Http,
    /// Stdio MCP server (`--mcp-stdio`).
    McpStdio,
    /// Stdio ACP server (`--acp-stdio`).
    AcpStdio,
    /// Windows SCM service (`--windows-service`).
    WindowsService,
}

/// Parses process arguments (excluding `argv[0]`). `--mcp-stdio`, `--acp-stdio`, and
/// `--windows-service` are mutually exclusive; unknown arguments are rejected.
pub fn parse_cli_args<I>(args: I) -> Result<CliMode, String>
where
    I: IntoIterator<Item = String>,
{
    let mut mcp_stdio = false;
    let mut acp_stdio = false;
    let mut service = false;
    for arg in args {
        match arg.as_str() {
            MCP_STDIO_FLAG => mcp_stdio = true,
            ACP_STDIO_FLAG => acp_stdio = true,
            WINDOWS_SERVICE_FLAG => service = true,
            _ => {
                return Err(format!(
                    "unknown argument '{arg}' (supported: {MCP_STDIO_FLAG}, {ACP_STDIO_FLAG}, {WINDOWS_SERVICE_FLAG})"
                ));
            }
        }
    }
    match (mcp_stdio, acp_stdio, service) {
        (true, false, false) => Ok(CliMode::McpStdio),
        (false, true, false) => Ok(CliMode::AcpStdio),
        (false, false, true) => Ok(CliMode::WindowsService),
        (false, false, false) => Ok(CliMode::Http),
        _ => Err(format!(
            "{MCP_STDIO_FLAG}, {ACP_STDIO_FLAG}, and {WINDOWS_SERVICE_FLAG} are mutually exclusive"
        )),
    }
}

/// Builds the anonymous-public MCP server over the shared search service.
pub fn anonymous_server(search: &Arc<SearchService>) -> McpServer {
    McpServer::new(Arc::clone(search), Principal::anonymous_public())
}

/// Builds the full HTTP app: REST API, health, optional SPA, `/mcp`, A2A, and `/llms.txt`.
pub fn build_app(
    state: ApiState,
    static_dir: Option<PathBuf>,
    mcp_tokens: Option<&str>,
) -> Result<Router, String> {
    let auth = AuthConfig::from_parts("bearer", "", "", mcp_tokens)
        .map_err(|err| format!("invalid DOK3_MCP_AUTH_TOKENS: {err}"))?;
    let server = Arc::new(anonymous_server(&state.search));
    let mcp = build_mcp_router(Arc::clone(&server))
        .route_layer(middleware::from_fn_with_state(auth.clone(), require_bearer));
    let a2a_resolver: PrincipalResolver = Arc::new(move |headers| {
        if headers.contains_key(header::AUTHORIZATION) {
            auth.resolve_principal(headers, &Principal::anonymous_public())
                .map_err(|err| Dok3Error::InvalidInput(err.0.to_string()))
        } else {
            Err(Dok3Error::InvalidInput(
                "valid MCP Bearer token required".to_string(),
            ))
        }
    });
    let doc_count = state.search.health_ready(&state.mode).document_count;
    let agent = build_agent_router_with_auth(server, doc_count, &state.mode, mcp, a2a_resolver);
    Ok(build_router_with_extra(state, static_dir, Some(agent)))
}

async fn require_bearer(State(auth): State<AuthConfig>, request: Request, next: Next) -> Response {
    if request.headers().contains_key(header::AUTHORIZATION)
        && auth
            .resolve_principal(request.headers(), &Principal::anonymous_public())
            .is_ok()
    {
        return next.run(request).await;
    }
    let mut response = AuthRejection("valid MCP Bearer token required").into_response();
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

/// Serves MCP over stdin/stdout until EOF. Diagnostics must go to stderr only.
pub async fn serve_stdio(search: Arc<SearchService>) -> Result<(), String> {
    let server = anonymous_server(&search);
    tokio::task::spawn_blocking(move || server.serve_stdio())
        .await
        .map_err(|err| format!("MCP stdio task failed: {err}"))?
        .map_err(|err| format!("MCP stdio I/O error: {err}"))
}

/// Serves ACP over stdin/stdout until EOF with `Principal::anonymous_public()`.
pub async fn serve_acp_stdio(search: Arc<SearchService>) -> Result<(), String> {
    let adapter = AcpAdapter::new(search);
    tokio::task::spawn_blocking(move || adapter.serve_stdio(&Principal::anonymous_public()))
        .await
        .map_err(|err| format!("ACP stdio task failed: {err}"))?
        .map_err(|err| format!("ACP stdio I/O error: {err}"))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode, header};
    use dok3_agent::MCP_PROTOCOL_VERSION_HEADER;
    use dok3_api::ApiState;
    use dok3_domain::{AclScope, Document, DocumentSection, RevisionId, SectionId, SourceId};
    use dok3_search::{InMemorySearchRepository, SearchService};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::{CliMode, anonymous_server, build_app, parse_cli_args};

    fn doc(id: &str, title: &str, body: &str, acl_scope: AclScope) -> Document {
        Document {
            id: id.into(),
            revision_id: RevisionId::new("rev-1"),
            source_id: SourceId::new("src"),
            source: "테스트".to_string(),
            title: title.to_string(),
            summary: title.to_string(),
            category: "guide".to_string(),
            topic: None,
            tag: "Rust".to_string(),
            tags: vec!["Rust".to_string()],
            keywords: vec![],
            language: "ko".to_string(),
            version: "1.0".to_string(),
            date: Some("2026-11-22".to_string()),
            source_uri: format!("test://{id}"),
            sample_path: None,
            acl_scope,
            content_hash: format!("hash-{id}"),
            body: body.to_string(),
            markdown: None,
            sections: vec![DocumentSection {
                section_id: SectionId::new("s1"),
                heading: title.to_string(),
                anchor: "s1".to_string(),
                order: 1,
                line_start: 1,
                line_end: 2,
                body: body.to_string(),
            }],
        }
    }

    fn fixture_search() -> Arc<SearchService> {
        let docs = vec![
            doc(
                "pub-doc",
                "Rust 소유권 입문",
                "소유권 이동 규칙 설명",
                AclScope::Public,
            ),
            doc(
                "sec-doc",
                "대외비 소유권 장애 조치",
                "소유권 비밀 복구 절차",
                AclScope::internal("security"),
            ),
        ];
        let repo = Arc::new(InMemorySearchRepository::new(docs, vec![]));
        Arc::new(SearchService::new(repo.clone(), repo))
    }

    fn app_with_static(static_dir: Option<std::path::PathBuf>) -> axum::Router {
        build_app(
            ApiState::new(fixture_search()),
            static_dir,
            Some("test-key:mcp-test:public"),
        )
        .unwrap()
    }

    fn mcp_post(body: Value) -> Request<Body> {
        Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header(header::AUTHORIZATION, "Bearer test-key")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    async fn read_json(resp: axum::response::Response) -> Value {
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn assert_security_headers(resp: &axum::response::Response) {
        let headers = resp.headers();
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
        assert!(
            headers[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("frame-ancestors 'none'")
        );
    }

    fn hit_ids(result: &Value) -> Vec<String> {
        result["result"]["structuredContent"]["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["document_id"].as_str().unwrap().to_string())
            .collect()
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn cli_parses_flag_combinations() {
        assert_eq!(parse_cli_args(args(&[])), Ok(CliMode::Http));
        assert_eq!(
            parse_cli_args(args(&["--mcp-stdio"])),
            Ok(CliMode::McpStdio)
        );
        assert_eq!(
            parse_cli_args(args(&["--windows-service"])),
            Ok(CliMode::WindowsService)
        );
        assert!(parse_cli_args(args(&["--mcp-stdio", "--windows-service"])).is_err());
        assert!(parse_cli_args(args(&["--windows-service", "--mcp-stdio"])).is_err());
        assert!(parse_cli_args(args(&["--mcp"])).is_err());
        assert!(parse_cli_args(args(&["--mcp-stdio", "x"])).is_err());
        assert!(parse_cli_args(args(&["--windows-service", "x"])).is_err());
    }

    #[tokio::test]
    async fn mcp_initialize_list_and_kb_search_over_shared_app() {
        let app = app_with_static(None);

        let init = app
            .clone()
            .oneshot(mcp_post(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": { "name": "test", "version": "0" }
                }
            })))
            .await
            .unwrap();
        assert_eq!(init.status(), StatusCode::OK);
        assert_security_headers(&init);
        assert_eq!(init.headers()[MCP_PROTOCOL_VERSION_HEADER], "2025-11-25");
        let init_json = read_json(init).await;
        assert_eq!(init_json["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(init_json["result"]["serverInfo"]["name"], "dok3search-mcp");

        let list = app
            .clone()
            .oneshot(mcp_post(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/list"
            })))
            .await
            .unwrap();
        assert_eq!(list.status(), StatusCode::OK);
        let list_json = read_json(list).await;
        let names: Vec<&str> = list_json["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"kb_search"), "tools: {names:?}");

        let call = app
            .oneshot(mcp_post(json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "kb_search", "arguments": { "query": "소유권" } }
            })))
            .await
            .unwrap();
        assert_eq!(call.status(), StatusCode::OK);
        let call_json = read_json(call).await;
        assert_eq!(call_json["result"]["isError"], false);
        // Anonymous HTTP caller sees only public documents (fail-closed ACL).
        assert_eq!(hit_ids(&call_json), vec!["pub-doc".to_string()]);
    }

    #[tokio::test]
    async fn mcp_rejects_missing_invalid_and_unconfigured_bearer_tokens() {
        let state = ApiState::new(fixture_search());
        for (tokens, authorization) in [
            (Some("test-key:mcp-test:public"), None),
            (Some("test-key:mcp-test:public"), Some("Bearer wrong-key")),
            (None, Some("Bearer test-key")),
        ] {
            let app = build_app(state.clone(), None, tokens).unwrap();
            for method in [Method::GET, Method::POST] {
                let mut request = mcp_post(json!({"jsonrpc":"2.0","id":1,"method":"ping"}));
                *request.method_mut() = method;
                request.headers_mut().remove(header::AUTHORIZATION);
                if let Some(value) = authorization {
                    request
                        .headers_mut()
                        .insert(header::AUTHORIZATION, value.parse().unwrap());
                }
                let response = app.clone().oneshot(request).await.unwrap();
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
                assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
            }
        }
    }

    #[tokio::test]
    async fn mcp_get_is_405_and_foreign_origin_is_403() {
        let app = app_with_static(None);

        let get = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/mcp")
                    .header(header::AUTHORIZATION, "Bearer test-key")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(get.headers()[header::ALLOW], "POST");
        assert_security_headers(&get);

        let mut foreign = mcp_post(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }));
        foreign
            .headers_mut()
            .insert(header::ORIGIN, "https://evil.example".parse().unwrap());
        let foreign_resp = app.clone().oneshot(foreign).await.unwrap();
        assert_eq!(foreign_resp.status(), StatusCode::FORBIDDEN);
        assert_security_headers(&foreign_resp);

        let mut loopback = mcp_post(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }));
        loopback
            .headers_mut()
            .insert(header::ORIGIN, "http://127.0.0.1:8080".parse().unwrap());
        let loopback_resp = app.oneshot(loopback).await.unwrap();
        assert_eq!(loopback_resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn rest_api_and_health_coexist_with_mcp() {
        let app = app_with_static(None);

        let health = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/health/ready")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);
        assert_security_headers(&health);
        let health_json = read_json(health).await;
        assert_eq!(health_json["status"], "ready");

        let search = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/search")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({ "query": "소유권" }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(search.status(), StatusCode::OK);
        let search_json = read_json(search).await;
        let ids: Vec<&str> = search_json["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["document_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["pub-doc"]);
    }

    #[tokio::test]
    async fn mcp_route_wins_over_spa_fallback() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "<html>spa</html>").unwrap();
        let app = app_with_static(Some(dir.path().to_path_buf()));

        let get = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/mcp")
                    .header(header::AUTHORIZATION, "Bearer test-key")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get.status(), StatusCode::METHOD_NOT_ALLOWED);

        let ping_req = mcp_post(json!({ "jsonrpc": "2.0", "id": 9, "method": "ping" }));
        let ping = app.clone().oneshot(ping_req).await.unwrap();
        assert_eq!(ping.status(), StatusCode::OK);
        assert_eq!(read_json(ping).await["id"], 9);

        let spa = app
            .oneshot(
                Request::builder()
                    .uri("/some/client/route")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(spa.status(), StatusCode::OK);
        let html = spa.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&html[..], b"<html>spa</html>");
    }

    #[tokio::test]
    async fn mcp_self_searches_and_reads_builtin_operations_manual() {
        let repo = Arc::new(InMemorySearchRepository::from_seed(None));
        let search = Arc::new(SearchService::new(repo.clone(), repo));
        let app = build_app(
            ApiState::new(search),
            None,
            Some("test-key:mcp-test:public"),
        )
        .unwrap();

        let found = app
            .clone()
            .oneshot(mcp_post(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "kb_search",
                    "arguments": { "query": "DOK3_DATA_DIR 백업", "category": "manual" }
                }
            })))
            .await
            .unwrap();
        assert_eq!(found.status(), StatusCode::OK);
        let found_json = read_json(found).await;
        assert_eq!(found_json["result"]["isError"], false);
        let ids = hit_ids(&found_json);
        assert!(ids.contains(&"dok3search-manual".to_string()), "{ids:?}");
        let hits = found_json["result"]["structuredContent"]["hits"]
            .as_array()
            .unwrap();
        assert!(hits.iter().all(|hit| hit["category"] == "manual"));

        let doc = app
            .clone()
            .oneshot(mcp_post(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "kb_get_document",
                    "arguments": { "document_id": "dok3search-manual" }
                }
            })))
            .await
            .unwrap();
        let doc_json = read_json(doc).await;
        let detail = &doc_json["result"]["structuredContent"];
        assert_eq!(detail["category"], "manual");
        let section_ids: Vec<&str> = detail["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["section_id"].as_str().unwrap())
            .collect();
        assert!(section_ids.contains(&"section-mcp-도구"));

        let section = app
            .oneshot(mcp_post(json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "kb_get_section",
                    "arguments": {
                        "document_id": "dok3search-manual",
                        "section_id": "section-mcp-도구"
                    }
                }
            })))
            .await
            .unwrap();
        assert_eq!(section.status(), StatusCode::OK);
        let section_json = read_json(section).await;
        assert_eq!(section_json["result"]["isError"], false);
        let read = &section_json["result"]["structuredContent"];
        assert_eq!(
            read["heading_path"],
            json!(["dok3search 제품·운영 매뉴얼", "MCP 도구"])
        );
        assert_eq!(read["citation"]["section"], "section-mcp-도구");
        assert_eq!(
            read["citation"]["source_uri"],
            "repo://docs/manual/dok3search-manual.md"
        );
        let text = read["text"].as_str().unwrap();
        for tool in [
            "kb_search",
            "kb_get_document",
            "kb_get_section",
            "kb_search_api",
            "kb_search_error",
            "kb_search_code",
            "kb_list_categories",
        ] {
            assert!(text.contains(tool), "missing {tool}");
        }
    }

    #[test]
    fn stdio_server_is_anonymous_public() {
        let server = anonymous_server(&fixture_search());
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"kb_search","arguments":{"query":"소유권"}}}"#,
            "\n",
        );
        let mut out = Vec::new();
        server
            .serve_reader_writer(Cursor::new(input.as_bytes()), &mut out)
            .unwrap();
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2, "notification must not produce output");
        assert_eq!(lines[0]["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(hit_ids(&lines[1]), vec!["pub-doc".to_string()]);
    }

    #[tokio::test]
    async fn a2a_requires_bearer_while_agent_card_is_public() {
        let app = app_with_static(None);

        let card = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/.well-known/agent.json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(card.status(), StatusCode::OK);

        let a2a_body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tasks/send",
            "params": {
                "id": "t-1",
                "message": { "role": "user", "parts": [{ "type": "text", "text": "소유권" }] }
            }
        });

        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/a2a")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(a2a_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            unauth.headers().get(header::WWW_AUTHENTICATE).unwrap(),
            "Bearer"
        );

        let bad = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/a2a")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::AUTHORIZATION, "Bearer wrong-key")
                    .body(Body::from(a2a_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);

        let ok = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/a2a")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::AUTHORIZATION, "Bearer test-key")
                    .body(Body::from(a2a_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let resp = read_json(ok).await;
        assert_eq!(resp["result"]["status"]["state"], "completed");

        let acp_body = json!({ "action": "search", "query": "소유권", "limit": 5 });
        let acp_unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/acp")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(acp_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(acp_unauth.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            acp_unauth.headers().get(header::WWW_AUTHENTICATE).unwrap(),
            "Bearer"
        );

        let acp_ok = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/acp")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::AUTHORIZATION, "Bearer test-key")
                    .body(Body::from(acp_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(acp_ok.status(), StatusCode::OK);
    }
}
