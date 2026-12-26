//! Ghi chú nội bộ: viết, sửa, xoá, quyền riêng.

use super::*;

#[tokio::test]
async fn viet_sua_xoa_ghi_chu() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("boss", 1, &ALL).user(
            "clerk",
            2,
            &["customers.read", "customers.notes.write"],
        );
        let app = app.build().await.unwrap();
        let ada = customer(&app, "boss", json!({"name": "Ada"})).await;
        let bob = customer(&app, "boss", json!({"name": "Bob"})).await;
        let uri = format!("/{ada}/notes");
        let note =
            ok(&app, "POST", &uri, "boss", Some(json!({"body": " Giao sau 18h\r\nGọi trước "})))
                .await;
        assert_eq!(note["body"], "Giao sau 18h\nGọi trước");
        assert_eq!(note["author_id"], json!(Uuid::from_u128(1)));
        let one = format!("{uri}/{}", text(&note["id"]));
        let after = ok(&app, "PATCH", &one, "boss", Some(json!({"body": "Giao sau 19h"}))).await;
        assert_eq!(after["body"], "Giao sau 19h");
        let old = text(&note["version"]);
        let late = call_at(&app, "DELETE", &one, "boss", None, Some(&old)).await;
        assert_eq!(late.0, StatusCode::PRECONDITION_FAILED);
        let elsewhere = format!("/{bob}/notes/{}", text(&note["id"]));
        assert_eq!(
            refused(&app, "PATCH", &elsewhere, "boss", Some(json!({"body": "x"}))).await.1,
            "customers.note_not_found"
        );
        assert_eq!(
            refused(&app, "POST", &uri, "boss", Some(json!({"body": " "}))).await.2,
            ["body:length"]
        );
        // Viết đòi cả quyền đọc ghi chú: câu trả lời mang chữ của nó.
        assert_eq!(refused(&app, "PATCH", &one, "clerk", Some(json!({"body": "x"}))).await.0, 403);
        assert_eq!(ok(&app, "GET", &uri, "boss", None).await, json!([after]));
        assert_eq!(call(&app, "DELETE", &one, "boss", None).await.0, StatusCode::NO_CONTENT);
        assert_eq!(ok(&app, "GET", &uri, "boss", None).await, json!([]));
    })
    .await
    .unwrap();
}
