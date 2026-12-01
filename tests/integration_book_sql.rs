//! DB regression tests for runtime-decoded book queries used by search and
//! random. `books.year` is SMALLINT while the serializers use `i32`; runtime
//! `query_as` must cast it (a missing cast caused HTTP 500 on every search).

use axum::{body::Body, http::Request, Extension};
use book_library_server::views::{
    book_sql::{random_book_candidate, search_books_by_ids},
    books::get_books_router,
};
use http_body_util::BodyExt;
use sqlx::PgPool;
use tower::ServiceExt;

async fn seed(pool: &PgPool) -> (i32, i32, i32) {
    let source: i16 = sqlx::query_scalar("SELECT id FROM sources WHERE name = 'flibusta'")
        .fetch_one(pool)
        .await
        .expect("migrations must seed the Flibusta source");
    let mut ids = Vec::new();
    for (remote_id, lang, deleted) in [(1, "ru", false), (2, "ru", true), (3, "en", false)] {
        let id: i32 = sqlx::query_scalar(
            "INSERT INTO books (source, remote_id, title, lang, file_type, uploaded, is_deleted, year)
             VALUES ($4, $1, 'Book', $2, 'fb2', CURRENT_DATE, $3, 2020) RETURNING id",
        )
        .bind(remote_id)
        .bind(lang)
        .bind(deleted)
        .bind(source)
        .fetch_one(pool)
        .await
        .unwrap();
        ids.push(id);
    }
    (ids[0], ids[1], ids[2])
}

#[sqlx::test(migrations = "./migrations")]
async fn search_hydration_decodes_and_filters(pool: PgPool) {
    let (ok, deleted, english) = seed(&pool).await;
    let langs = vec!["ru".to_string()];
    let books = search_books_by_ids(&pool, &[ok, deleted, english], &langs)
        .await
        .expect("search hydration must decode SMALLINT year");
    assert_eq!(books.iter().map(|b| b.id).collect::<Vec<_>>(), vec![ok]);
    assert_eq!(books[0].year, 2020);
}

#[sqlx::test(migrations = "./migrations")]
async fn random_candidate_decodes_and_filters(pool: PgPool) {
    let (ok, deleted, english) = seed(&pool).await;
    let langs = vec!["ru".to_string()];
    let book = random_book_candidate(&pool, ok, &langs, None)
        .await
        .expect("random candidate must decode")
        .expect("visible book");
    assert_eq!(book.year, 2020);
    assert!(random_book_candidate(&pool, deleted, &langs, None)
        .await
        .unwrap()
        .is_none());
    assert!(random_book_candidate(&pool, english, &langs, None)
        .await
        .unwrap()
        .is_none());

    let genre_id: i32 = sqlx::query_scalar(
        "INSERT INTO genres (source, remote_id, code, description, meta)
         VALUES ($1, 1, 'test', 'Test genre', 'test') RETURNING id",
    )
    .bind(book.source.id)
    .fetch_one(&pool)
    .await
    .unwrap();

    assert!(random_book_candidate(&pool, ok, &langs, Some(genre_id))
        .await
        .unwrap()
        .is_none());
    sqlx::query!(
        "INSERT INTO book_genres (book, genre) VALUES ($1, $2)",
        ok,
        genre_id
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(random_book_candidate(&pool, ok, &langs, Some(genre_id))
        .await
        .unwrap()
        .is_some());
}

#[sqlx::test(migrations = "./migrations")]
async fn base_books_filter_deleted_items_and_total(pool: PgPool) {
    let (visible, deleted, _) = seed(&pool).await;
    let app = get_books_router().layer(Extension(pool));

    for (uri, expected) in [
        ("/base?allowed_langs=ru", vec![visible, deleted]),
        ("/base?allowed_langs=ru&is_deleted=false", vec![visible]),
    ] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let page: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(page["total"], expected.len());
        let ids: Vec<_> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|book| book["id"].as_i64().unwrap())
            .collect();
        assert_eq!(ids, expected.into_iter().map(i64::from).collect::<Vec<_>>());
    }
}
