//! Những chỗ một lần kiểm độc lập đã phá được: mỗi test là một ví dụ phản chứng của nó.

use autoxide_kernel::access::Scope;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::time::Timestamp;

use super::customers::kit::events;
use super::*;
use crate::entity::{Contact, Customer, CustomerLabel, Label, Note};

async fn merge(app: &TestApp, who: &str, to: &str, from: &str, extra: Value) -> (u16, Value) {
    let mut body = json!({"source_id": from, "source_version": "*"});
    body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let sent = app.post(&format!("{API}/{to}/merge")).token(who).header("if-match", "*");
    let answer = sent.json(body).send().await.unwrap();
    (answer.status_code().as_u16(), answer.json())
}

async fn made(app: &TestApp, what: &str, body: Value) -> String {
    text(&ok(app, "POST", what, "boss", Some(body)).await["id"])
}

async fn put(app: &TestApp, what: &str, id: &str, who: &[&str]) {
    let members = format!("/{what}/{id}/members");
    ok(app, "POST", &members, "boss", Some(json!({ "add": who }))).await;
}

async fn version(app: &TestApp, uri: &str, who: &str) -> Value {
    ok(app, "GET", uri, who, None).await["version"].clone()
}

async fn held(app: &TestApp) -> Vec<Contact> {
    app.default_tenant().db().read_latest().find().all().await.unwrap()
}

/// Gốc, `north`, Nam.
async fn units(app: &TestApp, north: OrgId) -> [OrgId; 2] {
    let south = OrgId::from_uuid(Uuid::now_v7());
    let tenant = app.default_tenant();
    let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
    for unit in [north, south] {
        OrgTree::insert(&write, tenant.id(), unit, root, 8).await.unwrap();
    }
    write.commit().await.unwrap();
    [root, south]
}

/// Gộp hai người khác nhóm là đổi giá của một người, dù gộp chiều nào, lấy nhóm của ai.
#[tokio::test]
async fn gop_khong_phai_duong_vong_de_doi_nhom() {
    TestDatabase::run(async |test| {
        let clerk = ["customers.read", "customers.merge"];
        let app =
            builder(test).user("boss", 1, &ALL).user("clerk", 2, &clerk).build().await.unwrap();
        let [retail, wholesale, none, other] = [
            customer(&app, "boss", json!({"name": "A"})).await,
            customer(&app, "boss", json!({"name": "B"})).await,
            customer(&app, "boss", json!({"name": "C"})).await,
            customer(&app, "boss", json!({"name": "D"})).await,
        ];
        for (name, who) in [("Lẻ", &retail), ("Sỉ", &wholesale)] {
            let group = made(&app, "/groups", json!({ "name": name })).await;
            put(&app, "groups", &group, &[who.as_str()]).await;
        }
        for (to, from, extra) in [
            (&retail, &wholesale, json!({"take": ["group_id"]})),
            (&wholesale, &retail, json!({})),
            (&none, &wholesale, json!({})),
            (&wholesale, &none, json!({})),
        ] {
            let (status, answer) = merge(&app, "clerk", to, from, extra).await;
            assert_eq!((status, &answer["code"]), (403, &json!("permission_denied")));
        }
        // Cùng nhóm (ở đây cùng không có nhóm) thì quyền gộp là đủ.
        assert_eq!(merge(&app, "clerk", &none, &other, json!({})).await.0, 200);
        assert_eq!(merge(&app, "boss", &none, &wholesale, json!({})).await.0, 200);
    })
    .await
    .unwrap();
}

/// Người lạ gõ trước số của Ada: nhân viên và file nhập vẫn thêm được Ada thật, và Ada thật giữ số đó.
#[tokio::test]
async fn so_tu_go_khong_chan_duoc_nhan_vien() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let typed = json!({"name": "Ada", "phone": "0912345678", "email": "bob@example.com"});
        let lan = ok(&app, "PATCH", "/me", "lan", Some(typed)).await;
        let real = json!({"name": "Ada that", "phone": "0912345678"});
        let ada = ok(&app, "POST", "", "boss", Some(real.clone())).await;
        assert_eq!(ada["possible_duplicate"], json!(false));
        // Chạy thử không lấy của ai; nhập thật thì có, và nhập lại thì thấy đã có.
        let file = |dry: bool| {
            json!({"csv": "name,email\nBob,bob@example.com", "source": "Sổ cũ", "dry_run": dry})
        };
        for (dry, added) in [(true, 1), (false, 1), (false, 0)] {
            let outcome = ok(&app, "POST", "/import", "boss", Some(file(dry))).await;
            assert_eq!(outcome["added"], json!(added), "{dry}");
        }
        let holding = held(&app).await;
        let lan_id = uuid(&text(&lan["id"]));
        assert!(holding.len() == 2 && holding.iter().all(|row| row.customer_id != lan_id && !row.self_typed));
        let suspect = ok(&app, "GET", &format!("/{lan_id}"), "boss", None).await;
        assert_eq!(suspect["possible_duplicate"], json!(true));
        // Người mua không thấy gì khác, kể cả phiên bản; gõ lại vẫn không lấy lại được số, và nhân viên thứ hai thì bị chặn.
        assert_eq!(ok(&app, "GET", "/me", "lan", None).await, lan);
        ok(&app, "PATCH", "/me", "lan", Some(json!({"phone": ""}))).await;
        ok(&app, "PATCH", "/me", "lan", Some(json!({"phone": "0912345678"}))).await;
        assert!(held(&app).await.iter().all(|row| row.customer_id != lan_id));
        assert_eq!(refused(&app, "POST", "", "boss", Some(real)).await.1, "customers.phone_taken");
    })
    .await
    .unwrap();
}

/// Nhân viên chỉ sửa tên hồ sơ của một tài khoản thì email ở đó vẫn là tự gõ; gõ lại email cho họ thì đã là lời của nhân viên.
#[tokio::test]
async fn sua_ten_khong_xac_nhan_email() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let typed = json!({"name": "Lan", "email": "ada@example.com"});
        let lan = text(&ok(&app, "PATCH", "/me", "lan", Some(typed)).await["id"]);
        ok(&app, "PATCH", &format!("/{lan}"), "boss", Some(json!({"name": "Lan B"}))).await;
        customer(&app, "boss", json!({"name": "Ada", "email": "ada@example.com"})).await;
        let own = Some(json!({"email": "lan@example.com"}));
        ok(&app, "PATCH", &format!("/{lan}"), "boss", own).await;
        let again = json!({"name": "X", "email": "lan@example.com"});
        assert_eq!(refused(&app, "POST", "", "boss", Some(again)).await.1, "customers.email_taken");
    })
    .await
    .unwrap();
}

/// Gộp có xác nhận là nói hai hồ sơ của một người, không phải số tự gõ là của họ: số vẫn chưa kiểm, nhân viên phải nói riêng.
#[tokio::test]
async fn gop_co_xac_nhan_thi_so_van_chua_kiem() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let typed = json!({"name": "Lan", "phone": "0912345678"});
        let lan = text(&ok(&app, "PATCH", "/me", "lan", Some(typed)).await["id"]);
        let guest = customer(&app, "boss", json!({"name": "Lan"})).await;
        let verified = json!({"account_verified": true});
        assert_eq!(merge(&app, "boss", &lan, &guest, verified).await.0, 200);
        let uri = format!("/{lan}");
        let shown = ok(&app, "GET", &uri, "boss", None).await;
        assert_eq!(shown["unchecked"], json!(["phone"]));
        let version = text(&shown["version"]);
        let checked = Some(json!({"checked": ["phone"]}));
        let (_, answer) = call_at(&app, "PATCH", &uri, "boss", checked, Some(&version)).await;
        assert_eq!(answer["data"]["unchecked"], json!([]));
        let other = json!({"name": "X", "phone": "0912345678"});
        assert_eq!(refused(&app, "POST", "", "boss", Some(other)).await.1, "customers.phone_taken");
    })
    .await
    .unwrap();
}

/// Đổi tên nhãn trong lúc người khác đang xoá nó với phiên bản cũ: hai lệnh không cùng thành công. Dòng nhãn không còn khách không làm lệnh lặp mãi.
#[tokio::test]
async fn xoa_nhan_dang_doi_ten() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let mut marked = Vec::new();
        for n in 0..12 {
            marked.push(customer(&app, "boss", json!({"name": format!("K{n}")})).await);
        }
        let label = made(&app, "/labels", json!({"name": "V"})).await;
        put(&app, "labels", &label, &marked.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let uri = format!("/labels/{label}");
        let read = text(&version(&app, &uri, "boss").await);
        let rename = Some(json!({"name": "W"}));
        let (deleted, renamed) = tokio::join!(
            call_at(&app, "DELETE", &uri, "boss", None, Some(&read)),
            call_at(&app, "PATCH", &uri, "boss", rename, Some(&read)),
        );
        assert!(!(deleted.0.is_success() && renamed.0.is_success()), "{deleted:?} {renamed:?}");
        assert!(deleted.0.is_success() || renamed.0.is_success(), "{deleted:?} {renamed:?}");

        let label = made(&app, "/labels", json!({"name": "Z"})).await;
        let tenant = app.default_tenant();
        let orphan = CustomerLabel {
            tenant_id: TenantKey::new(tenant.id()),
            customer_id: Uuid::now_v7(),
            label_id: uuid(&label),
        };
        let write = tenant.db().begin_write().await.unwrap();
        write.insert(orphan).exec().await.unwrap();
        write.commit().await.unwrap();
        let uri = format!("/labels/{label}");
        let done = call(&app, "DELETE", &uri, "boss", None);
        let done = tokio::time::timeout(std::time::Duration::from_secs(20), done).await.unwrap();
        assert_eq!(done.0, StatusCode::NO_CONTENT);
    })
    .await
    .unwrap();
}

/// Quyền ghi hay gộp một mình không đọc được hồ sơ qua câu trả lời của lệnh ghi.
#[tokio::test]
async fn quyen_ghi_khong_phai_quyen_doc() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .user("boss", 1, &ALL)
            .user("writer", 5, &["customers.write"])
            .user("merger", 6, &["customers.merge"])
            .build()
            .await
            .unwrap();
        let ada = customer(&app, "boss", json!({"name": "Ada"})).await;
        let bob = customer(&app, "boss", json!({"name": "Bob"})).await;
        let home = made(&app, &format!("/{ada}/addresses"), address("1 A")).await;
        for uri in [format!("/{ada}"), format!("/{ada}/addresses/{home}")] {
            let denied = refused(&app, "PATCH", &uri, "writer", Some(json!({}))).await;
            assert_eq!((denied.0, denied.1.as_str()), (403, "permission_denied"));
        }
        assert_eq!(merge(&app, "merger", &ada, &bob, json!({})).await.0, 403);
        // Lệnh không đổi gì thì không đổi phiên bản, không ghi event.
        let before = events(&app, "customers_events").await.len();
        for uri in [format!("/{ada}"), format!("/{ada}/addresses/{home}")] {
            let read = ok(&app, "GET", &uri, "boss", None).await;
            assert_eq!(ok(&app, "PATCH", &uri, "boss", Some(json!({}))).await, read);
        }
        assert_eq!(events(&app, "customers_events").await.len(), before);
    })
    .await
    .unwrap();
}

/// Xoá nhãn đổi phiên bản của mọi khách từng mang nó (năm khách, lô hai khách), không đụng khách khác.
#[tokio::test]
async fn xoa_nhan_doi_phien_ban_cua_khach() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let mut marked = Vec::new();
        for name in ["A", "B", "C", "D", "E"] {
            marked.push(customer(&app, "boss", json!({ "name": name })).await);
        }
        let other = customer(&app, "boss", json!({"name": "F"})).await;
        let label = made(&app, "/labels", json!({"name": "V"})).await;
        put(&app, "labels", &label, &marked.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let mut before = Vec::new();
        for id in &marked {
            before.push(version(&app, &format!("/{id}"), "boss").await);
        }
        let calm = version(&app, &format!("/{other}"), "boss").await;
        let uri = format!("/labels/{label}");
        assert_eq!(call(&app, "DELETE", &uri, "boss", None).await.0, StatusCode::NO_CONTENT);
        for (id, before) in marked.iter().zip(before) {
            let after = ok(&app, "GET", &format!("/{id}"), "boss", None).await;
            assert!(after["label_ids"] == json!([]) && after["version"] != before);
        }
        assert_eq!(version(&app, &format!("/{other}"), "boss").await, calm);
        assert!(rows::<Label>(&app).await.is_empty());
    })
    .await
    .unwrap();
}

/// Nhóm, nhãn không theo được sang hồ sơ còn lại thì lệnh gộp bị từ chối, không bỏ chúng đi trong im lặng. File xuất chỉ ghi tên trong phạm vi.
#[tokio::test]
async fn nhan_cua_nut_khac() {
    TestDatabase::run(async |test| {
        let north = OrgId::from_uuid(Uuid::now_v7());
        let all: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let app = builder(test).user("boss", 1, &ALL).member("north", 2, north, &all).build();
        let app = app.await.unwrap();
        let [root, south] = units(&app, north).await;
        let ada = customer(&app, "boss", json!({"name": "Ada", "org_id": north.as_uuid()})).await;
        let top = json!({"name": "TENGOC", "org_id": root.as_uuid()});
        let group = made(&app, "/groups", top.clone()).await;
        let label = made(&app, "/labels", top).await;
        put(&app, "groups", &group, &[&ada]).await;
        put(&app, "labels", &label, &[&ada]).await;
        for (who, named) in [("north", false), ("boss", true)] {
            let file = app.get(&format!("{API}/export")).token(who).send().await.unwrap().text();
            assert_eq!(file.contains("TENGOC"), named, "{file}");
            assert_eq!(file.contains(&group) && file.contains(&label), !named, "{file}");
        }
        for what in ["groups", "labels"] {
            let bob =
                customer(&app, "boss", json!({"name": "Bob", "org_id": south.as_uuid()})).await;
            let theirs = json!({"name": "Nam", "org_id": south.as_uuid()});
            let theirs = made(&app, &format!("/{what}"), theirs).await;
            put(&app, what, &theirs, &[&bob]).await;
            let (status, answer) =
                merge(&app, "boss", &ada, &bob, json!({"take": ["group_id"]})).await;
            assert_eq!((status, &answer["code"]), (409, &json!("customers.marks_out_of_reach")));
        }
    })
    .await
    .unwrap();
}

/// Gộp không vượt trần nhãn, ghi chú.
#[tokio::test]
async fn gop_giu_dung_muc_toi_da() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let a = customer(&app, "boss", json!({"name": "A"})).await;
        let b = customer(&app, "boss", json!({"name": "B"})).await;
        let tenant = app.default_tenant();
        let (key, now) = (|| TenantKey::new(tenant.id()), Timestamp::now());
        let write = tenant.db().begin_write().await.unwrap();
        for (who, count) in [(&a, 30), (&b, 21)] {
            for _ in 0..count {
                let id = Uuid::now_v7();
                let label = Label {
                    id,
                    tenant_id: key(),
                    org_id: tenant.id().as_uuid(),
                    name: id.to_string(),
                    name_key: id.to_string(),
                    created_at: now,
                    updated_at: now,
                };
                write.insert(label).exec().await.unwrap();
                let link = CustomerLabel { tenant_id: key(), customer_id: uuid(who), label_id: id };
                write.insert(link).exec().await.unwrap();
            }
        }
        write.commit().await.unwrap();
        let (status, answer) = merge(&app, "boss", &a, &b, json!({})).await;
        assert_eq!((status, &answer["code"]), (409, &json!("customers.too_many_labels")));

        let write = tenant.db().begin_write().await.unwrap();
        let links = write.delete::<CustomerLabel>();
        links.filter(CustomerLabel::CUSTOMER_ID.eq(uuid(&b))).exec().await.unwrap();
        for (who, count) in [(&a, 300), (&b, 201)] {
            let notes = (0..count).map(|_| Note {
                id: Uuid::now_v7(),
                tenant_id: key(),
                customer_id: uuid(who),
                body: "x".to_owned(),
                author_id: None,
                created_at: now,
                updated_at: now,
            });
            write.insert_many(notes).exec().await.unwrap();
        }
        write.commit().await.unwrap();
        let (status, answer) = merge(&app, "boss", &a, &b, json!({})).await;
        assert_eq!((status, &answer["code"]), (409, &json!("customers.too_many_notes")));
        assert_eq!(rows::<Customer>(&app).await.len(), 2);
    })
    .await
    .unwrap();
}

/// Cửa hàng chặn, gắn nhãn, đánh dấu nghi trùng: phiên bản người mua thấy đứng yên, nên họ không đoán được và lệnh sửa của họ không bị 412.
#[tokio::test]
async fn phien_ban_cua_nguoi_mua_khong_lo_viec_noi_bo() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let ada = customer(&app, "boss", json!({"name": "Ada", "email": "ada@example.com"})).await;
        let typed = json!({"name": "Lan", "email": "ada@example.com"});
        let me = ok(&app, "PATCH", "/me", "lan", Some(typed)).await;
        let lan = text(&me["id"]);
        let staff = version(&app, &format!("/{lan}"), "boss").await;
        ok(&app, "PATCH", &format!("/{lan}"), "boss", Some(json!({"status": "blocked"}))).await;
        let label = made(&app, "/labels", json!({"name": "V"})).await;
        put(&app, "labels", &label, &[&lan]).await;
        call(&app, "DELETE", &format!("/{ada}"), "boss", None).await;
        crate::duplicates::check(&app.default_tenant()).await.unwrap();
        assert_ne!(version(&app, &format!("/{lan}"), "boss").await, staff);
        assert_eq!(ok(&app, "GET", "/me", "lan", None).await, me);
        let (seen, change) = (text(&me["version"]), json!({"name": "Lan B"}));
        let (status, after) = call_at(&app, "PATCH", "/me", "lan", Some(change), Some(&seen)).await;
        assert_eq!(status, StatusCode::OK, "{after}");
        assert_ne!(after["data"]["version"], me["version"]);
    })
    .await
    .unwrap();
}

/// `{:?}` của mọi kiểu giữ dữ liệu của một người không in dữ liệu đó.
#[tokio::test]
async fn debug_khong_in_du_lieu_ca_nhan() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        customer(&app, "boss", json!({"name": "TENRIENG", "email": "rieng@example.com"})).await;
        let printed = format!("{:?} {:?}", rows::<Customer>(&app).await, held(&app).await);
        assert!(!printed.contains("TENRIENG") && !printed.contains("rieng@"), "{printed}");
    })
    .await
    .unwrap();
}
