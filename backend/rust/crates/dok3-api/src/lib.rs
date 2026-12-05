//! Axum HTTP router, security headers, API error mapping, and static SPA hosting.

pub mod auth;

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use dok3_core::Dok3Error;
use dok3_domain::{
    ClassificationPort, CreateSourceRequest, DocumentId, DocumentMutationPort, FileBatchRequest,
    FileBatchResult, IndexJobPort, Principal, SearchRequest, SearchResponse, SectionId,
    SectionReadRequest, SourceRegistryPort, TriggerIndexJobRequest, UpdateClassificationRequest,
    UpsertDocumentRequest,
};
use dok3_search::SearchService;
use serde::{Deserialize, Serialize};
use tower::ServiceExt;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
use tower_http::services::{ServeDir, ServeFile};

/// Re-exported so callers can compose extra routes without a direct `axum` dependency.
pub use auth::AuthConfig;
pub use axum::Router;

const CSP_POLICY: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; object-src 'none'; frame-ancestors 'none'";

const LATENCY_BUCKETS_NANOS: [u64; 11] = [
    5_000_000,
    10_000_000,
    25_000_000,
    50_000_000,
    100_000_000,
    250_000_000,
    500_000_000,
    1_000_000_000,
    2_500_000_000,
    5_000_000_000,
    10_000_000_000,
];

/// In-process HTTP observability rendered directly as Prometheus text.
struct HttpMetrics {
    requests_total: AtomicU64,
    errors_total: AtomicU64,
    latency_count: AtomicU64,
    latency_sum_nanos: AtomicU64,
    latency_buckets: [AtomicU64; LATENCY_BUCKETS_NANOS.len()],
}

impl HttpMetrics {
    fn new() -> Self {
        Self {
            requests_total: AtomicU64::new(0),
            errors_total: AtomicU64::new(0),
            latency_count: AtomicU64::new(0),
            latency_sum_nanos: AtomicU64::new(0),
            latency_buckets: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    fn observe(&self, error: bool, elapsed: std::time::Duration) {
        let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        self.requests_total.fetch_add(1, Ordering::Relaxed);
        if error {
            self.errors_total.fetch_add(1, Ordering::Relaxed);
        }
        self.latency_count.fetch_add(1, Ordering::Relaxed);
        self.latency_sum_nanos.fetch_add(nanos, Ordering::Relaxed);
        for (bucket, bound) in self.latency_buckets.iter().zip(LATENCY_BUCKETS_NANOS) {
            if nanos <= bound {
                bucket.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn render(&self) -> String {
        let mut text = String::new();
        let requests = self.requests_total.load(Ordering::Relaxed);
        let errors = self.errors_total.load(Ordering::Relaxed);
        let count = self.latency_count.load(Ordering::Relaxed);
        let sum_nanos = self.latency_sum_nanos.load(Ordering::Relaxed);

        text.push_str("# HELP dok3_http_requests_total Total HTTP requests.\n");
        text.push_str("# TYPE dok3_http_requests_total counter\n");
        text.push_str(&format!("dok3_http_requests_total {requests}\n"));
        text.push_str("# HELP dok3_http_errors_total Total HTTP errors.\n");
        text.push_str("# TYPE dok3_http_errors_total counter\n");
        text.push_str(&format!("dok3_http_errors_total {errors}\n"));
        text.push_str("# HELP dok3_http_request_duration_seconds HTTP request latency.\n");
        text.push_str("# TYPE dok3_http_request_duration_seconds histogram\n");
        text.push_str(&format!(
            "dok3_http_request_duration_seconds_count {count}\n"
        ));
        text.push_str(&format!(
            "dok3_http_request_duration_seconds_sum {}\n",
            sum_nanos as f64 / 1_000_000_000.0
        ));
        for (&bound, bucket) in LATENCY_BUCKETS_NANOS.iter().zip(&self.latency_buckets) {
            text.push_str(&format!(
                "dok3_http_request_duration_seconds_bucket{{le=\"{}\"}} {}\n",
                bound as f64 / 1_000_000_000.0,
                bucket.load(Ordering::Relaxed)
            ));
        }
        text.push_str(&format!(
            "dok3_http_request_duration_seconds_bucket{{le=\"+Inf\"}} {count}\n"
        ));
        text
    }
}

/// Shared application state injected into Axum route handlers.
#[derive(Clone)]
pub struct ApiState {
    pub search: Arc<SearchService>,
    pub default_principal: Principal,
    pub mode: String,
    pub index_jobs: Option<Arc<dyn IndexJobPort>>,
    pub classification: Option<Arc<dyn ClassificationPort>>,
    pub sources: Option<Arc<dyn SourceRegistryPort>>,
    pub document_mutations: Option<Arc<dyn DocumentMutationPort>>,
    pub auth: AuthConfig,
    metrics: Arc<HttpMetrics>,
}

impl ApiState {
    /// Creates an `ApiState` bound to the anonymous public principal (`in-memory-fake` mode).
    #[must_use]
    pub fn new(search: Arc<SearchService>) -> Self {
        Self {
            search,
            default_principal: Principal::anonymous_public(),
            mode: "in-memory-fake".to_string(),
            index_jobs: None,
            classification: None,
            sources: None,
            document_mutations: None,
            auth: AuthConfig::default(),
            metrics: Arc::new(HttpMetrics::new()),
        }
    }

    /// Overrides the caller principal (primarily for testing or future auth middleware).
    #[must_use]
    pub fn with_principal(mut self, principal: Principal) -> Self {
        self.default_principal = principal;
        self
    }

    /// Attaches a durable indexing job port for `/api/v1/index/jobs*` endpoints.
    #[must_use]
    pub fn with_index_jobs(mut self, index_jobs: Arc<dyn IndexJobPort>) -> Self {
        self.index_jobs = Some(index_jobs);
        self
    }

    /// Attaches a classification port for `/api/v1/documents/{id}/classification` endpoints.
    #[must_use]
    pub fn with_classification(mut self, classification: Arc<dyn ClassificationPort>) -> Self {
        self.classification = Some(classification);
        self
    }

    /// Attaches a source registry port for `/api/v1/sources*` endpoints.
    #[must_use]
    pub fn with_sources(mut self, sources: Arc<dyn SourceRegistryPort>) -> Self {
        self.sources = Some(sources);
        self
    }

    /// Attaches a real-time document mutation port for `PUT`/`DELETE /api/v1/documents/{id}`.
    #[must_use]
    pub fn with_document_mutations(mut self, mutations: Arc<dyn DocumentMutationPort>) -> Self {
        self.document_mutations = Some(mutations);
        self
    }

    /// Configures per-request authentication (`DOK3_AUTH_MODE`).
    #[must_use]
    pub fn with_auth(mut self, auth: AuthConfig) -> Self {
        self.auth = auth;
        self
    }
}

/// Builds the Axum router with `/health` (alias of `/health/ready`), `/health/ready`,
/// `/api/v1/*`, JSON `/api` 404 fallback, security headers, and optional static SPA hosting.
pub fn build_router(state: ApiState, static_dir: Option<PathBuf>) -> Router {
    build_router_with_extra(state, static_dir, None)
}

/// Builds the same router as [`build_router`] and merges `extra` routes (e.g. MCP `/mcp`)
/// before the SPA fallback and security-header layer, so extra routes win over the SPA
/// fallback and still receive the common security headers.
///
/// `extra` must not define its own fallback or overlap existing routes; Axum panics on either.
pub fn build_router_with_extra(
    state: ApiState,
    static_dir: Option<PathBuf>,
    extra: Option<Router>,
) -> Router {
    let admin_router = Router::new()
        .route(
            "/api/v1/index/jobs",
            get(list_index_jobs).post(trigger_index_job),
        )
        .route("/api/v1/index/jobs/{job_id}", get(get_index_job))
        .route("/api/v1/sources", get(list_sources).post(create_source))
        .route("/api/v1/sources/{id}", delete(delete_source))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_admin_middleware,
        ));

    let doc_classification_router = Router::new()
        .route(
            "/api/v1/documents/{id}",
            get(get_document)
                .put(upsert_document)
                .delete(delete_document),
        )
        .route(
            "/api/v1/documents/{id}/classification",
            get(get_document_classification).patch(update_document_classification),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_admin_for_mutations_middleware,
        ));

    let metrics_router = Router::new()
        .route("/metrics", get(metrics))
        .layer(middleware::from_fn(require_loopback_metrics));

    let mut router = Router::new()
        // `/health` is a thin alias of the readiness probe so liveness/readiness
        // checks and the frontend dev proxy can share one endpoint.
        .route("/health", get(health_ready))
        .route("/health/ready", get(health_ready))
        .route("/api/v1/auth/me", get(auth_me))
        .route("/api/v1/corpora", get(list_corpora))
        .route("/api/v1/search", post(search))
        .route("/api/v1/files", post(lookup_files))
        .route("/api/v1/search/analyze", post(analyze_search_text))
        .route(
            "/api/v1/search/recommendations",
            get(recommend_search_terms),
        )
        .route(
            "/api/v1/documents/{id}/original",
            get(get_document_original),
        )
        .route("/api/v1/documents/{id}/sections/{sid}", get(get_section))
        .merge(metrics_router)
        .merge(admin_router)
        .merge(doc_classification_router)
        .route("/api", any(api_not_found))
        .route("/api/{*rest}", any(api_not_found))
        .with_state(state.clone());

    if let Some(extra) = extra {
        router = router.merge(extra);
    }

    let router = match static_dir {
        Some(dir) if dir.join("index.html").is_file() => {
            let index = dir.join("index.html");
            router.fallback(move |req: Request<axum::body::Body>| {
                let dir = dir.clone();
                let index = index.clone();
                async move { spa_fallback(dir, index, req).await }
            })
        }
        _ => router,
    };

    let compression = CompressionLayer::new().compress_when(
        DefaultPredicate::new().and(NotForContentType::new("application/octet-stream")),
    );

    router
        .layer(compression)
        .layer(middleware::from_fn_with_state(state, track_metrics))
        .layer(middleware::from_fn(apply_security_headers))
}

async fn spa_fallback(dir: PathBuf, index: PathBuf, req: Request<axum::body::Body>) -> Response {
    let uri_path = req.uri().path().to_string();
    if let Ok(resp) = ServeDir::new(dir).oneshot(req).await
        && resp.status() != StatusCode::NOT_FOUND
    {
        return resp.into_response();
    }
    // `/docs/<encoded-doc-id>` is a client-side route: ids such as
    // `local-markdown:samples/.../rust-version.md` end in `.md` even after
    // percent-encoding those characters, so the dotted-segment 404 rule must
    // not fire for them — the SPA serves those paths from index.html.
    if !uri_path.starts_with("/docs/")
        && uri_path
            .rsplit('/')
            .next()
            .is_some_and(|seg| seg.contains('.'))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    ServeFile::new(index)
        .oneshot(Request::new(axum::body::Body::empty()))
        .await
        .map(IntoResponse::into_response)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Serves the Axum router on `listener` until `shutdown` resolves.
pub async fn serve_with_shutdown<F>(
    listener: tokio::net::TcpListener,
    app: Router,
    shutdown: F,
) -> std::io::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

async fn require_loopback_metrics(request: Request<axum::body::Body>, next: Next) -> Response {
    let loopback = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_some_and(|ConnectInfo(addr)| addr.ip().is_loopback());
    if !loopback {
        return ApiError(Dok3Error::Forbidden(
            "metrics are restricted to loopback clients".to_string(),
        ))
        .into_response();
    }
    if let Err(err) = validate_admin_origin(request.headers()) {
        return err.into_response();
    }
    next.run(request).await
}

async fn track_metrics(
    State(state): State<ApiState>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let start = std::time::Instant::now();
    let response = next.run(request).await;
    let status = response.status();
    state.metrics.observe(!status.is_success(), start.elapsed());
    response
}

async fn metrics(State(state): State<ApiState>) -> Response {
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
        )],
        state.metrics.render(),
    )
        .into_response()
}

async fn apply_security_headers(request: Request<axum::body::Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP_POLICY),
    );
    response
}

#[derive(Debug, Serialize)]
struct ApiErrorEnvelope {
    error: ApiErrorBody,
}

#[derive(Debug, Serialize)]
struct ApiErrorBody {
    code: &'static str,
    message: String,
}

enum ApiFailure {
    Domain(Dok3Error),
    Unauthorized(&'static str),
}

struct ApiError(Dok3Error);

impl From<Dok3Error> for ApiError {
    fn from(err: Dok3Error) -> Self {
        Self(err)
    }
}

impl From<Dok3Error> for ApiFailure {
    fn from(err: Dok3Error) -> Self {
        Self::Domain(err)
    }
}

impl From<ApiError> for ApiFailure {
    fn from(err: ApiError) -> Self {
        Self::Domain(err.0)
    }
}

impl From<auth::AuthRejection> for ApiFailure {
    fn from(rej: auth::AuthRejection) -> Self {
        Self::Unauthorized(rej.0)
    }
}

impl IntoResponse for ApiFailure {
    fn into_response(self) -> Response {
        match self {
            Self::Domain(err) => ApiError(err).into_response(),
            Self::Unauthorized(msg) => auth::AuthRejection(msg).into_response(),
        }
    }
}

fn resolve_principal(state: &ApiState, headers: &HeaderMap) -> Result<Principal, ApiFailure> {
    state
        .auth
        .resolve_principal(headers, &state.default_principal)
        .map_err(ApiFailure::from)
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self.0 {
            Dok3Error::InvalidInput(_) => StatusCode::BAD_REQUEST,
            Dok3Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Dok3Error::NotFound(_) => StatusCode::NOT_FOUND,
            Dok3Error::Parse(_)
            | Dok3Error::Index(_)
            | Dok3Error::Storage(_)
            | Dok3Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let body = ApiErrorEnvelope {
            error: ApiErrorBody {
                code: self.0.code(),
                message: self.0.to_string(),
            },
        };
        (status, Json(body)).into_response()
    }
}

async fn api_not_found() -> Response {
    ApiError(Dok3Error::NotFound("api route not found".to_string())).into_response()
}

async fn health_ready(State(state): State<ApiState>) -> impl IntoResponse {
    Json(state.search.health_ready(state.mode))
}

#[derive(Serialize)]
struct AuthMeResponse {
    subject: String,
    allowed_scopes: Vec<String>,
    is_admin: bool,
}

async fn auth_me(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiFailure> {
    let principal = resolve_principal(&state, &headers)?;
    Ok(Json(AuthMeResponse {
        subject: principal.subject,
        allowed_scopes: principal
            .allowed_scopes
            .iter()
            .map(ToString::to_string)
            .collect(),
        is_admin: principal.is_admin,
    }))
}

async fn list_corpora(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiFailure> {
    let principal = resolve_principal(&state, &headers)?;
    let response = state.search.list_corpora(&principal, state.mode)?;
    Ok(Json(response))
}

#[derive(Debug, Default, Deserialize)]
struct RecommendationsQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn recommend_search_terms(
    State(state): State<ApiState>,
    headers: HeaderMap,
    query: Result<Query<RecommendationsQuery>, QueryRejection>,
) -> Result<impl IntoResponse, ApiFailure> {
    let principal = resolve_principal(&state, &headers)?;
    let Query(params) = query.map_err(|err| Dok3Error::InvalidInput(err.body_text()))?;
    let response = state.search.recommend_terms(
        &principal,
        &params.q,
        params.category.as_deref(),
        params.limit.unwrap_or(8),
    )?;
    Ok(Json(response))
}

async fn search(
    State(state): State<ApiState>,
    headers: HeaderMap,
    payload: Result<Json<SearchApiPayload>, JsonRejection>,
) -> Result<impl IntoResponse, ApiFailure> {
    let principal = resolve_principal(&state, &headers)?;
    let Json(payload) =
        payload.map_err(|err| ApiError(Dok3Error::InvalidInput(err.body_text())))?;
    let mut request = payload.search.normalized();
    if let Some(cursor) = payload.cursor.as_deref() {
        request.page = decode_search_cursor(cursor, &request)?;
    }
    let response = state.search.search(&principal, &request)?;
    let next_cursor = response
        .page
        .checked_add(1)
        .filter(|next_page| *next_page <= response.total_pages)
        .map(|next_page| encode_search_cursor(next_page, &request));
    Ok(Json(SearchApiSearchResponse {
        response,
        next_cursor,
    }))
}

#[derive(Debug, Deserialize)]
struct SearchApiPayload {
    #[serde(flatten)]
    search: SearchRequest,
    cursor: Option<String>,
}

/// `POST /api/v1/files` — batch original-source lookup for code impact analysis.
///
/// Mirrors the legacy code-search engine's `/api/files` (and Elasticsearch `_mget`):
/// given a source and a set of exact paths (optionally svcids/names), return the
/// matching documents' bodies so callers can re-check reference candidates.
async fn lookup_files(
    State(state): State<ApiState>,
    headers: HeaderMap,
    payload: Result<Json<FileBatchRequest>, JsonRejection>,
) -> Result<Json<FileBatchResult>, ApiFailure> {
    let principal = resolve_principal(&state, &headers)?;
    let Json(request) =
        payload.map_err(|err| ApiError(Dok3Error::InvalidInput(err.body_text())))?;
    let result = state.search.lookup_files(&principal, &request)?;
    Ok(Json(result))
}

#[derive(Debug, Serialize)]
struct SearchApiSearchResponse {
    #[serde(flatten)]
    response: SearchResponse,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
}

fn encode_search_cursor(page: usize, request: &SearchRequest) -> String {
    let fingerprint = search_fingerprint(request);
    let page = u64::try_from(page).unwrap_or(u64::MAX);
    format!("v1:{:016x}:{fingerprint:016x}", page ^ fingerprint)
}

fn decode_search_cursor(cursor: &str, request: &SearchRequest) -> Result<usize, ApiError> {
    let invalid = || ApiError(Dok3Error::InvalidInput("invalid search cursor".to_string()));
    let rest = cursor.strip_prefix("v1:").ok_or_else(invalid)?;
    let (encoded_page, fingerprint) = rest.split_once(':').ok_or_else(invalid)?;
    let encoded_page = u64::from_str_radix(encoded_page, 16).map_err(|_| invalid())?;
    let fingerprint = u64::from_str_radix(fingerprint, 16).map_err(|_| invalid())?;
    let page = usize::try_from(encoded_page ^ fingerprint).map_err(|_| invalid())?;
    if page == 0 || fingerprint != search_fingerprint(request) {
        return Err(invalid());
    }
    Ok(page)
}

fn search_fingerprint(request: &SearchRequest) -> u64 {
    let mut stable = request.clone();
    stable.page = 1;
    let bytes = serde_json::to_vec(&stable).unwrap_or_default();
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[derive(Debug, Deserialize)]
struct AnalyzeSearchRequest {
    text: String,
    #[serde(default = "default_true")]
    split_identifiers: bool,
    #[serde(default = "default_true")]
    char_ngrams: bool,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
struct AnalyzeSearchResponse {
    profile: String,
    analyzer_version: u64,
    normalized_query_terms: Vec<String>,
    terms: Vec<String>,
    char_ngrams: Vec<String>,
}

async fn analyze_search_text(
    payload: Result<Json<AnalyzeSearchRequest>, JsonRejection>,
) -> Result<Json<AnalyzeSearchResponse>, ApiError> {
    let Json(req) = payload.map_err(|err| ApiError(Dok3Error::InvalidInput(err.body_text())))?;
    if req.text.trim().is_empty() {
        return Err(ApiError(Dok3Error::InvalidInput(
            "text must not be empty".to_string(),
        )));
    }
    if req.text.len() > 65_536 {
        return Err(ApiError(Dok3Error::InvalidInput(
            "text exceeds maximum of 65536 bytes".to_string(),
        )));
    }
    let analyzed = dok3_analyzer::analyze_text(
        &req.text,
        dok3_analyzer::AnalyzeOptions {
            split_identifiers: req.split_identifiers,
            char_ngrams: req.char_ngrams,
        },
    );
    let normalized_query_terms = dok3_analyzer::normalize_query_terms(&req.text);
    Ok(Json(AnalyzeSearchResponse {
        profile: dok3_analyzer::active_profile().as_str().to_string(),
        analyzer_version: dok3_analyzer::active_analyzer_version(),
        normalized_query_terms,
        terms: analyzed.terms,
        char_ngrams: analyzed.char_ngrams,
    }))
}

fn safe_attachment_filename(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "document.txt".to_string()
    } else {
        trimmed.to_string()
    }
}

async fn get_document_original(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiFailure> {
    let principal = resolve_principal(&state, &headers)?;
    let payload = state
        .search
        .get_original(&principal, &DocumentId::new(id))
        .map_err(ApiError)?;
    let filename = safe_attachment_filename(&payload.filename);
    let mut resp = Response::new(axum::body::Body::from(payload.bytes));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(disp) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, disp);
    }
    Ok(resp)
}

async fn get_document(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiFailure> {
    let principal = resolve_principal(&state, &headers)?;
    let detail = state
        .search
        .get_document(&principal, &DocumentId::new(id))?;
    Ok(Json(detail))
}

#[derive(Debug, Serialize)]
struct DeleteDocumentResponse {
    document_id: String,
    deleted: bool,
}

async fn upsert_document(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<impl IntoResponse, ApiFailure> {
    let port = state
        .document_mutations
        .as_ref()
        .map(Arc::clone)
        .ok_or_else(|| {
            ApiError(Dok3Error::InvalidInput(
                "document mutations require persistent mode (DOK3_SOURCE_DIR + DOK3_DATA_DIR)"
                    .to_string(),
            ))
        })?;
    let req = serde_json::from_slice::<UpsertDocumentRequest>(&body).map_err(|err| {
        ApiError(Dok3Error::InvalidInput(format!(
            "invalid document upsert JSON: {err}"
        )))
    })?;
    let doc_id = DocumentId::new(id);
    let doc = tokio::task::spawn_blocking(move || port.upsert_document(&doc_id, &req))
        .await
        .map_err(|err| {
            ApiError(Dok3Error::Internal(format!(
                "document upsert task failed: {err}"
            )))
        })??;
    Ok(Json(doc))
}

async fn delete_document(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiFailure> {
    let port = state
        .document_mutations
        .as_ref()
        .map(Arc::clone)
        .ok_or_else(|| {
            ApiError(Dok3Error::InvalidInput(
                "document mutations require persistent mode (DOK3_SOURCE_DIR + DOK3_DATA_DIR)"
                    .to_string(),
            ))
        })?;
    let doc_id = DocumentId::new(id.clone());
    let deleted = tokio::task::spawn_blocking(move || port.delete_document(&doc_id))
        .await
        .map_err(|err| {
            ApiError(Dok3Error::Internal(format!(
                "document delete task failed: {err}"
            )))
        })??;
    Ok(Json(DeleteDocumentResponse {
        document_id: id,
        deleted,
    }))
}

#[derive(Debug, Deserialize)]
struct SectionQueryParams {
    cursor: Option<usize>,
    max_chars: Option<usize>,
}

async fn get_section(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path((id, sid)): Path<(String, String)>,
    query: Result<Query<SectionQueryParams>, QueryRejection>,
) -> Result<impl IntoResponse, ApiFailure> {
    let principal = resolve_principal(&state, &headers)?;
    let Query(query) = query.map_err(|err| ApiError(Dok3Error::InvalidInput(err.body_text())))?;
    let mut req = SectionReadRequest {
        document_id: DocumentId::new(id),
        section_id: SectionId::new(sid),
        cursor: query.cursor,
        max_chars: dok3_domain::DEFAULT_SECTION_MAX_CHARS,
    };
    if let Some(max_chars) = query.max_chars {
        req.max_chars = max_chars;
    }
    let response = state.search.get_section(&principal, &req)?;
    Ok(Json(response))
}

async fn require_admin_middleware(
    State(state): State<ApiState>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let principal = match resolve_principal(&state, request.headers()) {
        Ok(p) => p,
        Err(err) => return err.into_response(),
    };
    if let Err(err) = check_admin_guards(&principal, &request) {
        return err.into_response();
    }
    next.run(request).await
}

async fn require_admin_for_mutations_middleware(
    State(state): State<ApiState>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        let principal = match resolve_principal(&state, request.headers()) {
            Ok(p) => p,
            Err(err) => return err.into_response(),
        };
        if let Err(err) = check_admin_guards(&principal, &request) {
            return err.into_response();
        }
    }
    next.run(request).await
}

fn check_admin_guards(
    principal: &Principal,
    request: &Request<axum::body::Body>,
) -> Result<(), ApiError> {
    require_admin(principal)?;
    validate_admin_origin(request.headers())?;
    if is_mutating_method(request.method()) {
        require_json_content_type(request.headers())?;
    }
    Ok(())
}

fn require_admin(principal: &Principal) -> Result<(), ApiError> {
    if !principal.is_admin {
        return Err(Dok3Error::Forbidden(format!(
            "principal '{}' does not have admin privileges",
            principal.subject
        ))
        .into());
    }
    Ok(())
}

fn validate_admin_origin(headers: &HeaderMap) -> Result<(), ApiError> {
    if let Some(fetch_site) = headers.get("sec-fetch-site") {
        let Ok(site) = fetch_site.to_str().map(str::trim) else {
            return Err(Dok3Error::Forbidden("invalid Sec-Fetch-Site header".to_string()).into());
        };
        if site.eq_ignore_ascii_case("cross-site") {
            return Err(Dok3Error::Forbidden(
                "cross-site admin requests are forbidden".to_string(),
            )
            .into());
        }
    }
    if let Some(raw_origin) = headers.get(header::ORIGIN) {
        let Ok(origin) = raw_origin.to_str().map(str::trim) else {
            return Err(Dok3Error::Forbidden("invalid Origin header".to_string()).into());
        };
        if !is_allowed_loopback_origin(origin) {
            return Err(Dok3Error::Forbidden(format!(
                "origin '{origin}' is rejected by admin loopback guard"
            ))
            .into());
        }
    }
    Ok(())
}

fn is_allowed_loopback_origin(origin: &str) -> bool {
    let rest = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"));
    let Some(authority) = rest else {
        return false;
    };
    if authority.is_empty() || authority.contains(['/', '?', '#', '@', '\\']) {
        return false;
    }
    if let Some(port_str) = authority.strip_prefix("[::1]") {
        return port_str.is_empty()
            || port_str
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.parse::<u16>().is_ok());
    }
    let (host, port_opt) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    let valid_host = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1";
    let valid_port = port_opt.is_none_or(|p| !p.is_empty() && p.parse::<u16>().is_ok());
    valid_host && valid_port
}

fn is_mutating_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

fn require_json_content_type(headers: &HeaderMap) -> Result<(), ApiError> {
    let raw = headers.get(header::CONTENT_TYPE).ok_or_else(|| {
        ApiError(Dok3Error::InvalidInput(
            "admin mutation requests require Content-Type: application/json".to_string(),
        ))
    })?;
    let Ok(ct) = raw.to_str() else {
        return Err(Dok3Error::InvalidInput("invalid Content-Type header".to_string()).into());
    };
    let media_type = ct.split(';').next().unwrap_or("").trim();
    if !media_type.eq_ignore_ascii_case("application/json") {
        return Err(Dok3Error::InvalidInput(format!(
            "unsupported Content-Type '{media_type}' (expected application/json)"
        ))
        .into());
    }
    Ok(())
}

fn require_index_jobs(state: &ApiState) -> Result<&Arc<dyn IndexJobPort>, ApiError> {
    state.index_jobs.as_ref().ok_or_else(|| {
        ApiError(Dok3Error::InvalidInput(
            "index jobs require persistent mode (DOK3_SOURCE_DIR + DOK3_DATA_DIR)".to_string(),
        ))
    })
}

async fn list_index_jobs(State(state): State<ApiState>) -> Result<impl IntoResponse, ApiError> {
    let port = Arc::clone(require_index_jobs(&state)?);
    let response = tokio::task::spawn_blocking(move || port.list_jobs())
        .await
        .map_err(|err| {
            ApiError(Dok3Error::Internal(format!(
                "index job list task failed: {err}"
            )))
        })??;
    Ok(Json(response))
}

async fn get_index_job(
    State(state): State<ApiState>,
    Path(job_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let port = Arc::clone(require_index_jobs(&state)?);
    let record = tokio::task::spawn_blocking(move || port.get_job(&job_id))
        .await
        .map_err(|err| {
            ApiError(Dok3Error::Internal(format!(
                "index job lookup task failed: {err}"
            )))
        })??;
    Ok(Json(record))
}

async fn trigger_index_job(
    State(state): State<ApiState>,
    body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    let port = Arc::clone(require_index_jobs(&state)?);
    let req = if body.iter().all(|b| b.is_ascii_whitespace()) {
        TriggerIndexJobRequest::default()
    } else {
        serde_json::from_slice::<TriggerIndexJobRequest>(&body).map_err(|err| {
            ApiError(Dok3Error::InvalidInput(format!(
                "invalid index job request JSON: {err}"
            )))
        })?
    };
    let record = tokio::task::spawn_blocking(move || port.trigger_job(&req))
        .await
        .map_err(|err| {
            ApiError(Dok3Error::Internal(format!(
                "index job execution task failed: {err}"
            )))
        })??;
    Ok(Json(record))
}

fn require_classification(state: &ApiState) -> Result<&Arc<dyn ClassificationPort>, ApiError> {
    state.classification.as_ref().ok_or_else(|| {
        ApiError(Dok3Error::InvalidInput(
            "document classification requires persistent mode (DOK3_SOURCE_DIR + DOK3_DATA_DIR)"
                .to_string(),
        ))
    })
}

async fn get_document_classification(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiFailure> {
    let port = Arc::clone(require_classification(&state)?);
    let principal = resolve_principal(&state, &headers)?;
    let doc_id = DocumentId::new(id);
    let classification =
        tokio::task::spawn_blocking(move || port.get_classification(&principal, &doc_id))
            .await
            .map_err(|err| {
                ApiError(Dok3Error::Internal(format!(
                    "classification lookup task failed: {err}"
                )))
            })??;
    Ok(Json(classification))
}

async fn update_document_classification(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<impl IntoResponse, ApiFailure> {
    let port = Arc::clone(require_classification(&state)?);
    let req = serde_json::from_slice::<UpdateClassificationRequest>(&body).map_err(|err| {
        ApiError(Dok3Error::InvalidInput(format!(
            "invalid classification update JSON: {err}"
        )))
    })?;
    let principal = resolve_principal(&state, &headers)?;
    let doc_id = DocumentId::new(id);
    let updated =
        tokio::task::spawn_blocking(move || port.update_classification(&principal, &doc_id, &req))
            .await
            .map_err(|err| {
                ApiError(Dok3Error::Internal(format!(
                    "classification update task failed: {err}"
                )))
            })??;
    Ok(Json(updated))
}

fn require_sources(state: &ApiState) -> Result<&Arc<dyn SourceRegistryPort>, ApiError> {
    state.sources.as_ref().ok_or_else(|| {
        ApiError(Dok3Error::InvalidInput(
            "source registry requires persistent mode (DOK3_SOURCE_DIR + DOK3_DATA_DIR)"
                .to_string(),
        ))
    })
}

async fn list_sources(State(state): State<ApiState>) -> Result<impl IntoResponse, ApiError> {
    let port = Arc::clone(require_sources(&state)?);
    let response = tokio::task::spawn_blocking(move || port.list_sources())
        .await
        .map_err(|err| {
            ApiError(Dok3Error::Internal(format!(
                "source list task failed: {err}"
            )))
        })??;
    Ok(Json(response))
}

async fn create_source(
    State(state): State<ApiState>,
    body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    let port = Arc::clone(require_sources(&state)?);
    let req = serde_json::from_slice::<CreateSourceRequest>(&body).map_err(|err| {
        ApiError(Dok3Error::InvalidInput(format!(
            "invalid source registration JSON: {err}"
        )))
    })?;
    let registered = tokio::task::spawn_blocking(move || port.register_source(&req))
        .await
        .map_err(|err| {
            ApiError(Dok3Error::Internal(format!(
                "source registration task failed: {err}"
            )))
        })??;
    Ok((StatusCode::CREATED, Json(registered)))
}

async fn delete_source(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let port = Arc::clone(require_sources(&state)?);
    let deleted = tokio::task::spawn_blocking(move || port.delete_source(&id))
        .await
        .map_err(|err| {
            ApiError(Dok3Error::Internal(format!(
                "source deletion task failed: {err}"
            )))
        })??;
    Ok(Json(deleted))
}

#[cfg(test)]
mod compression_tests {
    use super::*;
    use axum::body::Body;
    use dok3_search::InMemorySearchRepository;

    #[tokio::test]
    async fn compresses_json_with_gzip_and_brotli_and_skips_octet_stream() {
        let repo = Arc::new(InMemorySearchRepository::from_seed(None));
        let service = Arc::new(SearchService::new(repo.clone(), repo));
        let app = build_router(ApiState::new(service), None);

        let gzip_resp = app
            .clone()
            .oneshot(
                Request::post("/api/v1/search")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::ACCEPT_ENCODING, "gzip")
                    .body(Body::from(r#"{"query":"","limit":50}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(gzip_resp.status(), StatusCode::OK);
        assert_eq!(
            gzip_resp
                .headers()
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );

        let br_resp = app
            .clone()
            .oneshot(
                Request::post("/api/v1/search")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::ACCEPT_ENCODING, "br")
                    .body(Body::from(r#"{"query":"","limit":50}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(br_resp.status(), StatusCode::OK);
        assert_eq!(
            br_resp
                .headers()
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("br")
        );

        let orig_resp = app
            .oneshot(
                Request::get("/api/v1/documents/index-rollbacks/original")
                    .header(header::ACCEPT_ENCODING, "gzip")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(
            orig_resp
                .headers()
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );
    }
}
