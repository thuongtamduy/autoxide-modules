//! Ghi đồng thời: chống trùng email / số, hồ sơ đầu tiên của một tài khoản, gộp, địa chỉ mặc định, nhập file. Database quyết, không phải câu đọc trước.

use std::sync::Arc;

use super::*;
use crate::addresses::ADDRESSES_MAX;
use crate::entity::{Address, Contact, Customer, Merged, Note};

const AT_ONCE: usize = 6;

/// Chạy `AT_ONCE` lệnh cùng lúc, trả mã HTTP của từng lệnh.
async fn at_once<F, W>(app: &Arc<TestApp>, work: F) -> Vec<u16>
where
    F: Fn(Arc<TestApp>, usize) -> W,
    W: Future<Output = (StatusCode, Value)> + Send + 'static,
{
    let tasks: Vec<_> = (0..AT_ONCE).map(|index| tokio::spawn(work(app.clone(), index))).collect();
    let mut codes = Vec::new();
    for task in tasks {
        let (status, answer) = task.await.unwrap();
        assert!(status.as_u16() < 500, "{status:?} {answer}");
        codes.push(status.as_u16());
    }
    codes.sort_unstable();
    codes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_mot_email_chi_mot_nguoi_giu() {
    TestDatabase::run(async |test| {
        let app = Arc::new(shop(test).await);
        let codes = at_once(&app, |app, index| async move {
            let body = json!({"name": format!("N{index}"), "email": "one@example.com", "phone": format!("091234567{index}")});
            call(&app, "POST", "", "boss", Some(body)).await
        });
        let codes = codes.await;
        assert_eq!(codes.iter().filter(|code| **code == 201).count(), 1, "{codes:?}");
        assert!(codes.iter().all(|code| [201, 409].contains(code)), "{codes:?}");
        assert_eq!(rows::<Customer>(&app).await.len(), 1);
        let held: i64 = app.default_tenant().db().read_latest().find::<Contact>().count().await.unwrap();
        assert_eq!(held, 2, "a refused command holds nothing");
    })
    .await
    .unwrap();
}

/// Hai khách đổi email cho nhau cùng lúc, nhiều vòng: không ai giữ email mà hồ sơ không ghi, không email nào có hai người giữ.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn trao_email_cho_nhau_van_khop() {
    TestDatabase::run(async |test| {
        let app = Arc::new(shop(test).await);
        let mut ids = Vec::new();
        for name in ["a", "b"] {
            ids.push(customer(&app, "boss", json!({"name": name, "email": format!("{name}@example.com")})).await);
        }
        for _ in 0..4 {
            let ids = ids.clone();
            at_once(&app, move |app, index| {
                let uri = format!("/{}", ids[index % 2]);
                let email = ["a@example.com", "b@example.com", ""][index % 3];
                async move { call(&app, "PATCH", &uri, "boss", Some(json!({ "email": email }))).await }
            })
            .await;
        }
        let held: Vec<Contact> = app.default_tenant().db().read_latest().find().all().await.unwrap();
        for row in rows::<Customer>(&app).await {
            let own: Vec<&str> = held.iter().filter(|one| one.customer_id == row.id).map(|one| one.value.as_str()).collect();
            assert_eq!(own, row.email.iter().map(String::as_str).collect::<Vec<_>>());
            assert!(row.duplicate_since.is_none());
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mot_tai_khoan_mot_ho_so() {
    TestDatabase::run(async |test| {
        let app = Arc::new(shop(test).await);
        let codes = at_once(&app, |app, index| async move {
            call(
                &app,
                "PATCH",
                "/me",
                "lan",
                Some(json!({"name": format!("Lan {index}"), "email": "lan@example.com"})),
            )
            .await
        });
        assert_eq!(codes.await, [200; AT_ONCE]);
        let all = rows::<Customer>(&app).await;
        assert!(all.len() == 1 && all[0].duplicate_since.is_none());
    })
    .await
    .unwrap();
}

/// Mọi chiều gộp giữa ba hồ sơ, xen với lệnh thêm địa chỉ và ghi chú vào từng hồ sơ: không dòng con nào mồ côi, ID đã mất nào cũng tra ra hồ sơ còn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gop_cung_luc_khong_de_lai_dong_mo_coi() {
    TestDatabase::run(async |test| {
        let app = Arc::new(shop(test).await);
        let mut ids = Vec::new();
        for name in ["A", "B", "C"] {
            ids.push(customer(&app, "boss", json!({ "name": name })).await);
        }
        for _ in 0..3 {
            let ids = ids.clone();
            at_once(&app, move |app, index| {
                let (one, other) = (ids[index % 3].clone(), ids[(index + 1) % 3].clone());
                async move {
                    match index % 2 {
                        0 => {
                            let body = json!({"source_id": other, "source_version": "*"});
                            let request = app
                                .post(&format!("{API}/{one}/merge"))
                                .token("boss")
                                .header("if-match", "*");
                            let answer = request.json(body).send().await.unwrap();
                            (answer.status_code(), answer.json())
                        }
                        _ => {
                            call(
                                &app,
                                "POST",
                                &format!("/{one}/notes"),
                                "boss",
                                Some(json!({"body": "x"})),
                            )
                            .await;
                            call(
                                &app,
                                "POST",
                                &format!("/{one}/addresses"),
                                "boss",
                                Some(address("x")),
                            )
                            .await
                        }
                    }
                }
            })
            .await;
        }
        let left: Vec<Uuid> = rows::<Customer>(&app).await.iter().map(|row| row.id).collect();
        assert!(!left.is_empty());
        for row in rows::<Address>(&app).await {
            assert!(left.contains(&row.customer_id));
        }
        for row in rows::<Note>(&app).await {
            assert!(left.contains(&row.customer_id));
        }
        let gone = rows::<Merged>(&app).await;
        assert_eq!(gone.len() + left.len(), 3);
        assert!(gone.iter().all(|row| left.contains(&row.customer_id)));
        for customer in left {
            let own: Vec<Address> = rows::<Address>(&app)
                .await
                .into_iter()
                .filter(|row| row.customer_id == customer)
                .collect();
            assert!(own.iter().filter(|row| row.default_shipping).count() <= 1);
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dia_chi_dong_thoi_mot_mac_dinh_dung_tran() {
    TestDatabase::run(async |test| {
        let app = Arc::new(shop(test).await);
        ok(&app, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        let mut home = address("x");
        home["default_shipping"] = json!(true);
        let all = at_once(&app, move |app, _| {
            let home = home.clone();
            async move { call(&app, "POST", "/me/addresses", "lan", Some(home)).await }
        });
        assert_eq!(all.await, [201; AT_ONCE]);
        let first = rows::<Address>(&app).await;
        assert_eq!(first.iter().filter(|row| row.default_shipping).count(), 1);
        assert_eq!(first.iter().filter(|row| row.default_billing).count(), 1);
        // Còn đúng hai chỗ trống cho sáu lệnh.
        let more = (first.len()..ADDRESSES_MAX - 2).map(|_| Address {
            id: Uuid::now_v7(),
            default_shipping: false,
            default_billing: false,
            ..first[0].clone()
        });
        let write = app.default_tenant().db().begin_write().await.unwrap();
        write.insert_many(more).exec().await.unwrap();
        write.commit().await.unwrap();
        let codes = at_once(&app, |app, _| async move {
            call(&app, "POST", "/me/addresses", "lan", Some(address("y"))).await
        });
        assert_eq!(codes.await, [201, 201, 409, 409, 409, 409]);
        assert_eq!(rows::<Address>(&app).await.len(), ADDRESSES_MAX);
    })
    .await
    .unwrap();
}

/// Cùng một file gửi nhiều lần cùng lúc: mỗi người vào đúng một lần, không lệnh nào lỗi.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhap_cung_file_cung_luc() {
    TestDatabase::run(async |test| {
        let app = Arc::new(shop(test).await);
        let codes = at_once(&app, |app, index| async move {
            // Mỗi lần một thứ tự dòng khác nhau.
            let lines = (0..7)
                .map(|line| (line + index) % 7)
                .map(|n| format!("N{n},n{n}@example.com,091234567{n}"));
            let csv = format!("name,email,phone\n{}", lines.collect::<Vec<_>>().join("\n"));
            call(&app, "POST", "/import", "boss", Some(json!({"csv": csv, "source": "Test"}))).await
        });
        assert_eq!(codes.await, [200; AT_ONCE]);
        assert_eq!(rows::<Customer>(&app).await.len(), 7);
        let held: i64 =
            app.default_tenant().db().read_latest().find::<Contact>().count().await.unwrap();
        assert_eq!(held, 14);
    })
    .await
    .unwrap();
}

/// Xoá nhóm và đưa khách vào nhóm cùng lúc: không ai kẹt ở một nhóm không còn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn xoa_nhom_va_dua_khach_vao() {
    TestDatabase::run(async |test| {
        let app = Arc::new(shop(test).await);
        let ada = customer(&app, "boss", json!({"name": "Ada"})).await;
        for round in 0..4 {
            let made = |kind: &str| format!("/{kind}");
            let mut ids = Vec::new();
            for kind in ["groups", "labels"] {
                let body = json!({"name": format!("G{round}")});
                ids.push(format!(
                    "/{kind}/{}",
                    text(&ok(&app, "POST", &made(kind), "boss", Some(body)).await["id"])
                ));
            }
            let ada = ada.clone();
            at_once(&app, move |app, index| {
                let (uri, ada) = (ids[index % 2].clone(), ada.clone());
                async move {
                    if index < 2 {
                        call(&app, "DELETE", &uri, "boss", None).await
                    } else {
                        call(
                            &app,
                            "POST",
                            &format!("{uri}/members"),
                            "boss",
                            Some(json!({"add": [ada]})),
                        )
                        .await
                    }
                }
            })
            .await;
            let seen = ok(&app, "GET", "", "boss", None).await[0].clone();
            if let Some(group) = seen["group_id"].as_str() {
                ok(&app, "GET", &format!("/groups/{group}"), "boss", None).await;
                ok(
                    &app,
                    "POST",
                    &format!("/groups/{group}/members"),
                    "boss",
                    Some(json!({"remove": [seen["id"]]})),
                )
                .await;
            }
            for label in seen["label_ids"].as_array().unwrap() {
                ok(&app, "GET", &format!("/labels/{}", label.as_str().unwrap()), "boss", None)
                    .await;
            }
        }
    })
    .await
    .unwrap();
}
