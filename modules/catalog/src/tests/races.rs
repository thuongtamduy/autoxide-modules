//! Lệnh ghi đồng thời: điều kiện bán và khoá.

use std::time::Duration as Wait;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::time::Duration;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::Variant;
use crate::price_spans::tests::every_write::exact;
use crate::rules::tests::World;
use crate::tests::categories::category;
use crate::tests::{id, ok, send, simple};
use crate::versions::entity::Version;

/// Hàng ĐANG bán được chuyển sang danh mục con của một danh mục có nhóm, đúng lúc người khác rút nhóm của danh mục cha. Hai lệnh phải
/// lần lượt: lệnh sửa giữ khoá các danh mục TRÊN danh mục nó vào, không thì lệnh rút nhóm không thấy hàng này và hàng đang bán không còn nhóm nhãn nào.
///
/// Test giữ khoá dòng bản đã đăng để lệnh sửa dừng SAU khi đã xét điều kiện, TRƯỚC khi commit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chuyen_danh_muc_cung_luc_rut_nhom() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let first = world.grouped("Một", &["label-other"]).await;
        let above = world.grouped("Hai", &["label-other"]).await;
        let below = category(app, "Hai con", Some(&above)).await;
        let made = world.selling("Hộp", &[&first]).await;
        world.work().await;
        world.go(app.clock().now() + Duration::from_mins(5));
        let tenant = app.default_tenant();
        let hold = tenant.db().begin_write().await.unwrap();
        let target: Uuid = id(&made).parse().unwrap();
        hold.find::<Version>()
            .filter(Version::TARGET_ID.eq(target))
            .for_update()
            .all()
            .await
            .unwrap();
        let product = format!("/products/{}", id(&made));
        let change =
            json!({"category_ids": [below], "translations": [{"locale": "vi", "name": "Hộp mới"}]});
        let groups = format!("/categories/{above}/rule-groups");
        let moving = send(app, "ada", "PATCH", &product, "*", Some(change));
        let taking = async {
            tokio::time::sleep(Wait::from_millis(700)).await;
            send(app, "ada", "PUT", &groups, "*", Some(json!({"groups": []}))).await
        };
        let release = async {
            tokio::time::sleep(Wait::from_millis(1_800)).await;
            hold.rollback().await.unwrap();
        };
        let (moved, taken, ()) = tokio::join!(moving, taking, release);
        let report = world.readiness(&made).await;
        assert_eq!(
            (world.status(&made).await.as_str(), &report["missing"]),
            ("active", &json!([])),
            "sửa hàng: {} {}; rút nhóm: {} {}",
            moved.0,
            moved.1["code"],
            taken.0,
            taken.1["code"]
        );
    })
    .await
    .unwrap();
}

/// Hàng đang bán nằm trong HAI danh mục có nhóm; hai người cùng lúc rút nhóm, mỗi người một danh mục. Khoá riêng từng
/// danh mục thì mỗi lệnh thấy danh mục kia còn nhóm và cả hai được nhận; nên cả cây chung một khoá.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_nguoi_cung_rut_nhom() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let mut lost = Vec::new();
        for round in 0..12 {
            let one = world.grouped(&format!("Một {round}"), &["label-other"]).await;
            let two = world.grouped(&format!("Hai {round}"), &["label-other"]).await;
            let made = world.selling(&format!("H{round}"), &[&one, &two]).await;
            let none = || Some(json!({"groups": []}));
            let (of_one, of_two) = (
                format!("/categories/{one}/rule-groups"),
                format!("/categories/{two}/rule-groups"),
            );
            let (first, second) = tokio::join!(
                send(app, "ada", "PUT", &of_one, "*", none()),
                send(app, "ada", "PUT", &of_two, "*", none()),
            );
            let missing = world.readiness(&made).await["missing"].clone();
            if missing != json!([]) {
                lost.push(format!("vòng {round}: {} và {}", first.0, second.0));
            }
        }
        assert_eq!(lost, Vec::<String>::new(), "hàng đang bán không còn nhóm nhãn nào");
    })
    .await
    .unwrap();
}

/// Nhiều lệnh trái chiều cùng lúc: đổi giá hàng loạt, sửa giá, mở / ngừng bán, đặt món combo, ẩn / gỡ ẩn, dời danh mục, rút nhóm, quy tắc, giấy tờ, job. Không lệnh nào
/// hỏng 5xx (kẹt khoá không được chạy lại), và xong thì bảng giá khớp hàm tính giá.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ghi_chen_nhau() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let shelf = world.grouped("Kệ", &["label-other"]).await;
        let child = category(app, "Kệ con", Some(&shelf)).await;
        let other = world.grouped("Khác", &["label-other"]).await;
        world.rule(json!({"kind": "document", "document_kind": "giay", "reason": "x", "category_id": other})).await;
        let mut goods = Vec::new();
        for n in 0..4 {
            goods.push(world.selling(&format!("H{n}"), &[&child]).await);
        }
        let mut set = simple("Bộ", "BO");
        set["kind"] = json!("bundle");
        let set = ok(app, "POST", "/products", Some(set)).await;
        let slot = format!("/products/{}/variants/{}/components", id(&set), id(&set["variants"][0]));
        let of = |n: usize| goods[n % 4]["variants"][0]["id"].clone();
        ok(app, "PUT", &slot, Some(json!({"components": [{"variant_id": of(0)}]}))).await;
        ok(app, "POST", &format!("/products/{}/put-on-sale", id(&set)), None).await;
        let paper = json!({"kind": "giay", "number": "1", "issuer": "x", "product_ids": goods.iter().map(id).collect::<Vec<_>>()});
        let paper = id(&ok(app, "POST", "/documents", Some(paper)).await);
        let mut failed = Vec::new();
        for round in 0..30_usize {
            let one = |n: usize| format!("/products/{}", id(&goods[n % 4]));
            let price = |n: usize| format!("{}/variants/{}/price", one(n), of(n).as_str().unwrap());
            let mut items: Vec<Value> = (0..4).map(|n| json!({"variant_id": of(n), "amount_minor": 1000 + round * 10 + n})).collect();
            items.push(json!({"variant_id": set["variants"][0]["id"], "amount_minor": 5000 + round}));
            if round % 2 == 0 {
                items.reverse();
            }
            let soon = app.clock().now() + Duration::from_secs(30);
            let run = |method: &'static str, uri: String, body: Option<Value>| async move {
                let (status, answer) = send(app, "ada", method, &uri, "*", body).await;
                (method, uri, status.as_u16(), answer)
            };
            let parts = json!({"components": [{"variant_id": of(round)}, {"variant_id": of(round + 1)}]});
            let into = if round % 2 == 0 { json!([other, child]) } else { json!([child]) };
            let sale = if round % 3 == 0 { "stop-selling" } else { "put-on-sale" };
            let rule = json!({"kind": "min_age", "years": 18, "reason": "x", "category_id": child});
            let complaint = crate::restrictions::tests::complaint();
            let done = tokio::join!(
                run("POST", "/price-changes".into(), Some(json!({"items": items}))),
                run("POST", "/price-changes".into(), Some(json!({"items": [items[round % 5], items[(round + 2) % 5]], "ends_at": soon}))),
                run("PUT", price(round), Some(json!({"amount_minor": 700 + round}))),
                run("POST", format!("{}/{sale}", one(round + 1)), None),
                run("PUT", slot.clone(), Some(parts)),
                run("PATCH", one(round), Some(json!({"category_ids": into}))),
                run("POST", format!("/categories/{child}/move"), Some(json!({"parent_id": if round % 2 == 0 { &other } else { &shelf }}))),
                run("PUT", format!("/categories/{shelf}/rule-groups"), Some(json!({"groups": if round % 2 == 0 { json!([]) } else { json!(["label-other"]) }}))),
                run("POST", "/rules".into(), Some(rule)),
                run("PATCH", format!("/documents/{paper}"), Some(json!({"note": format!("{round}"), "remove_product_ids": [id(&goods[round % 4])]}))),
                run("POST", format!("{}/restrictions", one(round + 3)), Some(complaint)),
                app.run_jobs(),
            );
            let all = [done.0, done.1, done.2, done.3, done.4, done.5, done.6, done.7, done.8, done.9, done.10];
            for (method, uri, status, answer) in all {
                if status >= 500 {
                    failed.push(format!("vòng {round} {method} {uri}: {status} {}", answer["code"]));
                }
                if uri.ends_with("/restrictions") && status < 300 {
                    crate::restrictions::tests::lift(app, &answer["data"]).await;
                }
            }
            world.go(app.clock().now() + Duration::from_mins(1));
            let _: &TestApp = app;
        }
        assert_eq!(failed, Vec::<String>::new());
        world.work().await;
        exact(&app.default_tenant(), "sau khi ghi chen nhau").await;
    })
    .await
    .unwrap();
}

/// Khách vừa tách ra: danh mục chép sang chưa có bản đã đăng nào. Người quản trị sửa tên đúng lúc event đang ghi bản đầu. Lệnh sửa không
/// được hỏng, và bản "đang công khai" phải là tên đang hiện.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ghi_ban_dau_cung_luc_sua_danh_muc() {
    TestDatabase::run(async |test| {
        let app = crate::tests::app(test).await;
        let tenant = app.default_tenant();
        let mut ids = Vec::new();
        for n in 0..25 {
            ids.push(category(&app, &format!("Loại {n}"), None).await);
        }
        let mut wrong = Vec::new();
        for round in 0..4 {
            let clean = tenant.db().begin_write().await.unwrap();
            clean.delete::<Version>().exec().await.unwrap();
            clean.commit().await.unwrap();
            let edits = async {
                for (n, one) in ids.iter().enumerate() {
                    let name = format!("Loại {n} lần {round}");
                    let body = json!({"translations": [{"locale": "vi", "name": name}]});
                    let done =
                        send(&app, "ada", "PATCH", &format!("/categories/{one}"), "*", Some(body))
                            .await;
                    if !done.0.is_success() {
                        wrong.push(format!("vòng {round} sửa {n}: {} {}", done.0, done.1["code"]));
                    }
                }
            };
            let (kept, ()) = tokio::join!(crate::versions::keep_arrived(&tenant), edits);
            if let Err(error) = kept {
                wrong.push(format!("vòng {round}, event: {error}"));
                crate::versions::keep_arrived(&tenant).await.unwrap();
            }
            for one in &ids {
                let now = ok(&app, "GET", &format!("/categories/{one}"), None).await;
                let list = ok(&app, "GET", &format!("/categories/{one}/versions"), None).await;
                let open = list
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["shown_to"].is_null())
                    .unwrap()
                    .clone();
                let uri = format!("/categories/{one}/versions/{}", open["id"].as_str().unwrap());
                let open = ok(&app, "GET", &uri, None).await;
                let shown = &open["content"]["texts"]["vi"]["name"];
                let name = &now["translations"][0]["name"];
                if shown != name {
                    wrong.push(format!(
                        "vòng {round}: đang hiện {name}, bản đang công khai {shown}"
                    ));
                }
            }
        }
        assert_eq!(wrong, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Xoá hàng, xoá và dời danh mục, đổi tên hãng: chen với lệnh đổi giá hàng loạt, sửa hàng, ghi bản đã đăng. Database báo kẹt khoá thì lệnh chạy lại, không
/// trả 5xx cho người dùng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn xoa_va_doi_danh_muc_chen_voi_lenh_khac() {
    TestDatabase::run(async |test| {
        let app = crate::tests::app(test).await;
        let app = &app;
        let mut failed = Vec::new();
        for round in 0..15_usize {
            let brand = ok(app, "POST", "/brands", Some(json!({"name": format!("Hãng {round}")}))).await;
            let top = category(app, &format!("Trên {round}"), None).await;
            let (one, two) = (
                category(app, &format!("Một {round}"), Some(&top)).await,
                category(app, &format!("Hai {round}"), Some(&top)).await,
            );
            let mut goods = Vec::new();
            for n in 0..3 {
                let mut body = simple(&format!("H{round}-{n}"), &format!("H{round}-{n}"));
                body["category_ids"] = json!([one, two]);
                body["brand_id"] = brand["id"].clone();
                goods.push(crate::tests::on_sale(app, "ada", body).await);
            }
            let prices = |goods: Vec<&Value>| {
                let items = goods.iter().map(|one| json!({"variant_id": one["variants"][0]["id"], "amount_minor": 1000 + round}));
                Some(json!({"items": items.collect::<Vec<_>>()}))
            };
            let run = |method: &'static str, uri: String, body: Option<Value>| async move {
                let (status, answer) = send(app, "ada", method, &uri, "*", body).await;
                (method, uri, status.as_u16(), answer)
            };
            let at = |n: usize| format!("/products/{}", id(&goods[n]));
            let done = tokio::join!(
                run("DELETE", at(0), None),
                run("DELETE", at(1), None),
                run("POST", "/price-changes".into(), prices(goods.iter().collect())),
                run("POST", "/price-changes".into(), prices(goods.iter().rev().collect())),
                run("PATCH", format!("/brands/{}", id(&brand)), Some(json!({"name": format!("Hãng mới {round}")}))),
                run("POST", format!("/categories/{one}/move"), Some(json!({"parent_id": two}))),
                run("POST", format!("/categories/{two}/move"), Some(json!({"parent_id": one}))),
                run("DELETE", format!("/categories/{two}"), None),
                run("PATCH", at(2), Some(json!({"category_ids": [two, one]}))),
                app.run_jobs(),
            );
            for (method, uri, status, answer) in
                [done.0, done.1, done.2, done.3, done.4, done.5, done.6, done.7, done.8]
            {
                if status >= 500 {
                    failed.push(format!("vòng {round} {method} {uri}: {status} {}", answer["code"]));
                }
            }
        }
        assert_eq!(failed, Vec::<String>::new());
        while app.deliver_events().await.unwrap() + app.run_jobs().await.unwrap() > 0 {}
        exact(&app.default_tenant(), "sau khi ghi chen nhau").await;
    })
    .await
    .unwrap();
}

/// Xoá hẳn một sản phẩm khoá nhiều biến thể. Bên khác đang giữ chúng theo thứ tự ngược lại (tin tồn kho kể lại, chẳng hạn) thì một bên phải làm lại: người xoá
/// không nhận 5xx. Chưa kịp kẹt vì máy chậm thì test vẫn đạt, không đỏ oan.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn xoa_han_gap_ben_giu_khoa_nguoc_thu_tu() {
    TestDatabase::run(async |test| {
        let app = crate::tests::app(test).await;
        let tenant = app.default_tenant();
        for reversed in [false, true] {
            let names = |code: &str| json!({"code": code, "names": {"vi": code}});
            let variant = |code: &str| json!({"sku": format!("{code}-{reversed}"), "options": {"co": code}, "price": {"amount_minor": 1000}});
            let body = json!({"kind": "physical", "translations": [{"locale": "vi", "name": format!("H {reversed}")}],
                "options": [{"code": "co", "names": {"vi": "Cỡ"}, "values": [names("a"), names("b")]}],
                "variants": [variant("a"), variant("b")]});
            let made = ok(&app, "POST", "/products", Some(body)).await;
            let mut ids: Vec<Uuid> = made["variants"].as_array().unwrap().iter().map(|one| id(one).parse().unwrap()).collect();
            ids.sort();
            if reversed {
                ids.reverse();
            }
            let uri = format!("/products/{}", id(&made));
            ok(&app, "DELETE", &uri, None).await;
            let hold = tenant.db().begin_write().await.unwrap();
            let lock = async |id: Uuid| {
                let find = hold.find::<Variant>().only_deleted().filter(Variant::ID.eq(id));
                find.for_update().all().await.map(|rows| rows.len())
            };
            assert_eq!(lock(ids[0]).await.unwrap(), 1);
            let trash = format!("/trash{uri}");
            let purge = send(&app, "ada", "DELETE", &trash, "*", None);
            let other = async {
                tokio::time::sleep(Wait::from_millis(400)).await;
                // Database có thể chọn huỷ bên này thay cho lệnh xoá.
                let _ = lock(ids[1]).await;
            };
            let mut purge = std::pin::pin!(purge);
            let early = tokio::select! {
                answer = &mut purge => Some(answer),
                () = other => None,
            };
            hold.rollback().await.unwrap();
            let (status, answer) = match early {
                Some(answer) => answer,
                None => purge.await,
            };
            assert_eq!(status.as_u16(), 204, "{answer}");
        }
    })
    .await
    .unwrap();
}
