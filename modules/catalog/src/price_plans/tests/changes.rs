//! Đổi giá hàng loạt, dừng giá, dữ liệu vào sai, tool MCP.

use autoxide_kernel::time::Duration;

use super::*;
use crate::prices::AMOUNT_MAX;
use crate::tests::problems;
use crate::tests::tools::{call, done};

#[tokio::test]
async fn hang_loat_theo_so_tien() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let (one, two) = (world.product("Một").await, world.product("Hai").await);
        world.change(json!({"items": [{"variant_id": variant(&two), "amount_minor": 50_000}]})).await;
        let both = |first: Value, second: Value| json!({"items": [first, second]});
        let item = |product: &Value, change: i64| json!({"variant_id": variant(product), "change_minor": change});
        world.go(at(9, 0));
        let done = world.change(both(item(&one, 10_000), item(&two, -10_000))).await;
        let rows: Vec<(i64, i64)> = done.as_array().unwrap().iter()
            .map(|row| (row["before_minor"].as_i64().unwrap(), row["amount_minor"].as_i64().unwrap()))
            .collect();
        assert_eq!(rows, [(100_000, 110_000), (50_000, 40_000)]);
        assert_eq!(done[0]["plan"], Value::Null);
        // Phiên bản của sản phẩm đổi: người đang sửa bản cũ nhận 412.
        let uri = format!("/products/{}", id(&one));
        let version = one["version"].as_str().unwrap();
        let (status, _) = send(app, "ada", "PATCH", &uri, version, Some(json!({"tax_category": "x"}))).await;
        assert_eq!(status.as_u16(), 412);
        // Dưới 0, tràn số: không dòng nào được ghi.
        for change in [-40_001, i64::MAX, i64::MIN, AMOUNT_MAX] {
            let body = both(item(&one, 1), item(&two, change));
            let answer = refused(app, "POST", "/price-changes", Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), ["items[1].change_minor:range"], "{change}");
        }
        // Giá không còn như người gửi đọc: nói giá nay là bao nhiêu, không ghi gì.
        let mut stale = item(&two, 1_000);
        stale["expected_minor"] = json!(50_000);
        let answer = refused(app, "POST", "/price-changes", Some(both(item(&one, 1), stale.clone())), (409, "catalog.price_moved")).await;
        assert_eq!(problems(&answer), ["items[1].expected_minor:changed"]);
        assert!(answer.to_string().contains("40000"), "{answer}");
        assert_eq!((world.pays(&one, None).await.amount, world.pays(&two, None).await.amount), (110_000, 40_000));
        stale["expected_minor"] = json!(40_000);
        world.change(json!({"items": [stale]})).await;
        assert_eq!(world.pays(&two, None).await.amount, 41_000);
        world.go(at(9, 1));
        // Giảm tạm thời: trừ vào giá lâu dài, không trừ chồng lên đợt đang chạy; một lô có cùng mã.
        let mut sale = both(item(&one, -10_000), item(&two, -1_000));
        sale["ends_at"] = json!(at(10, 0));
        let sale = world.change(sale).await;
        assert_eq!(sale[0]["plan"]["batch_id"], sale[1]["plan"]["batch_id"]);
        assert_eq!(world.pays(&one, None).await, paid(100_000, Some(110_000)));
        let mut next = both(item(&one, -20_000), item(&two, -2_000));
        (next["starts_at"], next["ends_at"]) = (json!(at(10, 0)), json!(at(11, 0)));
        assert_eq!(world.change(next).await[0]["amount_minor"], 90_000);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn du_lieu_vao_sai() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, pan) = (&world.app, world.product("Chảo").await);
        let item = json!({"variant_id": variant(&pan), "amount_minor": 1_000});
        let far = at(8, 0) + Duration::from_days(5 * 366 + 1);
        let gone = Uuid::now_v7();
        for (body, expected) in [
            (json!({"items": []}), "items:length"),
            (json!({"items": vec![item.clone(); 501]}), "items:length"),
            (json!({"items": [item, item]}), "items[1].variant_id:duplicate"),
            (json!({"items": [{"variant_id": variant(&pan)}]}), "items[0].amount_minor:required"),
            (json!({"items": [{"variant_id": variant(&pan), "amount_minor": 1, "change_minor": 1}]}), "items[0].amount_minor:required"),
            (json!({"items": [{"variant_id": variant(&pan), "amount_minor": -1}]}), "items[0].amount_minor:range"),
            (json!({"items": [{"variant_id": variant(&pan), "amount_minor": AMOUNT_MAX + 1}]}), "items[0].amount_minor:range"),
            (json!({"items": [{"variant_id": gone, "amount_minor": 1}]}), "items[0].variant_id:not_found"),
            (json!({"currency": "đồng", "items": [item]}), "currency:invalid"),
            (json!({"tax_included": false, "items": [item]}), "tax_included:required"),
            (json!({"starts_at": at(8, 0), "items": [item]}), "starts_at:past"),
            (json!({"starts_at": at(9, 0), "ends_at": at(9, 0), "items": [item]}), "ends_at:too_early"),
            (json!({"ends_at": at(7, 0), "items": [item]}), "ends_at:too_early"),
            (json!({"starts_at": far, "items": [item]}), "starts_at:range"),
            (json!({"price_list_id": gone, "items": [item]}), "price_list_id:not_found"),
        ] {
            let answer = refused(app, "POST", "/price-changes", Some(body.clone()), (422, "validation_failed")).await;
            assert_eq!(problems(&answer).first().map(String::as_str), Some(expected), "{body}");
        }
        for (ids, code) in [(vec![], 422), (vec![gone, gone], 422), (vec![gone], 404)] {
            let (status, _) = send(app, "ada", "POST", "/price-plans/stop", "*", Some(json!({"ids": ids}))).await;
            assert_eq!(status.as_u16(), code);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chong_gio_va_dung() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, pan) = (&world.app, world.product("Chảo").await);
        let sale = |org: Option<Uuid>, start: Option<Timestamp>, end: Option<Timestamp>| {
            json!({"org_id": org, "starts_at": start, "ends_at": end, "items": [{"variant_id": variant(&pan), "amount_minor": 70_000}]})
        };
        let planned = world.change(sale(None, Some(at(9, 0)), Some(at(10, 0)))).await;
        let refused_overlap = async |body: Value| {
            let answer = refused(app, "POST", "/price-changes", Some(body), (409, "catalog.price_plan_overlap")).await;
            assert_eq!(problems(&answer), ["items[0].variant_id:overlap"]);
        };
        for (start, end) in [(at(8, 30), at(9, 1)), (at(9, 59), at(11, 0)), (at(9, 10), at(9, 20)), (at(8, 30), at(12, 0))] {
            refused_overlap(sale(None, Some(start), Some(end))).await;
        }
        refused_overlap(sale(None, None, Some(at(9, 1)))).await;
        // Sát nhau, ở nút khác, hay giá lâu dài: được. Hai giá lâu dài cùng lúc bắt đầu: không.
        world.change(sale(None, Some(at(10, 0)), Some(at(11, 0)))).await;
        world.change(sale(None, None, Some(at(9, 0)))).await;
        world.change(sale(Some(world.tree.a.as_uuid()), Some(at(9, 0)), Some(at(10, 0)))).await;
        world.change(sale(None, Some(at(9, 0)), None)).await;
        refused_overlap(sale(None, Some(at(9, 0)), None)).await;
        // Bỏ trước khi bắt đầu: không vào sổ, chỗ đó trống lại.
        let stop = json!({"ids": [planned[0]["plan"]["id"]]});
        let stopped = ok(app, "POST", "/price-plans/stop", Some(stop)).await;
        assert_eq!(stopped["plans"][0]["state"], "cancelled");
        world.change(sale(None, Some(at(9, 0)), Some(at(9, 30)))).await;
        // Tối đa 20 giá chưa kết thúc mỗi chỗ.
        let mut full = 0;
        for hour in 0..24 {
            let start = at(12, 0) + Duration::from_hours(hour);
            let body = sale(None, Some(start), Some(start + Duration::from_mins(1)));
            let (status, answer) = send(app, "ada", "POST", "/price-changes", "*", Some(body)).await;
            if !status.is_success() {
                assert_eq!(answer["code"], "catalog.price_plans_full");
                full += 1;
            }
        }
        assert_eq!(full, 24 - 16);
    })
    .await
    .unwrap();
}

/// Hàng xoá hẳn thì giá riêng đi theo; sổ lịch sử ở lại.
#[tokio::test]
async fn xoa_hang_so_con_lai() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let draft = ok(app, "POST", "/products", Some(simple("Nháp", "NHAP"))).await;
        world
            .change(json!({"starts_at": at(9, 0), "items": [{"variant_id": variant(&draft), "amount_minor": 90_000}]}))
            .await;
        world.change(json!({"org_id": world.tree.a.as_uuid(), "items": [{"variant_id": variant(&draft), "amount_minor": 95_000}]})).await;
        let uri = format!("/products/{}", id(&draft));
        ok(app, "DELETE", &uri, None).await;
        // Trong thùng rác: job vẫn ghi sổ, khôi phục thì giá đúng.
        world.go(at(9, 30));
        world.work().await;
        let back = ok(app, "POST", &format!("/trash{uri}/restore"), None).await;
        assert_eq!(back["variants"][0]["prices"][0]["amount_minor"], 90_000);
        let before = world.history(&draft).await;
        assert_eq!(before.len(), 3);
        ok(app, "DELETE", &uri, None).await;
        ok(app, "DELETE", &format!("/trash{uri}"), None).await;
        assert_eq!(world.history(&draft).await, before);
        assert_eq!(ok(app, "GET", "/price-plans", None).await, json!([]));
        world.go(at(10, 0));
        world.work().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_nhu_rest() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let pan = world.product("Chảo").await;
        let store = world.app.mcp("store").await.unwrap();
        let (org, variant) = (world.tree.a1.as_uuid(), variant(&pan));
        let set = json!({"variant_id": variant, "amount_minor": 77_000, "org_id": org, "ends_at": at(9, 0)});
        let set = done(&store, "plan_price", set).await;
        let asked = json!({"product_id": pan["id"], "org_id": org});
        let asked = done(&store, "get_unit_prices", asked).await;
        assert_eq!(asked["variants"][0]["amount_minor"], 77_000);
        assert_eq!(world.pays(&pan, Some("a1")).await.amount, 77_000);
        let stopped = done(&store, "stop_price_plan", json!({"id": set["plan"]["id"]})).await;
        assert_eq!(stopped["state"], "ended");
        let listed = done(&store, "list_price_plans", json!({})).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 1);
        // Ngoài quyền: cửa hàng không đặt được giá niêm yết của hàng chung.
        let (error, answer) =
            call(&store, "plan_price", json!({"variant_id": variant, "amount_minor": 1})).await;
        assert!(error && answer.to_string().contains("not_found"), "{answer}");
        store.cancel().await.unwrap();
        assert_eq!(world.pays(&pan, None).await.amount, 100_000);
    })
    .await
    .unwrap();
}

/// Cộng tiền không đổi cách gồm thuế của giá; bảng giá khác cách gồm thuế thì không nhận.
#[tokio::test]
async fn cong_tien_giu_cach_gom_thue() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let pan = world.product("Chảo").await;
        let body = |tax: Option<bool>, item: Value| {
            let mut item = item;
            item["variant_id"] = json!(variant(&pan));
            json!({"currency": "USD", "tax_included": tax, "items": [item]})
        };
        world.change(body(Some(false), json!({"amount_minor": 1_000}))).await;
        world.change(body(None, json!({"change_minor": -100}))).await;
        let now = ok(&world.app, "GET", &format!("/products/{}", id(&pan)), None).await;
        let usd = &now["variants"][0]["prices"][0];
        assert_eq!((&usd["amount_minor"], &usd["tax_included"]), (&json!(900), &json!(false)));
        let list = ok(&world.app, "POST", "/price-lists", Some(json!({"name": "Sỉ"}))).await;
        let mut listed = body(Some(true), json!({"amount_minor": 500}));
        listed["price_list_id"] = list["id"].clone();
        for wrong in [body(Some(true), json!({"change_minor": 1})), listed] {
            let answer = refused(
                &world.app,
                "POST",
                "/price-changes",
                Some(wrong),
                (422, "validation_failed"),
            )
            .await;
            assert_eq!(problems(&answer), ["items[0].variant_id:tax_mismatch"]);
        }
    })
    .await
    .unwrap();
}

/// 500 món một lần: số câu mỗi món nhỏ và không tăng theo số giá đang có. Giá lâu dài bị thay thì có event nói nó đã hết.
#[tokio::test]
async fn hang_loat_it_cau() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let mut ids = Vec::new();
        for number in 0..20 {
            ids.push(variant(&world.product(&format!("M{number}")).await));
        }
        let body = |ids: &[Uuid], amount: i64| {
            let items = ids.iter().map(|id| json!({"variant_id": id, "amount_minor": amount}));
            json!({"org_id": world.tree.a.as_uuid(), "items": items.collect::<Vec<_>>()})
        };
        world.change(body(&ids, 90_000)).await;
        world.go(at(8, 10));
        let (_, one) = world.app.statements(world.change(body(&ids[..1], 80_000))).await;
        world.go(at(8, 20));
        let (_, all) = world.app.statements(world.change(body(&ids, 70_000))).await;
        // Mỗi món thêm nhiều nhất hai event (giá mới, giá cũ hết).
        assert!(all.len() <= one.len() + 19 * 2, "{} so với {}", all.len(), one.len());
        let active = ok(&world.app, "GET", "/price-plans?state=active", None).await;
        assert_eq!(active.as_array().unwrap().len(), 20);
    })
    .await
    .unwrap();
}

/// Bảng event của core, phần test cần đọc.
#[derive(autoxide_kernel::db::Record, Clone, Debug)]
#[record(table = "catalog_events", scope = tenant)]
struct Told {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: autoxide_kernel::db::TenantKey,
    name: String,
    actor_user_id: Option<Uuid>,
}

/// Nhật ký nói đúng ai đặt giá: người đặt với giá áp dụng ngay và giá bị nó thay, hệ thống khi lịch tới giờ.
#[tokio::test]
async fn event_mang_ten_nguoi_dat() {
    use autoxide_kernel::db::Queries as _;

    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let pan = world.product("Chảo").await;
        let named = async || {
            let tenant = world.app.default_tenant();
            let read = tenant.db().read_latest();
            let rows = read.find::<Told>().order_asc(Told::ID).all().await.unwrap();
            let rows = rows.into_iter().filter(|row| row.name == "catalog.price_plan_changed");
            rows.map(|row| row.actor_user_id.is_some()).collect::<Vec<bool>>()
        };
        let own = |amount: i64, starts_at: Option<Timestamp>| {
            let item = json!({"variant_id": variant(&pan), "amount_minor": amount});
            json!({"org_id": world.tree.a.as_uuid(), "starts_at": starts_at, "items": [item]})
        };
        world.change(own(90_000, None)).await;
        world.go(at(8, 1));
        world.change(own(91_000, None)).await;
        assert_eq!(named().await, [true, true, true], "đặt, thay (giá cũ hết, giá mới)");
        world.change(own(92_000, Some(at(9, 0)))).await;
        world.go(at(9, 0));
        world.work().await;
        assert_eq!(named().await[3..], [true, false, false], "hẹn là người, tới giờ là hệ thống");
    })
    .await
    .unwrap();
}
