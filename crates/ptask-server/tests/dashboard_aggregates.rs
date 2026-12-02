use axum::body::{Body, to_bytes};
use axum::http::Request;
use ptask_server::{AppState, router};
use tower::ServiceExt;

#[tokio::test]
async fn dashboard_aggregates_cover_all_pending_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let db = ptask_core::Db::open(dir.path().join("tasks.db")).unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "WITH RECURSIVE n(i) AS (VALUES (1) UNION ALL SELECT i+1 FROM n WHERE i<5001)
                INSERT INTO tasks(id,title,priority,created_at,updated_at,status,deadline)
                SELECT 'row-'||i,'row',CASE WHEN i=5001 THEN 1 ELSE 5 END,
                       '2020-01-01T00:00:00Z','2020-01-01T00:00:00Z','pending',
                       CASE WHEN i=5001 THEN '2031-01-01' END FROM n",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    let app = router(AppState::new(db, Default::default(), Default::default()));
    let get = |path| {
        let app = app.clone();
        async move {
            let response = app
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            serde_json::from_slice::<serde_json::Value>(
                &to_bytes(response.into_body(), 1 << 20).await.unwrap(),
            )
            .unwrap()
        }
    };
    let page = get("/api/tasks?status=pending&limit=2").await;
    assert_eq!(page["total"], 5001);
    assert_eq!(page["tasks"].as_array().unwrap().len(), 2);
    let timeline = get("/api/timeline").await;
    assert_eq!(timeline["items"].as_array().unwrap().len(), 1);
    assert_eq!(timeline["items"][0]["id"], "row-5001");
    let heatmap = get("/api/heatmap").await;
    let counts: Vec<_> = heatmap["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["cells"]["90d+"].as_i64().unwrap())
        .collect();
    assert_eq!(counts, [5000, 0, 0, 0, 1]);
}
