//! Hàng luật cấm khuyến mại do cửa hàng khai: chặn lúc soạn, lúc bật, lúc áp; theo cây tổ chức; qua tách, gộp khách.
use autoxide_kernel::access::Principal;

use super::*;

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

fn uri(org: Uuid) -> String {
    format!("/promotions/settings/{org}")
}

fn entry(reason: &str, kind: &str, id: &str) -> Value {
    json!({"reason": reason, "kind": kind, "id": id})
}

/// `who` khai ở nút `org`, giữ phần thương nhân.
async fn restrict(app: &TestApp, who: &str, org: Uuid, goods: Value) -> Value {
    let own = json!({"seller_name": "Cửa hàng Ví Dụ", "seller_address": "1 Đường Ví Dụ", "seller_phone": "+842800000000",
        "area": "Toàn quốc", "restricted_goods": goods});
    ok(app, who, "PUT", &uri(org), Some(own)).await
}

async fn category(store: &TestApp, name: &str, parent: Option<&str>) -> String {
    let body = json!({"parent_id": parent, "translations": [{"locale": "vi", "name": name}]});
    id(&ok(store, "boss", "POST", "/catalog/categories", Some(body)).await)
}

/// Vé số nằm ở danh mục con của danh mục bị khai.
struct Shop {
    store: Store,
    tickets: String,
    /// (sản phẩm, biến thể).
    ticket: (String, String),
    pan: String,
    /// Combo một vé, một chảo.
    set: String,
}

async fn shop(test: &TestDatabase) -> Shop {
    let store = store(test).await;
    let tickets = category(&store, "Vé số", None).await;
    let inner = category(&store, "Vé số cào", Some(&tickets)).await;
    let ticket = store.goods_with("VE", 100_000, json!({"category_ids": [inner]})).await;
    let pan = store.goods("CHAO", 200_000).await;
    let body = json!({"kind": "bundle", "translations": [{"locale": "vi", "name": "Bộ"}], "variants": [{"sku": "BO", "price": {"amount_minor": 250_000}}]});
    let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
    let (product, set) = (id(&made), id(&made["variants"][0]));
    let inside = json!({"components": [{"variant_id": ticket.1, "quantity": 1}, {"variant_id": pan, "quantity": 1}]});
    ok(
        &store,
        "boss",
        "PUT",
        &format!("/catalog/products/{product}/variants/{set}/components"),
        Some(inside),
    )
    .await;
    ok(&store, "boss", "POST", &format!("/catalog/products/{product}/put-on-sale"), None).await;
    Shop { store, tickets, ticket, pan, set }
}

async fn off(store: &Store, lines: &[(&str, i64)]) -> i64 {
    minor(&store.tries(lines, json!({})).await, "discount_minor")
}

/// Khai cả danh mục: hàng ở danh mục con, và combo có một món như vậy, không được giảm, không được tặng, không làm ra quà. Rút lời khai thì lại được.
#[tokio::test]
async fn khai_roi_thi_khong_khoan_nao_ap_vao() {
    TestDatabase::run(async |test| {
        let Shop { store, tickets, ticket: (_, ticket), pan, set } = shop(test).await;
        let org = root(&store).as_uuid();
        store.runs(json!({})).await;
        assert_eq!(off(&store, &[(&ticket, 1), (&pan, 1), (&set, 1)]).await, 55_000);
        restrict(&store, "boss", org, json!([entry("lottery", "category", &tickets)])).await;
        assert_eq!(off(&store, &[(&ticket, 1), (&pan, 1), (&set, 1)]).await, 20_000);
        // Đơn thật cũng vậy.
        let order = store.guest_buys(&[(&ticket, 1), (&pan, 1)], json!({})).await;
        assert_eq!(minor(&store.seen(&order).await["amounts"], "discount_minor"), 20_000);
        // Mua 2 tặng 1: vé là món rẻ nhất nhưng không được tặng, cũng không được đếm cho đủ ba món.
        let gift = json!({"title": "Mua 2 tặng 1", "priority": 1, "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 2, "get_quantity": 1}});
        store.runs(gift).await;
        assert_eq!(off(&store, &[(&ticket, 1), (&pan, 2)]).await, 40_000);
        restrict(&store, "boss", org, json!([])).await;
        assert!(off(&store, &[(&ticket, 1), (&pan, 2)]).await >= 100_000);
    })
    .await
    .unwrap();
}

/// Nêu đích danh hàng đã khai thì không soạn, không sửa thành như vậy được; chương trình soạn trước lời khai thì không bật được. Loại nó ra thì được.
#[tokio::test]
async fn khong_soan_khong_bat_duoc() {
    TestDatabase::run(async |test| {
        let Shop { store, tickets, ticket: (product, ticket), pan, set } = shop(test).await;
        let org = root(&store).as_uuid();
        let one = |kind: &str, id: &str| json!([{"kind": kind, "id": id}]);
        let named = [("category", &tickets), ("product", &product), ("variant", &ticket), ("variant", &set)];
        let mut before = Vec::new();
        for (kind, target) in named {
            before.push(store.drafts(json!({"include": one(kind, target)})).await);
        }
        restrict(&store, "boss", org, json!([entry("lottery", "category", &tickets)])).await;
        for made in &before {
            let answer = refused(&store, "boss", "POST", &format!("/promotions/programs/{made}/activate"), None, (409, "promotions.not_ready")).await;
            assert_eq!(problems(&answer), ["program:goods_not_promotable"]);
        }
        for (kind, target) in named {
            let body = json!({"org_id": org, "program": plan(json!({"include": one(kind, target)}))});
            let answer = refused(&store, "boss", "POST", "/promotions/programs", Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), ["include.0.id:goods_not_promotable"], "{kind}");
            let gift = json!({"include": one("variant", &pan), "gifts": one(kind, target),
                "benefit": {"kind": "buy_get", "percent": null, "buy_quantity": 1, "get_quantity": 1}});
            let body = json!({"org_id": org, "program": plan(gift)});
            let answer = refused(&store, "boss", "POST", "/promotions/programs", Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), ["gifts.0.id:goods_not_promotable"], "{kind}");
            let without = json!({"include": one(kind, target), "exclude": one(kind, target)});
            store.runs(without).await;
        }
        // Đang bị loại ra mà sửa thành được nêu thì cũng là nêu mới.
        let without = store.drafts(json!({"exclude": one("product", &product)})).await;
        let plain = store.drafts(json!({"include": one("variant", &pan)})).await;
        for made in [without, plain] {
            let body = json!({"program": plan(json!({"include": one("product", &product)}))});
            let answer = refused(&store, "boss", "PUT", &format!("/promotions/programs/{made}"), Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), ["include.0.id:goods_not_promotable"]);
        }
    })
    .await
    .unwrap();
}

/// Chỉ khai một biến thể: sản phẩm vẫn nêu được, biến thể kia vẫn được giảm.
#[tokio::test]
async fn khai_rieng_mot_bien_the() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let org = root(&store).as_uuid();
        let body = json!({"kind": "service", "tax_category": "vat.standard_reducible", "translations": [{"locale": "vi", "name": "Bia"}],
            "options": [{"code": "do", "names": {"vi": "Độ"}, "values": [{"code": "5", "names": {"vi": "5"}}, {"code": "18", "names": {"vi": "18"}}]}],
            "variants": [{"sku": "BIA5", "options": {"do": "5"}, "price": {"amount_minor": 100_000}}, {"sku": "BIA18", "options": {"do": "18"}, "price": {"amount_minor": 100_000}}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        ok(&store, "boss", "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
        let of = |sku: &str| {
            let all = made["variants"].as_array().unwrap();
            id(all.iter().find(|one| one["sku"] == json!(sku)).unwrap())
        };
        let (light, strong) = (of("BIA5"), of("BIA18"));
        restrict(&store, "boss", org, json!([entry("strong_beer", "variant", &strong)])).await;
        store.runs(json!({"include": [{"kind": "product", "id": id(&made)}]})).await;
        assert_eq!(off(&store, &[(&light, 1), (&strong, 1)]).await, 10_000);
        assert_eq!(off(&store, &[(&strong, 1)]).await, 0);
    })
    .await
    .unwrap();
}

/// Lời khai: loại phải có trong gói luật, thứ được khai phải có thật; không nhắc tới thì giữ nguyên, `[]` mới là rút; lời khai của nút trên cộng vào và nút dưới không gỡ được.
#[tokio::test]
async fn loi_khai_trong_cai_dat() {
    TestDatabase::run(async |test| {
        let Shop { store, tickets, pan, .. } = shop(test).await;
        let tree = Tree::planned().plant(&store.default_tenant()).await;
        let (top, below) = (tree.root.as_uuid(), tree.a.as_uuid());
        let wrong = json!({"restricted_goods": [entry("beer", "variant", &pan), entry("lottery", "shelf", &pan)]});
        let answer = refused(&store, "boss", "PUT", &uri(top), Some(wrong), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["restricted_goods.0.reason:choice", "restricted_goods.1.kind:choice"]);
        let gone = Uuid::now_v7().to_string();
        let wrong = json!({"restricted_goods": [entry("lottery", "category", &tickets), entry("lottery", "product", &gone)]});
        let answer = refused(&store, "boss", "PUT", &uri(top), Some(wrong), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["restricted_goods.1.id:not_found"]);

        let lottery = entry("lottery", "category", &tickets);
        let seen = restrict(&store, "boss", top, json!([lottery, lottery])).await;
        assert_eq!(seen["own"]["restricted_goods"], json!([lottery]));
        let kinds: Vec<_> = seen["restricted_kinds"].as_array().unwrap().iter().map(|one| text(&one["code"])).collect();
        assert!(["strong_beer", "lottery", "alcohol"].iter().all(|code| kinds.contains(&(*code).to_owned())), "{kinds:?}");
        // Client cũ không biết trường này.
        settle_in(&store, top, json!({"max_codes": 2})).await;
        assert_eq!(get(&store, &uri(top)).await["own"]["restricted_goods"], json!([lottery]));
        let beer = entry("strong_beer", "variant", &pan);
        let seen = ok(&store, "boss", "PUT", &uri(below), Some(json!({"restricted_goods": [beer]}))).await;
        assert_eq!(seen["effective"]["restricted_goods"], json!([lottery, beer]));
        let seen = ok(&store, "boss", "PUT", &uri(below), Some(json!({"restricted_goods": []}))).await;
        assert_eq!((&seen["own"]["restricted_goods"], &seen["effective"]["restricted_goods"]), (&json!([]), &json!([lottery])));
    })
    .await
    .unwrap();
}

/// Một người khai hàng cấm đúng lúc người khác lưu cài đặt mà không nhắc tới nó: lời khai không mất, dù ai xong trước.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn khai_dong_thoi_khong_mat() {
    TestDatabase::run(async |test| {
        let Shop { store, tickets, .. } = shop(test).await;
        let org = root(&store).as_uuid();
        let goods = json!([entry("lottery", "category", &tickets)]);
        for codes in 0..8 {
            restrict(&store, "boss", org, json!([])).await;
            tokio::join!(
                async {
                    ok(&store, "boss", "PUT", &uri(org), Some(json!({"restricted_goods": goods})))
                        .await
                },
                async {
                    ok(&store, "boss", "PUT", &uri(org), Some(json!({"max_codes": codes}))).await
                },
                async {
                    ok(&store, "boss", "PUT", &uri(org), Some(json!({"max_percent": "20"}))).await
                },
            );
            assert_eq!(get(&store, &uri(org)).await["own"]["restricted_goods"], goods);
        }
    })
    .await
    .unwrap();
}

/// Nút gốc khai, tách chi nhánh khi chương trình đang chạy: khách mới vẫn bị chặn. Khách mới khai thêm rồi gộp về: phần tự khai còn, bản chép thì theo nút gốc; và lời khai của chi nhánh đi theo
/// hàng của nó khi bán ở nút gốc.
#[tokio::test]
async fn loi_khai_qua_tach_va_gop() {
    TestDatabase::run(async |test| {
        let app = builder(test).tenant("acme").placement("spare").principal_in("acme", "boss", boss());
        let app = app.publish_users().build().await.unwrap();
        app.clock().set(at(OPENING));
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned().plant(&acme).await;
        let (top, branch) = (tree.root.as_uuid(), tree.a.as_uuid());
        let service = json!({"kind": "service"});
        let cares = category(&app, "Khám chữa bệnh", None).await;
        let care = json!({"kind": "service", "category_ids": [cares]});
        let (_, clinic) = goods_at(&app, "KHAM", 100_000, Some(tree.a), care).await;
        let (_, class) = goods_at(&app, "HOC", 100_000, Some(tree.a), service).await;
        let of_top = entry("public_healthcare", "category", &cares);
        let of_branch = entry("public_education", "variant", &class);
        restrict(&app, "boss", top, json!([of_top])).await;
        runs_at(&app, branch, json!({})).await;
        let off = async |who: &str, org: Uuid| {
            let lines = json!([{"variant_id": clinic, "quantity": 1}, {"variant_id": class, "quantity": 1}]);
            let body = json!({"org_id": org, "lines": lines});
            minor(&ok(&app, who, "POST", "/promotions/evaluate", Some(body)).await, "discount_minor")
        };
        assert_eq!(off("boss", branch).await, 10_000);

        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        drain(&app).await;
        assert_eq!(off("north", branch).await, 10_000);
        let goods = json!([of_top, of_branch]);
        let own = json!({"restricted_goods": goods});
        let seen = ok(&app, "north", "PUT", &uri(branch), Some(own)).await;
        assert_eq!(seen["effective"]["restricted_goods"].as_array().unwrap().len(), 2, "{seen}");
        assert_eq!(off("north", branch).await, 0);

        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        drain(&app).await;
        assert_eq!(off("boss", branch).await, 0);
        // Bán ở nút gốc, chương trình của nút gốc: hàng của chi nhánh vẫn mang lời khai của chi nhánh.
        restrict(&app, "boss", top, json!([])).await;
        runs_at(&app, top, json!({"title": "Toàn hệ thống"})).await;
        assert_eq!(off("boss", top).await, 0);
        ok(&app, "boss", "PUT", &uri(branch), Some(json!({"restricted_goods": [of_branch]}))).await;
        assert_eq!(off("boss", top).await, 10_000);
    })
    .await
    .unwrap();
}

/// Bản chép xuống khách mới không ở lại khi gộp về: nút gốc rút lời khai thì chi nhánh hết bị chặn.
#[tokio::test]
async fn ban_chep_loi_khai_bo_khi_gop_ve() {
    TestDatabase::run(async |test| {
        let app =
            builder(test).tenant("acme").placement("spare").principal_in("acme", "boss", boss());
        let app = app.publish_users().build().await.unwrap();
        app.clock().set(at(OPENING));
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned().plant(&acme).await;
        let (top, branch) = (tree.root.as_uuid(), tree.a.as_uuid());
        let cares = category(&app, "Khám chữa bệnh", None).await;
        let said = json!([entry("public_healthcare", "category", &cares)]);
        restrict(&app, "boss", top, said.clone()).await;
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        drain(&app).await;
        let seen = ok(&app, "north", "GET", &uri(branch), None).await;
        assert_eq!(seen["effective"]["restricted_goods"], said);
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        drain(&app).await;
        assert_eq!(get(&app, &uri(branch)).await["own"]["restricted_goods"], json!([]));
        restrict(&app, "boss", top, json!([])).await;
        assert_eq!(get(&app, &uri(branch)).await["effective"]["restricted_goods"], json!([]));
    })
    .await
    .unwrap();
}

/// Máy chủ không theo luật Việt Nam thì không chặn gì và không nêu loại nào.
#[tokio::test]
async fn khong_theo_goi_luat_thi_khong_chan() {
    TestDatabase::run(async |test| {
        let app = people(builder(test).setting("APP_PROMOTIONS_LAW_PACK", "none"));
        let store = stock_up(app.build().await.unwrap()).await;
        let pan = store.goods("CHAO", 100_000).await;
        let seen = restrict(
            &store,
            "boss",
            root(&store).as_uuid(),
            json!([entry("lottery", "variant", &pan)]),
        )
        .await;
        assert_eq!(seen["restricted_kinds"], json!([]));
        store.runs(json!({"include": [{"kind": "variant", "id": pan}]})).await;
        assert_eq!(off(&store, &[(&pan, 1)]).await, 10_000);
    })
    .await
    .unwrap();
}
