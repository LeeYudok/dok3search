use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use dok3_agent::{
    AcpAdapter, AcpRequest, AcpResponse, McpServer, PrincipalResolver, build_agent_router,
    build_agent_router_with_auth, build_mcp_router,
};
use dok3_core::Dok3Error;
use dok3_domain::{
    AclScope, Document, DocumentSection, Principal, RevisionId, SectionId, SourceId,
};
use dok3_search::{InMemorySearchRepository, SearchService};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

fn sample_doc(id: &str, title: &str, body: &str, acl_scope: AclScope) -> Document {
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
        date: Some("2026-11-24".to_string()),
        source_uri: format!("test://{id}"),
        sample_path: None,
        acl_scope,
        content_hash: format!("hash-{id}"),
        body: body.to_string(),
        markdown: None,
        sections: vec![DocumentSection {
            section_id: SectionId::new("s1"),
            heading: "개요".to_string(),
            anchor: "s1".to_string(),
            order: 1,
            line_start: 1,
            line_end: 2,
            body: body.to_string(),
        }],
    }
}

fn search_service() -> Arc<SearchService> {
    let repo = Arc::new(InMemorySearchRepository::new(
        vec![
            sample_doc(
                "pub-1",
                "공개 Rust 가이드",
                "borrow checker 설명",
                AclScope::Public,
            ),
            sample_doc(
                "priv-1",
                "내부 대외비 문서",
                "borrow checker 내부 정책",
                AclScope::Internal("team-a".to_string()),
            ),
        ],
        Vec::new(),
    ));
    Arc::new(SearchService::new(repo.clone(), repo))
}

#[tokio::test]
async fn serves_agent_card_llms_txt_and_a2a_tasks_with_acl() {
    let search = search_service();
    let mcp = Arc::new(McpServer::new(search, Principal::anonymous_public()));
    let app = build_agent_router(mcp, 2, "in-memory-fake");

    let card_resp = app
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
    assert_eq!(card_resp.status(), StatusCode::OK);
    let card_body = card_resp.into_body().collect().await.unwrap().to_bytes();
    let card: Value = serde_json::from_slice(&card_body).unwrap();
    assert_eq!(card["name"], "dok3search");
    assert_eq!(card["url"], "/a2a");

    let llms_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/llms.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(llms_resp.status(), StatusCode::OK);
    let llms_text = String::from_utf8(
        llms_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(llms_text.contains("POST /mcp"));
    assert!(llms_text.contains("POST /a2a"));

    let send_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tasks/send",
        "params": {
            "id": "task-1",
            "message": {
                "role": "user",
                "parts": [{ "type": "text", "text": "borrow checker" }]
            }
        }
    });
    let send_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/a2a")
                .header("content-type", "application/json")
                .body(Body::from(send_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(send_resp.status(), StatusCode::OK);
    let send_bytes = send_resp.into_body().collect().await.unwrap().to_bytes();
    let send_json: Value = serde_json::from_slice(&send_bytes).unwrap();
    assert_eq!(send_json["result"]["status"]["state"], "completed");
    let hits = send_json["result"]["artifacts"][0]["parts"][0]["data"]["hits"]
        .as_array()
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["document_id"], "pub-1");

    let get_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tasks/get",
        "params": { "id": "task-1" }
    });
    let get_resp = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/a2a")
                .header("content-type", "application/json")
                .body(Body::from(get_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let get_bytes = get_resp.into_body().collect().await.unwrap().to_bytes();
    let get_json: Value = serde_json::from_slice(&get_bytes).unwrap();
    assert_eq!(get_json["result"]["id"], "task-1");
}

#[test]
fn acp_adapter_delegates_search_doc_and_section_with_acl() {
    let adapter = AcpAdapter::new(search_service());
    let anon = Principal::anonymous_public();

    let res = adapter
        .handle(
            &anon,
            AcpRequest::Search {
                query: "borrow".to_string(),
                limit: 5,
            },
        )
        .unwrap();
    let AcpResponse::Search(search_res) = res else {
        panic!("expected search response");
    };
    assert_eq!(search_res.total_hits, 1);
    assert_eq!(search_res.hits[0].document_id.as_str(), "pub-1");

    assert!(
        adapter
            .handle(
                &anon,
                AcpRequest::GetDocument {
                    document_id: "priv-1".to_string(),
                    toc_only: false,
                    max_chars: None,
                }
            )
            .is_err()
    );
    let sec = adapter
        .handle(
            &anon,
            AcpRequest::GetSection {
                document_id: "pub-1".to_string(),
                section_id: "s1".to_string(),
            },
        )
        .unwrap();
    assert!(matches!(sec, AcpResponse::Section(_)));
}

#[tokio::test]
async fn a2a_with_auth_enforces_bearer_while_discovery_stays_public() {
    let search = search_service();
    let mcp_server = Arc::new(McpServer::new(search, Principal::anonymous_public()));
    let mcp_router = build_mcp_router(Arc::clone(&mcp_server));
    let resolver: PrincipalResolver =
        Arc::new(
            |headers| match headers.get("authorization").and_then(|v| v.to_str().ok()) {
                Some("Bearer valid-token") => Ok(Principal::anonymous_public()),
                Some("Bearer forbidden-token") => Err(Dok3Error::Forbidden("denied".to_string())),
                _ => Err(Dok3Error::InvalidInput("missing bearer".to_string())),
            },
        );
    let app = build_agent_router_with_auth(mcp_server, 2, "in-memory-fake", mcp_router, resolver);

    let card_resp = app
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
    assert_eq!(card_resp.status(), StatusCode::OK);

    let llms_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/llms.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(llms_resp.status(), StatusCode::OK);

    let send_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tasks/send",
        "params": {
            "id": "task-auth-1",
            "message": {
                "role": "user",
                "parts": [{ "type": "text", "text": "borrow checker" }]
            }
        }
    });

    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/a2a")
                .header("content-type", "application/json")
                .body(Body::from(send_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        unauth
            .headers()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok()),
        Some("Bearer")
    );

    let forbidden = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/a2a")
                .header("content-type", "application/json")
                .header("authorization", "Bearer forbidden-token")
                .body(Body::from(send_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    let authed = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/a2a")
                .header("content-type", "application/json")
                .header("authorization", "Bearer valid-token")
                .body(Body::from(send_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(authed.status(), StatusCode::OK);

    let acp_req = json!({ "action": "search", "query": "borrow", "limit": 5 });
    let acp_unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/acp")
                .header("content-type", "application/json")
                .body(Body::from(acp_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(acp_unauth.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        acp_unauth
            .headers()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok()),
        Some("Bearer")
    );

    let acp_forbidden = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/acp")
                .header("content-type", "application/json")
                .header("authorization", "Bearer forbidden-token")
                .body(Body::from(acp_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(acp_forbidden.status(), StatusCode::FORBIDDEN);

    let acp_authed = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/acp")
                .header("content-type", "application/json")
                .header("authorization", "Bearer valid-token")
                .body(Body::from(acp_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(acp_authed.status(), StatusCode::OK);
}

#[test]
fn a2a_tasks_are_isolated_per_principal_subject() {
    use dok3_agent::A2aServer;
    let a2a = A2aServer::new(search_service());
    let user_a = Principal {
        subject: "user-a".to_string(),
        allowed_scopes: vec![AclScope::Public],
        is_admin: false,
    };
    let user_b = Principal {
        subject: "user-b".to_string(),
        allowed_scopes: vec![AclScope::Public],
        is_admin: false,
    };

    let send_a = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tasks/send",
        "params": {
            "id": "task-shared",
            "message": { "role": "user", "parts": [{ "type": "text", "text": "borrow" }] }
        }
    });
    let resp_a = a2a.handle_json(&send_a.to_string(), &user_a);
    assert_eq!(resp_a["result"]["status"]["state"], "completed");

    let get_b = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tasks/get",
        "params": { "id": "task-shared" }
    });
    let resp_get_b = a2a.handle_json(&get_b.to_string(), &user_b);
    assert_eq!(resp_get_b["error"]["code"], -32001);

    let send_b = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tasks/send",
        "params": {
            "id": "task-shared",
            "message": { "role": "user", "parts": [{ "type": "text", "text": "checker" }] }
        }
    });
    let _ = a2a.handle_json(&send_b.to_string(), &user_b);

    let resp_get_a = a2a.handle_json(&get_b.to_string(), &user_a);
    assert_eq!(
        resp_get_a["result"]["artifacts"][0]["parts"][0]["data"]["query"],
        "borrow"
    );
}
