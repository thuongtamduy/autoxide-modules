//! Người mua tự xem, tự sửa: chỉ hồ sơ của chính họ, chỉ từ phiên đăng nhập của họ, không lộ ai là khách của cửa hàng.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::tenancy::{OrgId, OrgTree};

use super::*;
use crate::entity::Customer;

#[tokio::test]
async fn lan_dau_luu_la_tao_sau_do_la_sua() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let none = refused(&app, "GET", "/me", "lan", None).await;
        assert_eq!((none.0, none.1.as_str()), (404, "customers.profile_not_found"));
        assert_eq!(
            refused(&app, "GET", "/me/addresses", "lan", None).await.1,
            "customers.profile_not_found"
        );
        assert_eq!(
            refused(&app, "PATCH", "/me", "lan", Some(json!({"phone": "0912345678"}))).await.2,
            ["name:length"]
        );
        let first = json!({"name": "Lan", "email": "lan@example.com", "phone": "0912345678"});
        let made = ok(&app, "PATCH", "/me", "lan", Some(first)).await;
        assert_eq!(made, ok(&app, "GET", "/me", "lan", None).await);
        let after = ok(&app, "PATCH", "/me", "lan", Some(json!({"locale": "vi"}))).await;
        assert_eq!(
            (&after["id"], &after["locale"], &after["name"]),
            (&made["id"], &json!("vi"), &json!("Lan"))
        );
        // Không gửi gì mới thì phiên bản giữ nguyên.
        assert_eq!(
            ok(&app, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await["version"],
            after["version"]
        );
        let version = text(&made["version"]);
        let (late, _) =
            call_at(&app, "PATCH", "/me", "lan", Some(json!({"name": "L"})), Some(&version)).await;
        assert_eq!(late, StatusCode::PRECONDITION_FAILED);
        // Có phiên bản mà không còn hồ sơ: không lặng lẽ tạo hồ sơ mới.
        let (gone, _) =
            call_at(&app, "PATCH", "/me", "minh", Some(json!({"name": "M"})), Some(&version)).await;
        assert_eq!(gone, StatusCode::PRECONDITION_FAILED);
        // Nhân viên thấy đúng tài khoản và nguồn.
        let seen = ok(&app, "GET", &format!("/{}", text(&made["id"])), "boss", None).await;
        assert_eq!(
            (&seen["user_id"], &seen["source"]),
            (&json!(Uuid::from_u128(0x1a)), &json!("self"))
        );
    })
    .await
    .unwrap();
}

/// Người mua không thấy việc nội bộ, và không thấy gì của người khác bằng bất kỳ đường nào.
#[tokio::test]
async fn khong_thay_ho_so_nguoi_khac_va_viec_noi_bo() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let lan = ok(&app, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        ok(&app, "PATCH", "/me", "minh", Some(json!({"name": "Minh"}))).await;
        let home =
            text(&ok(&app, "POST", "/me/addresses", "lan", Some(address("1 Nha Lan"))).await["id"]);
        let id = text(&lan["id"]);
        let group =
            text(&ok(&app, "POST", "/groups", "boss", Some(json!({"name": "NOIBO"}))).await["id"]);
        ok(&app, "POST", &format!("/groups/{group}/members"), "boss", Some(json!({"add": [id]})))
            .await;
        ok(&app, "POST", &format!("/{id}/notes"), "boss", Some(json!({"body": "NOIBO"}))).await;
        ok(&app, "PATCH", &format!("/{id}"), "boss", Some(json!({"status": "blocked"}))).await;
        let mine = ok(&app, "GET", "/me", "lan", None).await;
        let mut keys: Vec<&String> = mine.as_object().unwrap().keys().collect();
        keys.sort();
        let expected = [
            "birth_date",
            "created_at",
            "email",
            "gender",
            "id",
            "locale",
            "name",
            "phone",
            "updated_at",
            "version",
        ];
        assert_eq!(keys, expected);

        // Địa chỉ của Lan: Minh không đọc, sửa, xoá được, kể cả khi biết ID; lỗi giống hệt một ID không có thật.
        assert_eq!(ok(&app, "GET", "/me/addresses", "minh", None).await, json!([]));
        for (method, body) in [
            ("GET", None),
            ("PATCH", Some(json!({"line": "x"}))),
            ("PATCH", Some(json!({"default_shipping": true}))),
            ("DELETE", None),
        ] {
            for target in [home.clone(), Uuid::now_v7().to_string()] {
                let answer =
                    refused(&app, method, &format!("/me/addresses/{target}"), "minh", body.clone())
                        .await;
                let expected = if answer.0 == 422 {
                    "validation_failed"
                } else {
                    "customers.address_not_found"
                };
                assert_eq!(answer.1, expected, "{method}");
            }
        }
        // Mọi endpoint có ID khách đòi permission.
        for (method, uri, body) in [
            ("GET", "".to_owned(), None),
            ("GET", format!("/{id}"), None),
            ("GET", format!("/{id}/addresses"), None),
            ("GET", format!("/{id}/addresses/{home}"), None),
            ("GET", format!("/{id}/notes"), None),
            ("GET", format!("/{id}/duplicates"), None),
            ("GET", "/groups".to_owned(), None),
            ("GET", "/labels".to_owned(), None),
            ("GET", "/export".to_owned(), None),
            ("POST", "/search".to_owned(), Some(json!({"q": "Lan"}))),
            ("PATCH", format!("/{id}"), Some(json!({"name": "x"}))),
            ("DELETE", format!("/{id}"), None),
        ] {
            assert_eq!(refused(&app, method, &uri, "minh", body).await.0, 403, "{method} {uri}");
        }
        assert_eq!(names(&ok(&app, "GET", "", "boss", None).await), ["Minh", "Lan"]);
    })
    .await
    .unwrap();
}

/// Gõ email của khách khác: lưu như thường, câu trả lời không khác gì, chỉ nhân viên thấy nghi trùng; không nối vào hồ sơ có sẵn.
#[tokio::test]
async fn go_email_cua_nguoi_khac_khong_lo_gi() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let ada = json!({"name": "Ada", "email": "ada@example.com", "phone": "0912345678"});
        let ada = customer(&app, "boss", ada).await;
        ok(&app, "POST", &format!("/{ada}/addresses"), "boss", Some(address("Nha Ada"))).await;
        let body = |email: &str| json!({"name": "Lan", "email": email, "phone": "0912345678"});
        let (first, answer) =
            call(&app, "PATCH", "/me", "lan", Some(body("ada@example.com"))).await;
        let (second, other) =
            call(&app, "PATCH", "/me", "minh", Some(body("free@example.com"))).await;
        assert_eq!((first, second), (StatusCode::OK, StatusCode::OK));
        let keys =
            |value: &Value| value["data"].as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&answer), keys(&other));
        assert_ne!(text(&answer["data"]["id"]), ada);
        assert_eq!(ok(&app, "GET", "/me/addresses", "lan", None).await, json!([]));

        let doubtful = ok(&app, "GET", "?duplicates=true", "boss", None).await;
        assert_eq!(names(&doubtful), ["Lan", "Lan"]);
        let same = ok(&app, "GET", &format!("/{ada}/duplicates"), "boss", None).await;
        assert_eq!(same.as_array().unwrap().len(), 2);
        // Ada vẫn giữ email của mình; nhân viên sửa tên của hồ sơ nghi trùng được mà không bị báo trùng.
        let lan = text(&answer["data"]["id"]);
        ok(&app, "PATCH", &format!("/{lan}"), "boss", Some(json!({"name": "Lan 2"}))).await;
        let taken = refused(
            &app,
            "POST",
            "",
            "boss",
            Some(json!({"name": "X", "email": "ada@example.com"})),
        )
        .await;
        assert_eq!(taken.1, "customers.email_taken");
        // Đổi sang email và số của riêng mình thì hết nghi trùng.
        ok(&app, "PATCH", "/me", "lan", Some(json!({"email": "lan@example.com", "phone": ""})))
            .await;
        let after = ok(&app, "GET", &format!("/{lan}"), "boss", None).await;
        assert_eq!(after["possible_duplicate"], json!(false));
    })
    .await
    .unwrap();
}

/// API key, AI agent, nhân viên nền tảng vào hộ: không phải chính người đó.
#[tokio::test]
async fn chi_phien_dang_nhap_cua_chinh_ho() {
    TestDatabase::run(async |test| {
        let lan = || Principal::new(Uuid::from_u128(0x1a), Vec::<String>::new());
        let app = builder(test)
            .principal("key", lan().via_api_key(Uuid::from_u128(7)))
            .principal("agent", lan().with_actor_kind(ActorKind::Agent))
            .principal("support", lan().with_actor_kind(ActorKind::Support))
            .principal("service", lan().with_actor_kind(ActorKind::Service))
            .user("lan", 0x1a, &[])
            .build()
            .await
            .unwrap();
        ok(&app, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        let home =
            text(&ok(&app, "POST", "/me/addresses", "lan", Some(address("1 A"))).await["id"]);
        for who in ["key", "agent", "support", "service"] {
            for (method, uri, body) in [
                ("GET", "/me".to_owned(), None),
                ("PATCH", "/me".to_owned(), Some(json!({"name": "X"}))),
                ("GET", "/me/addresses".to_owned(), None),
                ("POST", "/me/addresses".to_owned(), Some(address("2 A"))),
                ("GET", format!("/me/addresses/{home}"), None),
                ("PATCH", format!("/me/addresses/{home}"), Some(json!({"recipient_name": "X"}))),
                ("DELETE", format!("/me/addresses/{home}"), None),
            ] {
                let answer = refused(&app, method, &uri, who, body).await;
                assert_eq!(
                    (answer.0, answer.1.as_str()),
                    (403, "customers.own_session_required"),
                    "{who} {method} {uri}"
                );
            }
        }
        let nobody = app.get(&format!("{API}/me")).send().await.unwrap();
        assert_eq!(nobody.status_code(), StatusCode::UNAUTHORIZED);
        assert_eq!(ok(&app, "GET", "/me", "lan", None).await["name"], "Lan");
    })
    .await
    .unwrap();
}

/// Khách mới thuộc nút của website họ đang mở; tên miền không gắn nút nào thì thuộc nút gốc.
#[tokio::test]
async fn khach_moi_thuoc_nut_cua_website() {
    TestDatabase::run(async |test| {
        let north = OrgId::from_uuid(Uuid::now_v7());
        let app = builder(test)
            .tenant("acme")
            .domain_on("acme", "north.example.com", north)
            .user_in("acme", "lan", 0x1a, &[])
            .user_in("acme", "minh", 0x2b, &[])
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, acme.id()).await.unwrap();
        OrgTree::insert(&write, acme.id(), north, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let uri = format!("{API}/me");
        let here =
            app.patch(&uri).host("north.example.com").token("lan").json(json!({"name": "Lan"}));
        let here = here.send().await.unwrap();
        assert_eq!(here.status_code(), StatusCode::OK, "{}", here.text());
        ok(&app, "PATCH", "/me", "minh", Some(json!({"name": "Minh"}))).await;
        let rows: Vec<Customer> =
            acme.db().read().find::<Customer>().order_asc(Customer::NAME).all().await.unwrap();
        let units: Vec<Uuid> = rows.iter().map(|row| row.org_id).collect();
        assert_eq!(units, [north.as_uuid(), root.as_uuid()]);
    })
    .await
    .unwrap();
}
