use std::fs;
use std::path::PathBuf;

use dok3_domain::{
    AclScope, Document, DocumentId, DocumentSection, GenerationId, Principal, RevisionId,
    SearchFilters, SearchPort, SearchRequest, SectionId, Sequence, SourceId,
};
use dok3_index::TantivyIndex;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("dok3-index-{name}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[allow(clippy::too_many_arguments)]
fn sample_doc(
    id: &str,
    title: &str,
    summary: &str,
    body: &str,
    category: &str,
    language: &str,
    source_id: &str,
    tag: &str,
    acl_scope: AclScope,
) -> Document {
    Document {
        id: DocumentId::new(id),
        revision_id: RevisionId::new(format!("sha256:{id}")),
        source_id: SourceId::new(source_id),
        source: source_id.to_string(),
        title: title.to_string(),
        summary: summary.to_string(),
        category: category.to_string(),
        topic: None,
        tag: tag.to_string(),
        tags: vec![tag.to_string(), language.to_string()],
        keywords: vec![tag.to_string()],
        language: language.to_string(),
        version: "v1".to_string(),
        date: Some("2026-11-22".to_string()),
        source_uri: format!("kb://{source_id}/{id}"),
        sample_path: None,
        acl_scope,
        content_hash: format!("hash-{id}"),
        body: body.to_string(),
        markdown: None,
        sections: vec![DocumentSection {
            section_id: SectionId::new("sec-1"),
            heading: title.to_string(),
            anchor: "sec-1".to_string(),
            order: 1,
            line_start: 1,
            line_end: 5,
            body: body.to_string(),
        }],
    }
}

fn search(index: &TantivyIndex, principal: &Principal, query: &str) -> dok3_domain::SearchResponse {
    index
        .search(
            principal,
            &SearchRequest {
                query: query.to_string(),
                ..SearchRequest::default()
            },
        )
        .unwrap()
}

#[test]
fn upsert_commit_reload_and_search_korean_english_and_code() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("gen-1")).unwrap();
    let public = Principal::anonymous_public();

    let doc_kr = sample_doc(
        "doc-kr",
        "인덱스 세대전환 절차",
        "안전한 교체를 설명합니다.",
        "Blue-Green 세대전환 중에는 기존 리더를 유지합니다.",
        "manual",
        "ko",
        "ops-manual",
        "색인",
        AclScope::Public,
    );
    let doc_rust = sample_doc(
        "doc-rust",
        "Tokio 비동기 작업",
        "async runtime guide",
        "Use tokio::spawn for concurrent tasks and handle ORA-00904 errors safely.",
        "code",
        "Rust",
        "rust-docs",
        "Async",
        AclScope::Public,
    );

    index.upsert_document(&doc_kr).unwrap();
    index.upsert_document(&doc_rust).unwrap();

    // Before commit_and_reload, newly added documents are not yet searchable.
    assert_eq!(index.doc_count(), 0);
    assert_eq!(search(&index, &public, "tokio::spawn").total_hits, 0);

    let snap = index.commit_and_reload(Some(Sequence::new(2))).unwrap();
    assert_eq!(snap.epoch, 2);
    assert_eq!(snap.applied_change_sequence, Sequence::new(2));
    assert_eq!(index.doc_count(), 2);

    // Korean substring via body_ngram ("세대" inside "세대전환").
    let kr_res = search(&index, &public, "세대");
    assert_eq!(kr_res.total_hits, 1, "kr_res={:?}", kr_res.hits);
    assert_eq!(kr_res.hits[0].document_id, DocumentId::new("doc-kr"));
    assert!(!kr_res.hits[0].snippet.is_empty());

    // Code identifier and error code.
    let rust_res = search(&index, &public, "tokio::spawn");
    assert_eq!(rust_res.total_hits, 1, "rust_res={:?}", rust_res.hits);
    assert_eq!(rust_res.hits[0].document_id, DocumentId::new("doc-rust"));

    let err_res = search(&index, &public, "ORA-00904");
    assert_eq!(err_res.total_hits, 1, "err_res={:?}", err_res.hits);
    assert_eq!(err_res.hits[0].document_id, DocumentId::new("doc-rust"));

    assert_eq!(search(&index, &public, "nonexistent query").total_hits, 0);

    // Idempotent upsert must replace rather than duplicate.
    let updated_kr = sample_doc(
        "doc-kr",
        "인덱스 세대전환 절차 v2",
        "안전한 교체를 설명합니다.",
        "Blue-Green 세대전환 v2 검증 단계.",
        "manual",
        "ko",
        "ops-manual",
        "색인",
        AclScope::Public,
    );
    index.upsert_document(&updated_kr).unwrap();
    let snap2 = index.commit_and_reload(Some(Sequence::new(3))).unwrap();
    assert_eq!(snap2.epoch, 3);
    assert_eq!(index.doc_count(), 2);
    let kr_v2 = search(&index, &public, "v2");
    assert_eq!(kr_v2.total_hits, 1);
    assert_eq!(kr_v2.hits[0].title, "인덱스 세대전환 절차 v2");
}

#[test]
fn delete_removes_document_after_commit_and_reload() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("gen-del")).unwrap();
    let public = Principal::anonymous_public();

    index
        .upsert_document(&sample_doc(
            "d1",
            "삭제 대상 문서",
            "요약",
            "uniquedelterm 본문",
            "guide",
            "ko",
            "src",
            "Guide",
            AclScope::Public,
        ))
        .unwrap();
    index.commit_and_reload(None).unwrap();
    assert_eq!(index.doc_count(), 1);
    assert_eq!(search(&index, &public, "uniquedelterm").total_hits, 1);

    index.delete_document(&DocumentId::new("d1")).unwrap();
    let del_snap = index.commit_and_reload(None).unwrap();
    assert_eq!(del_snap.applied_change_sequence, Sequence::new(0));
    assert_eq!(index.doc_count(), 0);
    assert_eq!(search(&index, &public, "uniquedelterm").total_hits, 0);

    // Explicit monotonic sequences never regress even on None or lower-sequence commits.
    let s10 = index.commit_and_reload(Some(Sequence::new(10))).unwrap();
    assert_eq!(s10.applied_change_sequence, Sequence::new(10));
    let s_none = index.commit_and_reload(None).unwrap();
    assert_eq!(s_none.applied_change_sequence, Sequence::new(10));
    let s_lower = index.commit_and_reload(Some(Sequence::new(3))).unwrap();
    assert_eq!(s_lower.applied_change_sequence, Sequence::new(10));

    // Public reload() uses the same publication barrier: epoch advances monotonically and sequence holds.
    let s_reloaded = index.reload().unwrap();
    assert!(s_reloaded.epoch > s_lower.epoch);
    assert_eq!(s_reloaded.applied_change_sequence, Sequence::new(10));
    assert_eq!(index.snapshot(), s_reloaded);
}

#[test]
fn acl_enforced_before_hits_and_category_counts() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("gen-acl")).unwrap();
    let ops_scope = AclScope::internal("ops");

    index
        .upsert_document(&sample_doc(
            "pub-1",
            "공개 색인 가이드",
            "공개 요약",
            "sharedaclterm 공개 문서",
            "guide",
            "ko",
            "public-docs",
            "PublicTag",
            AclScope::Public,
        ))
        .unwrap();
    index
        .upsert_document(&sample_doc(
            "int-1",
            "내부 장애 복구",
            "내부 요약",
            "sharedaclterm 비밀 절차",
            "policy",
            "ko",
            "ops-docs",
            "SecretTag",
            ops_scope.clone(),
        ))
        .unwrap();
    index.commit_and_reload(None).unwrap();

    // Anonymous caller sees only public docs when requested_scope is None,
    // and gets 0 hits (never escalates) if requesting an unauthorized scope.
    let public = Principal::anonymous_public();
    let public_res = index
        .search(
            &public,
            &SearchRequest {
                query: "sharedaclterm".to_string(),
                requested_scope: None,
                ..SearchRequest::default()
            },
        )
        .unwrap();
    assert_eq!(public_res.total_hits, 1);
    assert_eq!(public_res.total_unfiltered_hits, 1);
    assert_eq!(public_res.hits[0].document_id, DocumentId::new("pub-1"));
    let public_policy_count = public_res
        .category_counts
        .iter()
        .find(|c| c.id == "policy")
        .map_or(0, |c| c.count);
    assert_eq!(public_policy_count, 0);

    let escalated_req = SearchRequest {
        query: "sharedaclterm".to_string(),
        requested_scope: Some(ops_scope.clone()),
        ..SearchRequest::default()
    };
    let escalated_res = index.search(&public, &escalated_req).unwrap();
    assert_eq!(escalated_res.total_hits, 0);
    assert_eq!(escalated_res.total_unfiltered_hits, 0);
    assert!(escalated_res.hits.is_empty());
    let escalated_policy_count = escalated_res
        .category_counts
        .iter()
        .find(|c| c.id == "policy")
        .map_or(0, |c| c.count);
    assert_eq!(escalated_policy_count, 0);

    // Authorized ops principal with no requested_scope sees both public and internal:ops.
    let ops_principal = Principal {
        subject: "ops-user".to_string(),
        allowed_scopes: vec![AclScope::Public, ops_scope.clone()],
        is_admin: false,
    };
    let ops_all_req = SearchRequest {
        query: "sharedaclterm".to_string(),
        ..SearchRequest::default()
    };
    let ops_res = index.search(&ops_principal, &ops_all_req).unwrap();
    assert_eq!(ops_res.total_hits, 2);
    assert_eq!(ops_res.total_unfiltered_hits, 2);
    let ops_policy = ops_res
        .category_counts
        .iter()
        .find(|c| c.id == "policy")
        .map_or(0, |c| c.count);
    assert_eq!(ops_policy, 1);

    // Narrowing to internal:ops via requested_scope returns only int-1.
    let ops_narrow_res = index.search(&ops_principal, &escalated_req).unwrap();
    assert_eq!(ops_narrow_res.total_hits, 1);
    assert_eq!(ops_narrow_res.hits[0].document_id, DocumentId::new("int-1"));
    assert_eq!(
        ops_narrow_res
            .category_counts
            .iter()
            .find(|c| c.id == "policy")
            .map_or(0, |c| c.count),
        1
    );
}

#[test]
fn disk_index_persists_across_reopen_and_filters_paginate() {
    let dir = TempDir::new("persist");
    let public = Principal::anonymous_public();

    {
        let index = TantivyIndex::open_or_create(&dir.path, GenerationId::new("gen-disk")).unwrap();
        for i in 1..=3 {
            index
                .upsert_document(&sample_doc(
                    &format!("g-{i}"),
                    &format!("Rust 가이드 {i}"),
                    "가이드 요약",
                    &format!("paginationterm rust guide body {i}"),
                    "guide",
                    "Rust",
                    "rust-book",
                    "Ownership",
                    AclScope::Public,
                ))
                .unwrap();
        }
        index
            .upsert_document(&sample_doc(
                "m-1",
                "운영 매뉴얼 1",
                "운영 요약",
                "paginationterm manual body",
                "manual",
                "ko",
                "ops-book",
                "Ops",
                AclScope::Public,
            ))
            .unwrap();
        index.commit_and_reload(Some(Sequence::new(4))).unwrap();
    }

    let reopened =
        TantivyIndex::open_or_create(&dir.path, GenerationId::new("gen-disk-reopen")).unwrap();
    assert_eq!(reopened.doc_count(), 4);

    let req = SearchRequest {
        query: "paginationterm".to_string(),
        filters: SearchFilters {
            category: Some("guide".to_string()),
            language: Some("rust".to_string()),
            source_id: Some(SourceId::new("rust-book")),
            tags: vec!["ownership".to_string()],
            ..SearchFilters::default()
        },
        page: 2,
        limit: 2,
        include_snippets: true,
        requested_scope: None,
        ..SearchRequest::default()
    };
    let res = reopened.search(&public, &req).unwrap();
    assert_eq!(res.total_hits, 3);
    assert_eq!(res.total_unfiltered_hits, 3);
    assert_eq!(res.total_pages, 2);
    assert_eq!(res.page, 2);
    assert_eq!(res.hits.len(), 1);
    assert!(
        res.category_counts
            .iter()
            .any(|c| c.id == "guide" && c.count == 3)
    );

    // Unfiltered except category=guide preserves manual count too.
    let cat_req = SearchRequest {
        query: "paginationterm".to_string(),
        filters: SearchFilters {
            category: Some("guide".to_string()),
            ..SearchFilters::default()
        },
        ..SearchRequest::default()
    };
    let cat_res = reopened.search(&public, &cat_req).unwrap();
    assert_eq!(cat_res.total_unfiltered_hits, 4);
    assert_eq!(cat_res.total_hits, 3);
    assert!(
        cat_res
            .category_counts
            .iter()
            .any(|c| c.id == "manual" && c.count == 1)
    );
}

#[test]
fn empty_query_and_include_snippets_false() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("gen-empty")).unwrap();
    let public = Principal::anonymous_public();

    index
        .upsert_document(&sample_doc(
            "e1",
            "빈 질의 테스트",
            "요약",
            "본문 텍스트",
            "guide",
            "ko",
            "src",
            "Test",
            AclScope::Public,
        ))
        .unwrap();
    index.commit_and_reload(None).unwrap();

    let res = index
        .search(
            &public,
            &SearchRequest {
                query: "   ".to_string(),
                include_snippets: false,
                ..SearchRequest::default()
            },
        )
        .unwrap();
    assert_eq!(res.total_hits, 1);
    assert_eq!(res.hits[0].snippet, "");
}

#[test]
fn fast_snippet_extracts_window_around_late_match_in_long_body() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("gen-fast-snippet")).unwrap();
    let public = Principal::anonymous_public();
    let long_prefix = "fillerword ".repeat(300);
    let body = format!("{long_prefix} Here react hooks and 상태관리 details appear.");

    index
        .upsert_document(&sample_doc(
            "long-1",
            "React Guide",
            "React summary",
            &body,
            "guide",
            "en",
            "src",
            "React",
            AclScope::Public,
        ))
        .unwrap();
    index.commit_and_reload(None).unwrap();

    let res = search(&index, &public, "react");
    assert_eq!(res.total_hits, 1);
    assert!(
        res.hits[0].snippet.contains("react"),
        "expected snippet around 'react', got: {}",
        res.hits[0].snippet
    );
    assert!(res.hits[0].snippet.chars().count() <= 280);
}

#[test]
fn analyzer_matches_compound_terms_without_exposing_internal_documents() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("gen-analysis")).unwrap();
    let ops = AclScope::internal("ops");
    for (id, category, scope) in [
        ("visible", "code", AclScope::Public),
        ("restricted", "policy", ops.clone()),
    ] {
        index
            .upsert_document(&sample_doc(
                id,
                "rotateAccessToken writeX",
                "SessionStateMachine LoadX",
                "storage_layer::PersistSnapshot ORA-00904 세대전환절차",
                category,
                "ko",
                "src",
                id,
                scope,
            ))
            .unwrap();
    }
    index.commit_and_reload(None).unwrap();
    let public = Principal::anonymous_public();
    for query in [
        "write x",
        "rotate access token",
        "session state machine",
        "load x",
        "storage layer",
        "storage::snapshot",
        "ORA-00904",
        "ORA 00904",
        "전환절차",
    ] {
        let result = search(&index, &public, query);
        assert_eq!(result.total_hits, 1, "{query}");
        assert_eq!(result.total_unfiltered_hits, 1, "{query}");
        assert_eq!(result.hits[0].document_id.as_str(), "visible", "{query}");
        assert!(
            result
                .category_counts
                .iter()
                .any(|c| c.id == "policy" && c.count == 0)
        );
        assert!(
            !result
                .related_searches
                .iter()
                .any(|tag| tag == "restricted")
        );
    }
    let operator = Principal {
        subject: "operator".into(),
        allowed_scopes: vec![ops],
        is_admin: false,
    };
    let result = search(&index, &operator, "storage::snapshot");
    assert_eq!(result.total_hits, 1);
    assert_eq!(result.hits[0].document_id.as_str(), "restricted");
    assert_eq!(search(&index, &public, "storage unrelated").total_hits, 0);
    assert_eq!(search(&index, &public, "::").total_hits, 0);
}

#[test]
fn korean_stems_and_compound_components_respect_acl() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("ko")).unwrap();
    let ops = AclScope::internal("ops");
    for (id, scope) in [("visible", AclScope::Public), ("restricted", ops.clone())] {
        let doc = sample_doc(
            id,
            "Reference",
            "",
            "은행에서 여신심사기준은 확인합니다. 폐쇄망 배포 절차를 따릅니다.",
            "manual",
            "ko",
            "ops-manual",
            "fixture",
            scope,
        );
        index.upsert_document(&doc).unwrap();
    }
    index.commit_and_reload(None).unwrap();

    let public = Principal::anonymous_public();
    let operator = Principal {
        subject: "operator".into(),
        allowed_scopes: vec![ops.clone()],
        is_admin: false,
    };
    // The differing particles and joined query require text postings, even
    // though some individual words could also match through the n-gram field.
    for query in [
        "은행",
        "은행은",
        "여신 심사 기준",
        "여신 심사 기준을",
        "폐쇄망배포",
    ] {
        for (principal, expected) in [(&public, "visible"), (&operator, "restricted")] {
            let response = search(&index, principal, query);
            assert_eq!(response.total_hits, 1, "{query}");
            assert_eq!(response.total_unfiltered_hits, 1, "{query}");
            assert_eq!(
                response.hits[0].document_id,
                DocumentId::new(expected),
                "{query}"
            );
        }
        let denied = index
            .search(
                &public,
                &SearchRequest {
                    query: query.into(),
                    requested_scope: Some(ops.clone()),
                    ..SearchRequest::default()
                },
            )
            .unwrap();
        assert_eq!(denied.total_unfiltered_hits, 0, "{query}");
        assert!(denied.hits.is_empty(), "{query}");
    }
}

#[test]
fn unspaced_korean_compound_queries_find_spaced_titles_with_acl() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("compound")).unwrap();
    let docs = [
        (
            "review-public",
            "dok3search 설계 검토 및 보완 결과 (2026-11-20)",
            AclScope::Public,
        ),
        (
            "rollback-public",
            "인덱스 세대 전환과 롤백",
            AclScope::Public,
        ),
        (
            "review-internal",
            "dok3search 설계 검토 및 보완 결과 (2026-11-20)",
            AclScope::internal("ops"),
        ),
    ];
    for (id, title, scope) in docs {
        index
            .upsert_document(&sample_doc(
                id, title, "", "", "manual", "ko", "design", "design", scope,
            ))
            .unwrap();
    }
    index.commit_and_reload(None).unwrap();
    let public = Principal::anonymous_public();
    for query in [
        "설계검토및보완결과",
        "설계검토보완결과",
        "설계검토및보완결과를",
    ] {
        let result = search(&index, &public, query);
        assert_eq!(result.total_hits, 1, "{query}");
        assert_eq!(
            result.hits[0].document_id.as_str(),
            "review-public",
            "{query}"
        );
    }
    let result = search(&index, &public, "인덱스세대전환과롤백");
    assert_eq!(result.total_hits, 1);
    assert_eq!(result.hits[0].document_id.as_str(), "rollback-public");
}

#[test]
fn matched_section_id_skips_empty_h1_and_selects_matching_subsection() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("gen-sec")).unwrap();
    let public = Principal::anonymous_public();

    let mut doc = sample_doc(
        "std-vec",
        "Module std::vec",
        "Contiguous growable array type",
        "Overview\n\n### struct std::vec::Vec\n\nA contiguous growable array type.\n\n### fn std::vec::Vec::push\n\nAppends an element to the back of a collection.",
        "code",
        "en",
        "local-markdown",
        "rust",
        AclScope::Public,
    );
    doc.topic = Some("rust".to_string());
    doc.sections = vec![
        DocumentSection {
            section_id: SectionId::new("module-stdvec"),
            heading: "Module std::vec".to_string(),
            anchor: "module-stdvec".to_string(),
            order: 1,
            line_start: 1,
            line_end: 1,
            body: String::new(),
        },
        DocumentSection {
            section_id: SectionId::new("overview"),
            heading: "Overview".to_string(),
            anchor: "overview".to_string(),
            order: 2,
            line_start: 3,
            line_end: 5,
            body: "Contiguous growable array module.".to_string(),
        },
        DocumentSection {
            section_id: SectionId::new("fn-stdvecvecpush"),
            heading: "fn std::vec::Vec::push".to_string(),
            anchor: "fn-stdvecvecpush".to_string(),
            order: 3,
            line_start: 7,
            line_end: 10,
            body: "Appends an element to the back of a collection.".to_string(),
        },
    ];

    index.upsert_document(&doc).unwrap();
    index.commit_and_reload(None).unwrap();

    let hit_push = search(&index, &public, "Appends element");
    assert_eq!(hit_push.total_hits, 1);
    assert_eq!(
        hit_push.hits[0]
            .matched_section_id
            .as_ref()
            .map(SectionId::as_str),
        Some("fn-stdvecvecpush")
    );
    assert_eq!(hit_push.hits[0].topic.as_deref(), Some("rust"));

    let hit_empty_q = search(&index, &public, "   ");
    assert_eq!(
        hit_empty_q.hits[0]
            .matched_section_id
            .as_ref()
            .map(SectionId::as_str),
        Some("overview")
    );
}

#[test]
fn symbol_and_path_boosting_and_inline_operators() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("gen-sym")).unwrap();
    let def_doc = Document {
        id: DocumentId::new("def-doc"),
        revision_id: RevisionId::new("rev-1"),
        source_id: SourceId::new("s1"),
        source: "kordoc".into(),
        title: "kordoc — src/utils.ts".into(),
        summary: "utils".into(),
        category: "code".into(),
        topic: None,
        tag: "typescript".into(),
        tags: vec!["kordoc".into(), "typescript".into()],
        keywords: vec!["toArrayBuffer".into()],
        language: "en".into(),
        version: "4.18.8".into(),
        date: None,
        source_uri: "file:///samples/kordoc/src/utils.ts".into(),
        sample_path: Some("samples/kordoc/src/utils.ts".into()),
        acl_scope: AclScope::Public,
        content_hash: "h1".into(),
        body: "export function toArrayBuffer(buf: Buffer) {\n  return buf.buffer\n}".into(),
        markdown: None,
        sections: vec![DocumentSection {
            section_id: SectionId::new("function-toarraybuffer"),
            heading: "function toArrayBuffer".into(),
            anchor: "function-toarraybuffer".into(),
            order: 1,
            line_start: 9,
            line_end: 11,
            body: "export function toArrayBuffer(buf: Buffer) {\n  return buf.buffer\n}".into(),
        }],
    };
    let caller_doc = Document {
        id: DocumentId::new("caller-doc"),
        revision_id: RevisionId::new("rev-2"),
        source_id: SourceId::new("s1"),
        source: "other".into(),
        title: "caller.ts".into(),
        summary: "calls helpers".into(),
        category: "code".into(),
        topic: None,
        tag: "typescript".into(),
        tags: vec!["typescript".into()],
        keywords: vec![],
        language: "en".into(),
        version: "1.0".into(),
        date: None,
        source_uri: "file:///samples/other/caller.ts".into(),
        sample_path: Some("samples/other/caller.ts".into()),
        acl_scope: AclScope::Public,
        content_hash: "h2".into(),
        body: "toArrayBuffer(a); toArrayBuffer(b); toArrayBuffer(c);".into(),
        markdown: None,
        sections: vec![DocumentSection {
            section_id: SectionId::new("body"),
            heading: "caller.ts".into(),
            anchor: "body".into(),
            order: 1,
            line_start: 1,
            line_end: 1,
            body: "toArrayBuffer(a); toArrayBuffer(b); toArrayBuffer(c);".into(),
        }],
    };
    index.upsert_document(&def_doc).unwrap();
    index.upsert_document(&caller_doc).unwrap();
    index.commit_and_reload(None).unwrap();

    let public = Principal::anonymous_public();
    let res = search(&index, &public, "toArrayBuffer");
    assert_eq!(res.hits[0].document_id.as_str(), "def-doc");
    assert_eq!(
        res.hits[0].matched_section_heading.as_deref(),
        Some("function toArrayBuffer")
    );
    assert_eq!(res.hits[0].matched_line_start, Some(9));
    assert!(res.hits[0].snippet.contains('\n'));

    let op_path = search(&index, &public, "path:kordoc ext:ts");
    assert_eq!(op_path.total_hits, 1);
    assert_eq!(op_path.hits[0].document_id.as_str(), "def-doc");

    let op_sym = search(&index, &public, "sym:toArrayBuffer");
    assert_eq!(op_sym.total_hits, 1);
    assert_eq!(op_sym.hits[0].document_id.as_str(), "def-doc");
}

#[test]
fn supports_chosung_synonym_fuzzy_hybrid_topic_date_and_sort() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("gen-v4-features")).unwrap();
    let doc_rust = Document {
        id: DocumentId::new("guide-rust-1"),
        revision_id: RevisionId::new("rev-r1"),
        source_id: SourceId::new("s1"),
        source: "Rust Book".into(),
        title: "러스트 소유권과 폐쇄망 빌드".into(),
        summary: "ownership and offline build".into(),
        category: "guide".into(),
        topic: Some("rust".into()),
        tag: "rust".into(),
        tags: vec!["rust".into(), "ownership".into()],
        keywords: vec![],
        language: "ko".into(),
        version: "1.0".into(),
        date: Some("2026-11-20".into()),
        source_uri: "file:///guide/rust.md".into(),
        sample_path: None,
        acl_scope: AclScope::Public,
        content_hash: "hr1".into(),
        body: "러스트 소유권 모델과 tantivy 색인 구조 설명".into(),
        markdown: None,
        sections: vec![],
    };
    let doc_go = Document {
        id: DocumentId::new("guide-go-1"),
        revision_id: RevisionId::new("rev-g1"),
        source_id: SourceId::new("s1"),
        source: "Go Ref".into(),
        title: "고랭 동시성 패턴".into(),
        summary: "goroutine channels".into(),
        category: "guide".into(),
        topic: Some("go".into()),
        tag: "go".into(),
        tags: vec!["go".into()],
        keywords: vec![],
        language: "ko".into(),
        version: "1.0".into(),
        date: Some("2026-11-24".into()),
        source_uri: "file:///guide/go.md".into(),
        sample_path: None,
        acl_scope: AclScope::Public,
        content_hash: "hg1".into(),
        body: "고랭 채널과 context 취소 처리".into(),
        markdown: None,
        sections: vec![],
    };
    index.upsert_document(&doc_rust).unwrap();
    index.upsert_document(&doc_go).unwrap();
    index.commit_and_reload(None).unwrap();

    let public = Principal::anonymous_public();

    // 1. Chosung query
    let chosung_res = search(&index, &public, "ㄹㅅㅌ");
    assert_eq!(chosung_res.total_hits, 1);
    assert_eq!(chosung_res.hits[0].document_id.as_str(), "guide-rust-1");

    // 2. Synonym expansion (에어갭 -> 폐쇄망)
    let syn_res = search(&index, &public, "에어갭");
    assert_eq!(syn_res.total_hits, 1);
    assert_eq!(syn_res.hits[0].document_id.as_str(), "guide-rust-1");

    // 3. Fuzzy typo tolerance (tantity -> tantivy)
    let fuzzy_res = search(&index, &public, "tantity");
    assert_eq!(fuzzy_res.total_hits, 1);
    assert_eq!(fuzzy_res.hits[0].document_id.as_str(), "guide-rust-1");

    // 4. Hybrid RRF mode
    let hybrid_res = index
        .search(
            &public,
            &SearchRequest {
                query: "에어갭".into(),
                search_mode: dok3_domain::SearchMode::Hybrid,
                ..SearchRequest::default()
            },
        )
        .unwrap();
    assert!(
        hybrid_res
            .hits
            .iter()
            .any(|h| h.document_id.as_str() == "guide-rust-1")
    );

    // 5. Server topic filter + topic_counts
    let topic_res = index
        .search(
            &public,
            &SearchRequest {
                filters: SearchFilters {
                    category: Some("guide".into()),
                    topic: Some("rust".into()),
                    ..SearchFilters::default()
                },
                ..SearchRequest::default()
            },
        )
        .unwrap();
    assert_eq!(topic_res.total_hits, 1);
    assert_eq!(topic_res.hits[0].document_id.as_str(), "guide-rust-1");
    assert!(
        topic_res
            .topic_counts
            .iter()
            .any(|t| t.id == "rust" && t.count == 1)
    );
    assert!(
        topic_res
            .topic_counts
            .iter()
            .any(|t| t.id == "go" && t.count == 1)
    );

    // 6. Date range + DateDesc sort
    let date_res = index
        .search(
            &public,
            &SearchRequest {
                filters: SearchFilters {
                    category: Some("guide".into()),
                    date_from: Some("2026-11-22".into()),
                    ..SearchFilters::default()
                },
                sort: dok3_domain::SearchSort::DateDesc,
                ..SearchRequest::default()
            },
        )
        .unwrap();
    assert_eq!(date_res.total_hits, 1);
    assert_eq!(date_res.hits[0].document_id.as_str(), "guide-go-1");
}

/// Builds a code document whose section heading carries `symbol`, at `path`.
fn code_doc(id: &str, symbol: &str, path: &str, source_id: &str) -> Document {
    Document {
        id: DocumentId::new(id),
        revision_id: RevisionId::new(format!("sha256:{id}")),
        source_id: SourceId::new(source_id),
        source: source_id.to_string(),
        title: path.rsplit('/').next().unwrap_or(path).to_string(),
        summary: String::new(),
        category: "code".to_string(),
        topic: None,
        tag: "java".to_string(),
        tags: vec!["java".to_string()],
        keywords: vec![],
        language: "en".to_string(),
        version: "v1".to_string(),
        date: None,
        source_uri: format!("file:///{path}"),
        sample_path: Some(path.to_string()),
        acl_scope: AclScope::Public,
        content_hash: format!("hash-{id}"),
        body: format!("class {symbol} {{ /* body of {symbol} */ }}"),
        markdown: None,
        sections: vec![DocumentSection {
            section_id: SectionId::new("body"),
            heading: symbol.to_string(),
            anchor: "body".to_string(),
            order: 1,
            line_start: 1,
            line_end: 3,
            body: format!("class {symbol} {{}}"),
        }],
    }
}

#[test]
fn ident_mode_matches_whole_identifier_only() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("gen-ident")).unwrap();
    let public = Principal::anonymous_public();
    index
        .upsert_document(&code_doc("exact", "verifyUser", "pt/A.java", "pt"))
        .unwrap();
    index
        .upsert_document(&code_doc("prefix", "preVerifyUser", "pt/B.java", "pt"))
        .unwrap();
    index
        .upsert_document(&code_doc("suffix", "verifyUserBackup", "pt/C.java", "pt"))
        .unwrap();
    for (id, body) in [
        ("body-exact", "var _CONST_DP_LIMIT = 100;"),
        ("body-suffix", "var _CONST_DP_LIMIT_BACKUP = 200;"),
        ("body-prefix", "var X_CONST_DP_LIMIT = 300;"),
    ] {
        let mut document = code_doc(id, "UnrelatedHeading", &format!("pt/{id}.js"), "pt");
        document.body = body.into();
        index.upsert_document(&document).unwrap();
    }
    index.commit_and_reload(None).unwrap();

    let body_hits = index
        .search(
            &public,
            &SearchRequest {
                query: "_CONST_DP_LIMIT".into(),
                search_mode: dok3_domain::SearchMode::Ident,
                ..SearchRequest::default()
            },
        )
        .unwrap();
    assert_eq!(body_hits.total_hits, 1);
    assert_eq!(body_hits.hits[0].document_id.as_str(), "body-exact");

    let resp = index
        .search(
            &public,
            &SearchRequest {
                query: "verifyUser".to_string(),
                search_mode: dok3_domain::SearchMode::Ident,
                ..SearchRequest::default()
            },
        )
        .unwrap();

    let ids: Vec<&str> = resp.hits.iter().map(|h| h.document_id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["exact"],
        "ident mode must exclude prefix/suffix variants"
    );

    // General keyword search is unchanged and may return more matches.
    let kw = index
        .search(
            &public,
            &SearchRequest {
                query: "verifyUser".to_string(),
                ..SearchRequest::default()
            },
        )
        .unwrap();
    assert!(
        kw.total_hits >= 1,
        "keyword mode should still return matches"
    );
}

#[test]
fn lookup_files_returns_bodies_by_exact_path_and_reports_unmatched() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("gen-files")).unwrap();
    let public = Principal::anonymous_public();
    index
        .upsert_document(&code_doc("a", "Alpha", "pt/web/js/A.js", "pt"))
        .unwrap();
    index
        .upsert_document(&code_doc("b", "Beta", "pt/web/js/B.js", "pt"))
        .unwrap();
    index
        .upsert_document(&code_doc("c", "Gamma", "bt/web/js/A.js", "bt"))
        .unwrap();
    index.commit_and_reload(None).unwrap();

    // Same file name in two sources: source filter must pick only the requested one.
    let result = index
        .lookup_files(
            &public,
            &dok3_domain::FileBatchRequest {
                source_id: Some(SourceId::new("pt")),
                paths: vec![
                    "pt/web/js/A.js".to_string(),
                    "pt/web/js/missing.js".to_string(),
                ],
                include_body: true,
                ..Default::default()
            },
        )
        .unwrap();

    assert_eq!(result.files.len(), 1);
    let hit = &result.files[0];
    assert_eq!(hit.path, "pt/web/js/A.js");
    assert_eq!(hit.source_id.as_str(), "pt");
    assert_eq!(hit.name, "A.js");
    assert!(hit.body.contains("Alpha"), "body must be returned");
    assert_eq!(
        result.unmatched,
        vec!["pt/web/js/missing.js".to_string()],
        "missing path must be reported separately"
    );
}

#[test]
fn lookup_files_respects_acl_and_empty_request() {
    let index = TantivyIndex::create_in_ram(GenerationId::new("gen-files-acl")).unwrap();
    let public = Principal::anonymous_public();
    let mut restricted = code_doc("secret", "Secret", "pt/S.java", "pt");
    restricted.acl_scope = AclScope::internal("staff");
    index.upsert_document(&restricted).unwrap();
    index.commit_and_reload(None).unwrap();

    // Public principal cannot see Internal-scoped docs.
    let result = index
        .lookup_files(
            &public,
            &dok3_domain::FileBatchRequest {
                paths: vec!["pt/S.java".to_string()],
                include_body: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(result.files.is_empty(), "ACL-hidden docs must not leak");
    assert_eq!(result.unmatched, vec!["pt/S.java".to_string()]);

    // Empty selector set short-circuits to an empty result.
    let empty = index
        .lookup_files(&public, &dok3_domain::FileBatchRequest::default())
        .unwrap();
    assert!(empty.files.is_empty() && empty.unmatched.is_empty());
}
