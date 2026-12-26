//! Hồ sơ khách phía quản trị: thêm, xem, tìm, sửa, xoá, chống trùng, phiên bản, trường tuỳ chọn.

use super::*;
use crate::entity::{Address, Contact, Note};

#[tokio::test]
async fn them_xem_sua_xoa() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let body = json!({"name": " Ada Example ", "email": "Ada@Example.com", "phone": "0912 345 678",
            "birth_date": "1990-12-31", "gender": "female", "locale": "vi"});
        let made = ok(&app, "POST", "", "boss", Some(body)).await;
        assert_eq!(made["name"], "Ada Example");
        assert_eq!(made["email"], "ada@example.com");
        assert_eq!(made["phone"], "+84912345678");
        assert_eq!((&made["status"], &made["source"]), (&json!("active"), &json!("staff")));
        assert_eq!((&made["user_id"], &made["possible_duplicate"]), (&Value::Null, &json!(false)));
        let uri = format!("/{}", text(&made["id"]));
        assert_eq!(ok(&app, "GET", &uri, "boss", None).await, made);

        // Sửa với phiên bản đã đọc; phiên bản cũ thì 412.
        let version = text(&made["version"]);
        let change = json!({"name": "Ada B", "phone": "", "status": "blocked"});
        let (status, after) = call_at(&app, "PATCH", &uri, "boss", Some(change), Some(&version)).await;
        assert_eq!(status, StatusCode::OK, "{after}");
        let after = &after["data"];
        assert_eq!((&after["name"], &after["phone"]), (&json!("Ada B"), &Value::Null));
        assert_eq!((&after["status"], &after["email"]), (&json!("blocked"), &json!("ada@example.com")));
        let late = json!({"name": "C"});
        let (status, answer) = call_at(&app, "PATCH", &uri, "boss", Some(late), Some(&version)).await;
        assert_eq!((status.as_u16(), text(&answer["code"])), (412, "precondition_failed".to_owned()));
        // Số vừa bỏ thì người khác lấy được.
        customer(&app, "boss", json!({"name": "Bob", "phone": "+84912345678"})).await;

        ok(&app, "POST", &format!("{uri}/addresses"), "boss", Some(address("1 A"))).await;
        ok(&app, "POST", &format!("{uri}/notes"), "boss", Some(json!({"body": "Ghi chú"}))).await;
        let (status, _) = call(&app, "DELETE", &uri, "boss", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let gone = refused(&app, "GET", &uri, "boss", None).await;
        assert_eq!((gone.0, gone.1.as_str()), (404, "customers.customer_not_found"));
        // Không để lại dòng con nào, và email dùng lại được.
        assert!(rows::<Address>(&app).await.is_empty() && rows::<Note>(&app).await.is_empty());
        customer(&app, "boss", json!({"name": "Ada", "email": "ada@example.com"})).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trung_email_hay_so_thi_409() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let ada = json!({"name": "Ada", "email": "ada@example.com", "phone": "0912345678"});
        customer(&app, "boss", ada).await;
        let bob = customer(&app, "boss", json!({"name": "Bob", "email": "bob@example.com"})).await;
        for (body, code) in [
            (json!({"name": "X", "email": "ADA@example.com"}), "customers.email_taken"),
            (
                json!({"name": "X", "email": "x@example.com", "phone": "84 912 345 678"}),
                "customers.phone_taken",
            ),
        ] {
            assert_eq!(
                refused(&app, "POST", "", "boss", Some(body)).await,
                (409, code.to_owned(), vec![])
            );
        }
        let uri = format!("/{bob}");
        let taken =
            refused(&app, "PATCH", &uri, "boss", Some(json!({"phone": "0912345678"}))).await;
        assert_eq!(taken.1, "customers.phone_taken");
        // Lệnh bị từ chối không để lại dấu giữ email nào.
        customer(&app, "boss", json!({"name": "X", "email": "x@example.com"})).await;
        let held: i64 =
            app.default_tenant().db().read_latest().find::<Contact>().count().await.unwrap();
        assert_eq!(held, 4);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gia_tri_sai_bao_du_mot_lan() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let body = json!({"name": " ", "email": "x", "phone": "1", "birth_date": "2020-01-01", "gender": "nam", "locale": "?"});
        let answer = refused(&app, "POST", "", "boss", Some(body)).await;
        let fields = ["name:length", "email:email", "phone:phone", "birth_date:child", "gender:choice", "locale:locale"];
        assert_eq!((answer.0, answer.2), (422, fields.map(str::to_owned).to_vec()));
        let status = refused(&app, "GET", "?status=gone", "boss", None).await;
        assert_eq!(status.2, ["status:choice"]);
        let unknown = refused(&app, "POST", "", "boss", Some(json!({"name": "A", "user_id": Uuid::nil()}))).await;
        assert_eq!(unknown.0, 422, "an account is never set from outside");
    })
    .await
    .unwrap();
}

/// Ngày sinh, giới tính tắt sẵn: không gửi được, nhưng bỏ giá trị cũ thì được.
#[tokio::test]
async fn truong_tuy_chon_tat_san() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("boss", 1, &ALL).user("lan", 0x1a, &[]);
        let app = app.build().await.unwrap();
        let both = json!({"name": "Ada", "birth_date": "1990-12-31", "gender": "male"});
        let expected = ["birth_date:not_collected", "gender:not_collected"];
        assert_eq!(refused(&app, "POST", "", "boss", Some(both.clone())).await.2, expected);
        assert_eq!(refused(&app, "PATCH", "/me", "lan", Some(both)).await.2, expected);
        ok(
            &app,
            "PATCH",
            "/me",
            "lan",
            Some(json!({"name": "Lan", "birth_date": "", "gender": ""})),
        )
        .await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn danh_sach_loc_va_phan_trang() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        for name in ["A", "B", "C", "D"] {
            customer(&app, "boss", json!({ "name": name })).await;
        }
        let (_, first) = call(&app, "GET", "?limit=3", "boss", None).await;
        assert_eq!(names(&first["data"]), ["D", "C", "B"]);
        let next = text(&first["pagination"]["next_cursor"]);
        let rest = ok(&app, "GET", &format!("?limit=3&cursor={next}"), "boss", None).await;
        assert_eq!(names(&rest), ["A"]);
        let blocked = text(&rest[0]["id"]);
        ok(&app, "PATCH", &format!("/{blocked}"), "boss", Some(json!({"status": "blocked"}))).await;
        assert_eq!(names(&ok(&app, "GET", "?status=blocked", "boss", None).await), ["A"]);
        assert_eq!(
            names(&ok(&app, "GET", "?status=active&order=asc", "boss", None).await),
            ["B", "C", "D"]
        );
        let root = text(&rest[0]["org_id"]);
        assert_eq!(
            ok(&app, "GET", &format!("?org_id={root}"), "boss", None)
                .await
                .as_array()
                .unwrap()
                .len(),
            4
        );
        let elsewhere = format!("?org_id={}", Uuid::now_v7());
        assert_eq!(ok(&app, "GET", &elsewhere, "boss", None).await, json!([]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tim_theo_ten_email_so() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let tran =
            json!({"name": "Trần Thị Ánh", "email": "anh.tran@example.com", "phone": "0912345678"});
        customer(&app, "boss", tran).await;
        customer(&app, "boss", json!({"name": "Ánh Dương", "phone": "0987654321"})).await;
        for (q, expected) in [
            ("tran anh", vec!["Trần Thị Ánh"]),
            ("ÁNH", vec!["Ánh Dương", "Trần Thị Ánh"]),
            ("+84 912 345 678", vec!["Trần Thị Ánh"]),
            ("912.345.678", vec!["Trần Thị Ánh"]),
            ("0912", vec!["Trần Thị Ánh"]),
            ("Anh.Tran@example.com", vec!["Trần Thị Ánh"]),
            ("tran@example.com", vec![]),
            ("khong co", vec![]),
        ] {
            let mut found =
                names(&ok(&app, "POST", "/search", "boss", Some(json!({ "q": q }))).await);
            found.sort();
            let mut expected = expected;
            expected.sort_unstable();
            assert_eq!(found, expected, "{q}");
        }
        assert_eq!(
            refused(&app, "POST", "/search", "boss", Some(json!({"q": "  "}))).await.2,
            ["q:length"]
        );
        let page = json!({"q": "anh", "limit": 1});
        let (_, first) = call(&app, "POST", "/search", "boss", Some(page)).await;
        let next = json!({"q": "anh", "limit": 1, "cursor": first["pagination"]["next_cursor"]});
        let second = ok(&app, "POST", "/search", "boss", Some(next)).await;
        assert_eq!(second.as_array().unwrap().len(), 1);
        assert_ne!(second[0]["id"], first["data"][0]["id"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thieu_quyen_thi_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("boss", 1, &ALL).user("reader", 2, &["customers.read"]);
        let app =
            app.user("writer", 3, &["customers.write"]).user("none", 4, &[]).build().await.unwrap();
        let ada = customer(&app, "boss", json!({"name": "Ada"})).await;
        let some = json!({"name": "X"});
        let merge = json!({"source_id": ada, "source_version": "*"});
        for (who, method, uri, body) in [
            ("none", "GET", "".to_owned(), None),
            ("writer", "GET", format!("/{ada}"), None),
            ("writer", "POST", "/search".to_owned(), Some(json!({"q": "a"}))),
            ("reader", "POST", "".to_owned(), Some(some.clone())),
            ("reader", "PATCH", format!("/{ada}"), Some(some.clone())),
            ("reader", "DELETE", format!("/{ada}"), None),
            ("reader", "GET", format!("/{ada}/notes"), None),
            ("reader", "GET", "/export".to_owned(), None),
            ("reader", "POST", "/groups".to_owned(), Some(some.clone())),
            ("reader", "POST", "/labels".to_owned(), Some(some.clone())),
            ("writer", "POST", format!("/{ada}/notes"), Some(json!({"body": "x"}))),
        ] {
            let answer = refused(&app, method, &uri, who, body).await;
            assert_eq!(
                (answer.0, answer.1.as_str()),
                (403, "permission_denied"),
                "{who} {method} {uri}"
            );
        }
        let answer =
            call_at(&app, "POST", &format!("/{ada}/merge"), "reader", Some(merge), Some("1")).await;
        assert_eq!(answer.0, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

/// Mỗi lần nhân viên đọc dữ liệu của ai đều để lại dấu; event không bao giờ mang tên, email hay số.
#[tokio::test]
async fn doc_thi_ghi_nhat_ky_event_khong_mang_du_lieu() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let ada = json!({"name": "MARKER", "email": "marker@example.com", "phone": "0912345678"});
        let id = customer(&app, "boss", ada).await;
        ok(&app, "PATCH", &format!("/{id}"), "boss", Some(json!({"email": "marker2@example.com"})))
            .await;
        ok(&app, "POST", &format!("/{id}/addresses"), "boss", Some(address("MARKER 1"))).await;
        ok(&app, "POST", &format!("/{id}/notes"), "boss", Some(json!({"body": "MARKER"}))).await;
        ok(&app, "GET", &format!("/{id}"), "boss", None).await;
        ok(&app, "GET", "", "boss", None).await;
        ok(&app, "POST", "/search", "boss", Some(json!({"q": "marker"}))).await;
        ok(&app, "GET", &format!("/{id}/addresses"), "boss", None).await;
        ok(&app, "GET", &format!("/{id}/notes"), "boss", None).await;
        let events = kit::events(&app, "customers_events").await;
        let names: Vec<&str> = events.iter().map(|(name, _)| name.as_str()).collect();
        let changed = "customers.customer_updated";
        let expected = ["customers.customer_created", changed, changed, "customers.note_changed"];
        assert_eq!(names, expected);
        let reads = kit::events(&app, "kernel_events").await;
        let reads: Vec<&(String, String)> =
            reads.iter().filter(|(name, _)| name == "kernel.sensitive_data_read").collect();
        // Lệnh sửa trả cả hồ sơ nên cũng là một lần đọc.
        assert_eq!(reads.len(), 6, "{reads:?}");
        for (name, payload) in events.iter().chain(reads) {
            let payload = payload.to_lowercase();
            assert!(
                !payload.contains("marker") && !payload.contains("912345678"),
                "{name}: {payload}"
            );
        }
        assert!(events[1].1.contains("email"), "the names of the changed fields: {}", events[1].1);
    })
    .await
    .unwrap();
}

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
pub(super) mod kit {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    use autoxide_testkit::TestApp;

    /// (tên, payload) của mọi event trong bảng `table`, cũ trước.
    pub(crate) async fn events(app: &TestApp, table: &str) -> Vec<(String, String)> {
        let sql = format!("SELECT name, CAST(payload AS TEXT) FROM {table} ORDER BY id");
        autoxide_testkit::all_tenants(app.default_tenant().database())
            .read()
            .sql(&sql)
            .all()
            .await
            .unwrap()
    }
}
