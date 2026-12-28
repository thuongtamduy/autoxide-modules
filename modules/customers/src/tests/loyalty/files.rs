//! File của chương trình: xuất hội viên, xuất sổ điểm có bộ lọc; nhập số dư mang sang.

use autoxide_testkit::MemoryStorage;

use self::kit::Storage;
use super::*;

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

async fn with_files(test: &TestDatabase) -> Club {
    test.clock().set(at(OPENING));
    let app = builder(test).user("boss", 1, &ALL).publish_users();
    let app = app.user("reader", 2, &["customers.read"]);
    let app = app.provide::<dyn Storage>(Arc::new(MemoryStorage::new())).build().await.unwrap();
    let club = Club::over(app);
    club.clock().set(at(OPENING));
    ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(json!({})))).await;
    club
}

/// Các dòng của file, mỗi dòng theo tên cột.
async fn export(club: &Club, exporter: &str, filters: Value) -> Vec<BTreeMap<String, String>> {
    let body = json!({"exporter": exporter, "filters": filters});
    let made = ok(club, "POST", "/api/v1/kernel/exports", "boss", Some(body)).await;
    let own = format!("/api/v1/kernel/exports/{}", text(&made["id"]));
    settle(club).await;
    let done = ok(club, "GET", &own, "boss", None).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let file = club.get(&format!("{own}/download")).token("boss").send().await.unwrap().text();
    let mut lines = file.trim_start_matches('\u{feff}').lines();
    let cells = |line: &str| line.split(',').map(str::to_owned).collect::<Vec<_>>();
    let head = cells(lines.next().unwrap());
    lines.map(|line| head.iter().cloned().zip(cells(line)).collect()).collect()
}

fn column(rows: &[BTreeMap<String, String>], name: &str) -> Vec<String> {
    rows.iter().map(|row| row[name].clone()).collect()
}

#[tokio::test]
async fn xuat_co_bo_loc() {
    TestDatabase::run(async |test| {
        let club = with_files(test).await;
        let (ada, bob, cam) =
            (club.member("Ada").await, club.member("Bob").await, club.member("Cam").await);
        club.buys(ada, 1_000_000).await;
        club.gives(bob, 20).await;
        let (status, _) = call(&club, "DELETE", &format!("/{cam}/membership"), "boss", None).await;
        assert_eq!(status.as_u16(), 204);
        club.morning_of("2026-08-21").await;
        club.places(ada, &[goods(100_000)], 5).await.unwrap();
        let all = export(&club, "customers.members", json!({})).await;
        let mut points = column(&all, "points");
        points.sort();
        assert_eq!(points, ["20", "95"]);
        let shown = ok(&club, "GET", "/public/loyalty", "", None).await;
        let silver = json!({"tier_id": shown["tiers"][0]["tier_id"]});
        let silver = export(&club, "customers.members", silver).await;
        assert_eq!(
            (column(&silver, "customer_id"), column(&silver, "tier")),
            (vec![ada.to_string()], vec!["Bạc".to_owned()])
        );
        let elsewhere = json!({"org_id": Uuid::from_u128(5)});
        assert_eq!(export(&club, "customers.members", elsewhere).await.len(), 0);
        let kinds = async |filters: Value| {
            column(&export(&club, "customers.points", filters).await, "kind")
        };
        assert_eq!(kinds(json!({})).await.len(), 3);
        assert_eq!(kinds(json!({"customer_id": ada, "kind": "spend"})).await, ["spend"]);
        assert_eq!(kinds(json!({"from": "2026-08-21"})).await, ["spend"]);
        assert_eq!(kinds(json!({"to": "2026-08-20"})).await.len(), 2);
        let body = json!({"exporter": "customers.points"});
        let (status, _) = call(&club, "POST", "/api/v1/kernel/exports", "reader", Some(body)).await;
        assert_eq!(status.as_u16(), 403);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhap_so_du() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let made = async |name: &str, email: &str, phone: &str| {
            let body = json!({"name": name, "email": email, "phone": phone});
            uuid(&customer(&club, "boss", body).await)
        };
        let ada = made("Ada", "ada@example.com", "").await;
        let bob = made("Bob", "", "0912345678").await;
        let cam = made("Cam", "", "").await;
        club.enrol(ada).await;
        let send = |csv: &str, extra: Value| {
            let mut body =
                json!({"csv": csv, "key": "old-cards", "note": "Từ phần mềm cũ", "enrol": true, "ages_checked": true});
            body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            Some(body)
        };
        let uri = "/points/import";
        let wrong = format!(
            "customer,points\nada@example.com,0\nkhong@example.com,5\n{ada},7\n0912345678,abc"
        );
        let found = refused(&club, "POST", uri, "boss", send(&wrong, json!({}))).await;
        assert_eq!(
            found.2,
            [
                "lines.2.points:range",
                "lines.3.customer:not_found",
                "lines.4.customer:repeated",
                "lines.5.points:range"
            ]
        );
        let file = format!("customer,points\nada@example.com,10\n0912345678,20\n{cam},30");
        let not_in =
            refused(&club, "POST", uri, "boss", send(&file, json!({"enrol": false}))).await;
        assert_eq!(not_in.2, ["lines.3.customer:not_a_member", "lines.4.customer:not_a_member"]);
        for (extra, expected) in [
            (json!({"dry_run": true}), json!({"added": 3, "known": 0, "points": 60, "missed": []})),
            (json!({}), json!({"added": 3, "known": 0, "points": 60, "missed": []})),
            (json!({}), json!({"added": 0, "known": 3, "points": 0, "missed": []})),
        ] {
            assert_eq!(ok(&club, "POST", uri, "boss", send(&file, extra)).await, expected);
        }
        for (id, points) in [(ada, 10), (bob, 20), (cam, 30)] {
            assert_eq!(club.points(id).await, points);
        }
        // Tên file là của file này: file khác thì cộng tiếp, và khoá của lệnh điều chỉnh không đụng nó.
        ok(
            &club,
            "POST",
            uri,
            "boss",
            send(&format!("customer,points\n{ada},1"), json!({"key": "2"})),
        )
        .await;
        let body = json!({"key": "2", "points": 5, "reason": "other", "note": "x"});
        ok(&club, "POST", &format!("/{ada}/points"), "boss", Some(body)).await;
        assert_eq!(club.points(ada).await, 16);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Lỗi nào biết trước được thì chưa ai được cộng: chương trình đã ngừng mà file có người phải tham gia, dù người đó ở lô cuối.
#[tokio::test]
async fn nhap_so_du_loi_thi_chua_cong_cho_ai() {
    TestDatabase::run(async |test| {
        let club = open(test).await;
        let ended = Some(rules(json!({"ends_on": "2026-08-31"})));
        ok(&club, "POST", "/loyalty/versions", "boss", ended).await;
        let mut ids = Vec::new();
        for name in ["Ada", "Bob", "Cam"] {
            ids.push(club.member(name).await);
        }
        club.morning_of("2026-09-01").await;
        let members: String = ids.iter().map(|id| format!("\n{id},10")).collect();
        let late = customer(&club, "boss", json!({"name": "Dan"})).await;
        let send = async |csv: String| {
            let body =
                json!({"csv": csv, "key": "f", "note": "x", "enrol": true, "ages_checked": true});
            call(&club, "POST", "/points/import", "boss", Some(body)).await
        };
        let (status, body) = send(format!("customer,points{members}\n{late},10")).await;
        assert_eq!((status.as_u16(), &body["code"]), (409, &json!("customers.no_loyalty_program")));
        for id in &ids {
            assert_eq!(club.points(*id).await, 0);
        }
        // Người đã tham gia thì vẫn nhận được số dư.
        let (status, body) = send(format!("customer,points{members}")).await;
        assert_eq!((status.as_u16(), &body["data"]["added"]), (200, &json!(3)), "{body}");
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Khách bị xoá đúng lúc file đang được ghi: câu trả lời nói đúng ai được cộng, ai không; gửi lại không cộng hai lần.
#[tokio::test]
async fn nhap_so_du_trong_luc_khach_bi_xoa() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        for round in 0..6 {
            let mut ids = Vec::new();
            for name in ["Ada", "Bob", "Cam", "Dan", "Eve"] {
                ids.push(club.member(name).await);
            }
            let csv: String = ids.iter().map(|id| format!("\n{id},10")).collect();
            let csv = format!("customer,points{csv}");
            let body = json!({"csv": csv, "key": format!("f{round}"), "note": "x"});
            let uri = format!("/{}", ids[4]);
            let erased = autoxide_kernel::privacy::Subject::Contact(ids[4]);
            let gone = async {
                let subjects = club.modules().personal_data();
                subjects.subjects().erase(&club.here, &erased).await.unwrap();
            };
            let sent = call(&club, "POST", "/points/import", "boss", Some(body.clone()));
            let ((status, answer), ()) = tokio::join!(sent, gone);
            assert_eq!(call(&club, "GET", &uri, "boss", None).await.0.as_u16(), 404);
            let data = &answer["data"];
            match status.as_u16() {
                // Bị xoá trước lúc kiểm: cả file bị từ chối, chưa ai được cộng.
                422 => assert_eq!(club.points(ids[0]).await, 0),
                200 => {
                    let missed = data["missed"].as_array().unwrap();
                    let added = data["added"].as_u64().unwrap();
                    assert_eq!(added + u64::try_from(missed.len()).unwrap(), 5, "{answer}");
                    if let Some(one) = missed.first() {
                        let expected = json!({"line": 6, "customer_id": ids[4], "code": "customers.customer_not_found"});
                        assert_eq!(one, &expected);
                    }
                    for id in &ids[..4] {
                        assert_eq!(club.points(*id).await, 10);
                    }
                }
                other => panic!("{other} {answer}"),
            }
            club.audit().await;
        }
    })
    .await
    .unwrap();
}

/// Điều chỉnh tay: khoá gọi lại, không bớt quá số đang có, lý do bắt buộc.
#[tokio::test]
async fn dieu_chinh_tay() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let uri = format!("/{ada}/points");
        let body = |key: &str, points: i64| {
            Some(json!({"key": key, "points": points, "reason": "correction", "note": "Đếm lại"}))
        };
        let line = ok(&club, "POST", &uri, "boss", body("a", 50)).await;
        assert_eq!(
            (&line["kind"], &line["points"], &line["note"]),
            (&json!("adjust"), &json!(50), &json!("Đếm lại"))
        );
        assert_eq!(ok(&club, "POST", &uri, "boss", body("a", 50)).await["id"], line["id"]);
        assert_eq!(
            refused(&club, "POST", &uri, "boss", body("a", 51)).await.1,
            "customers.points_key_reused"
        );
        // Cùng khoá, cùng số điểm mà là việc khác: nói ra, không trả dòng của việc trước như thể đã ghi.
        for (field, value) in [("reason", "goodwill"), ("note", "Đền chuyến giao trễ")] {
            let mut other = body("a", 50).unwrap();
            other[field] = json!(value);
            let other = refused(&club, "POST", &uri, "boss", Some(other)).await;
            assert_eq!((other.0, other.1.as_str()), (409, "customers.points_key_reused"));
        }
        let many = refused(&club, "POST", &uri, "boss", body("b", -51)).await;
        assert_eq!((many.0, many.1.as_str()), (409, "customers.not_enough_points"));
        ok(&club, "POST", &uri, "boss", body("b", -50)).await;
        assert_eq!(club.points(ada).await, 0);
        let bad = json!({"key": "", "points": 0, "reason": "vì thích", "note": " "});
        let found = refused(&club, "POST", &uri, "boss", Some(bad)).await;
        assert_eq!((found.0, found.2.len()), (422, 4), "{found:?}");
        let bob = customer(&club, "boss", json!({"name": "Bob"})).await;
        let none = refused(&club, "POST", &format!("/{bob}/points"), "boss", body("c", 5)).await;
        assert_eq!((none.0, none.1.as_str()), (404, "customers.not_a_member"));
        club.audit().await;
    })
    .await
    .unwrap();
}
