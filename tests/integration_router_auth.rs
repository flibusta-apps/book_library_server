//! Full-app router test: exercises the production router with an isolated
//! SQLx test pool to assert the auth policy from
//! docs/specs/02-*-auth*.md / 02.1:
//!
//! - `/api/v1/*` requires a matching `Authorization` header (401 without it,
//!   passes through with it).
//! - `/metrics` requires auth too.
//! - `/health` does NOT require auth.
//!
//! This test needs `CONFIG` (a process-wide `Lazy`) to be initialized with a
//! specific set of env vars *before* anything in the crate touches it, so it
//! lives in its own test binary (every file under `tests/` compiles to a
//! separate binary, so `CONFIG`'s `Lazy` is fresh here). `DATABASE_URL` must
//! point at a Postgres server where SQLx can create isolated test databases.
//! Migrations run only on that isolated database. `MEILI_HOST`/`MEILI_MASTER_KEY`
//! only need to be *set* (to anything) -- the Meilisearch client is
//! constructed lazily and isn't dialed until a search endpoint is hit, which
//! this test doesn't do.
//!
//! Env vars this test sets on the process (documented for the CI lane that
//! needs to provide a `postgres:` service):
//! `API_KEY`, `POSTGRES_USER`, `POSTGRES_PASSWORD`, `POSTGRES_HOST`,
//! `POSTGRES_PORT`, `POSTGRES_DB`, `MEILI_HOST`, `MEILI_MASTER_KEY`.

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
};
use tower::ServiceExt;

const TEST_API_KEY: &str = "test-api-key-for-router-auth-test";

fn set_test_env() {
    // This binary has one test; set these before CONFIG is first touched.
    // POSTGRES_* are required config placeholders, never used for connections.
    unsafe {
        std::env::set_var("API_KEY", TEST_API_KEY);
        std::env::set_var("POSTGRES_USER", "unused");
        std::env::set_var("POSTGRES_PASSWORD", "unused");
        std::env::set_var("POSTGRES_HOST", "unused.invalid");
        std::env::set_var("POSTGRES_PORT", "5432");
        std::env::set_var("POSTGRES_DB", "unused");
        std::env::set_var("MEILI_HOST", "http://localhost:7700");
        std::env::set_var("MEILI_MASTER_KEY", "test-meili-key");
    }
}

// NOTE: these assertions live in one test because the router constructor calls
// `PrometheusMetricLayer::pair()`, which registers a *process-wide* global
// metrics recorder exactly once; calling `get_router()` more than once per
// process panics with "Failed to set global recorder". `Router` is `Clone`,
// so we build it once and clone it per `oneshot` call below.
#[sqlx::test(migrations = "./migrations")]
async fn router_auth_policy(pool: sqlx::PgPool) {
    set_test_env();
    let app = book_library_server::views::get_router_with_pool(pool);

    // `/api/v1/*` with no `Authorization` header -> 401.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/books")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "expected /api/v1/books without auth to be rejected"
    );

    // `/api/v1/*` with the correct `Authorization` header -> passes auth
    // (whatever status the handler itself returns is fine; just not 401).
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/books")
                .header(header::AUTHORIZATION, TEST_API_KEY)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "expected /api/v1/books with correct auth to succeed"
    );

    // C3: both `/api/v1/books/base` and `/api/v1/books/base/` must be routed
    // (never 404/405) -- with auth they reach the handler.
    for uri in ["/api/v1/books/base", "/api/v1/books/base/"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header(header::AUTHORIZATION, TEST_API_KEY)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "expected {uri} to be served"
        );
    }

    // `/metrics` with no `Authorization` header -> 401 (Spec 02.1).
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/metrics")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "expected /metrics without auth to be rejected"
    );

    // An authenticated scrape still exposes the request counter and route labels.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/metrics")
                .header(header::AUTHORIZATION, TEST_API_KEY)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .unwrap();
    let metrics = std::str::from_utf8(&body).unwrap();
    assert!(metrics.lines().any(|line| {
        line.starts_with("axum_http_requests_total{")
            && line.contains("endpoint=\"/api/v1/books/base\"")
    }));

    // `/health` with no `Authorization` header -> 200 (must not require auth).
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "expected /health without auth to succeed"
    );
}
