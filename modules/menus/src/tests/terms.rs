//! Test của module `menus`: nhóm `terms` — mục trỏ tới chuyên mục / thẻ của `content` và `auto_children`.

use super::*;

/// Tạo term qua REST của `content` với token `token`; `texts` là `(ngôn ngữ, tên, slug)`. Trả id.
pub(super) async fn make_term(
    app: &TestApp,
    token: &str,
    kind: &str,
    parent: Option<&str>,
    texts: &[(&str, &str, &str)],
) -> String {
    let translations: Vec<Value> = texts
        .iter()
        .map(|(locale, name, slug)| json!({"locale": locale, "name": name, "slug": slug}))
        .collect();
    let answer = app
        .post("/api/v1/content/terms")
        .token(token)
        .json(json!({"kind": kind, "parent_id": parent, "translations": translations}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
    answer.json()["data"]["id"].as_str().unwrap().to_owned()
}

async fn patch_item(app: &TestApp, menu: &str, item: &str, body: Value) -> TestResponse {
    app.patch(&format!("/api/v1/menus/{menu}/items/{item}"))
        .token("ada")
        .header("if-match", "*")
        .json(body)
        .send()
        .await
        .unwrap()
}

pub(super) async fn public(app: &TestApp) -> Value {
    let answer = app.get("/api/v1/menus/public/header?locale=vi").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
    answer.json()["data"]["items"].clone()
}

/// Bài viết tiếng Việt đang đăng mang chuyên mục `term`: chuyên mục con chỉ tự hiện khi có bài như vậy.
pub(super) async fn live_post(app: &TestApp, token: &str, title: &str, term: &str) {
    let answer = app
        .post("/api/v1/content/entries")
        .token(token)
        .json(json!({"kind": "post", "locale": "vi", "title": title}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
    let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
    let answer = app
        .put(&format!("/api/v1/content/entries/{id}/terms"))
        .token(token)
        .header("if-match", "*")
        .json(json!({"term_ids": [term]}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
    let answer = app
        .post(&format!("/api/v1/content/entries/{id}/publish"))
        .token(token)
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
}

#[tokio::test]
async fn muc_tro_toi_chuyen_muc_va_the() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let cat = make_term(
            &app,
            "ada",
            "category",
            None,
            &[("vi", "Nhà bếp", "nha-bep"), ("en", "Kitchen", "kitchen")],
        )
        .await;
        let tag = make_term(&app, "ada", "tag", None, &[("vi", "Khuyến mại", "khuyen-mai")]).await;
        let english_only = make_term(&app, "ada", "tag", None, &[("en", "Sale", "sale")]).await;

        // Nhãn bỏ trống: công khai lấy tên term; `term_id` và `href` ra đúng.
        let a = add_item(&app, &menu, &v, json!({"term_id": cat})).await;
        assert_eq!(a.status_code(), StatusCode::CREATED, "{}", a.json());
        assert_eq!(a.json()["data"]["term_id"], cat);
        assert_eq!(a.json()["data"]["heading"], false);
        let item = a.json()["data"]["id"].as_str().unwrap().to_owned();
        let v = a.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        let b = add_item(&app, &menu, &v, json!({"label": "Giảm giá", "term_id": tag})).await;
        assert_eq!(b.status_code(), StatusCode::CREATED, "{}", b.json());
        let v = b.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        let items = public(&app).await;
        assert_eq!(shape(&items), "Nhà bếp,Giảm giá");
        assert_eq!(items[0]["href"], "/chuyen-muc/nha-bep");
        assert_eq!(items[0]["term_id"], cat);
        assert_eq!(items[1]["href"], "/the/khuyen-mai");

        // Term không có / chỉ có tên ở ngôn ngữ khác / gửi cùng đích khác: 422, không ghi gì.
        for (body, field, code) in [
            (json!({"term_id": Uuid::now_v7()}), "term_id", "not_found"),
            (json!({"term_id": english_only}), "term_id", "not_found"),
            (json!({"term_id": cat, "url": "/x"}), "term_id", "exclusive"),
            (json!({"term_id": cat, "entry_id": Uuid::now_v7()}), "term_id", "exclusive"),
        ] {
            let bad = add_item(&app, &menu, &v, body.clone()).await;
            assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert!(
                problem_fields(&bad.json()).contains(&(field.to_owned(), code.to_owned())),
                "{body}: {}",
                bad.json()
            );
        }
        // Mục thường vẫn cần nhãn.
        let no_label = add_item(&app, &menu, &v, json!({"url": "/x"})).await;
        assert_eq!(no_label.status_code(), StatusCode::UNPROCESSABLE_ENTITY);

        // Sửa: đổi sang thẻ (nhãn rỗng vẫn được vì mục còn trỏ tới term); đổi sang term lạ bị chặn.
        let changed = patch_item(&app, &menu, &item, json!({"term_id": tag, "label": ""})).await;
        assert_eq!(changed.status_code(), StatusCode::OK, "{}", changed.json());
        assert_eq!(changed.json()["data"]["term_id"], tag);
        assert_eq!(shape(&public(&app).await), "Khuyến mại,Giảm giá");
        let lost = patch_item(&app, &menu, &item, json!({"term_id": Uuid::now_v7()})).await;
        assert_eq!(lost.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let heading =
            patch_item(&app, &menu, &item, json!({"heading": true, "term_id": tag})).await;
        assert_eq!(heading.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        // Đổi sang mục nhóm bỏ term: nhãn bắt buộc.
        let to_url = patch_item(&app, &menu, &item, json!({"url": "/x"})).await;
        assert_eq!(
            to_url.status_code(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "nhãn rỗng cần đích là term"
        );

        // Xoá term: mục biến khỏi menu công khai, quản trị vẫn thấy (người sửa quyết định).
        let removed = app
            .delete(&format!("/api/v1/content/terms/{tag}"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT, "{}", removed.text());
        assert_eq!(shape(&public(&app).await), "");
        assert_eq!(read_menu(&app, &menu).await["items"].as_array().unwrap().len(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tu_liet_ke_chuyen_muc_con() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let cat =
            make_term(&app, "ada", "category", None, &[("vi", "Đồ gia dụng", "do-gia-dung")]).await;
        let mut kids = Vec::new();
        for (name, slug) in
            [("Nhà bếp", "nha-bep"), ("Phòng ngủ", "phong-ngu"), ("Phòng tắm", "phong-tam")]
        {
            let kid = make_term(&app, "ada", "category", Some(&cat), &[("vi", name, slug)]).await;
            live_post(&app, "ada", name, &kid).await;
            kids.push(kid);
        }
        // Con chỉ có tiếng Anh không lên menu tiếng Việt.
        make_term(&app, "ada", "category", Some(&cat), &[("en", "Garden", "garden")]).await;
        let tag = make_term(&app, "ada", "tag", None, &[("vi", "Mới", "moi")]).await;

        // Chỉ mục trỏ tới chuyên mục mới có `auto_children`; quá 50 là lỗi khoảng.
        for (body, code) in [
            (json!({"term_id": tag, "auto_children": 3}), "unsupported"),
            (json!({"label": "Link", "url": "/x", "auto_children": 3}), "unsupported"),
            (json!({"label": "Nhóm", "auto_children": 3}), "unsupported"),
            (json!({"term_id": cat, "auto_children": 51}), "range"),
        ] {
            let bad = add_item(&app, &menu, &v, body.clone()).await;
            assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert!(
                problem_fields(&bad.json())
                    .contains(&("auto_children".to_owned(), code.to_owned())),
                "{body}: {}",
                bad.json()
            );
        }
        let ok = add_item(&app, &menu, &v, json!({"term_id": cat, "auto_children": 2})).await;
        assert_eq!(ok.status_code(), StatusCode::CREATED, "{}", ok.json());
        assert_eq!(ok.json()["data"]["auto_children"], 2);
        let item = ok.json()["data"]["id"].as_str().unwrap().to_owned();
        let v = ok.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        // Một mục con làm tay trỏ tới chính chuyên mục con đầu: không lặp lại trong phần tự liệt kê.
        let manual = add_item(
            &app,
            &menu,
            &v,
            json!({"term_id": kids[0], "parent_id": item, "label": "Bếp (tay)"}),
        )
        .await;
        assert_eq!(manual.status_code(), StatusCode::CREATED, "{}", manual.json());

        let items = public(&app).await;
        // `auto_children: 2` là hai chuyên mục con đầu (Bếp, Phòng ngủ); Bếp đã có tay nên không lặp.
        assert_eq!(shape(&items), "Đồ gia dụng(Bếp (tay),Phòng ngủ)");
        assert_eq!(items[0]["children"][1]["href"], "/chuyen-muc/phong-ngu");
        assert_eq!(items[0]["children"][1]["term_id"], kids[1]);

        // Đổi số lượng, tắt (0), bật lại; đổi đích thì tự tắt.
        let one = patch_item(&app, &menu, &item, json!({"auto_children": 1})).await;
        assert_eq!(one.status_code(), StatusCode::OK, "{}", one.json());
        assert_eq!(
            shape(&public(&app).await),
            "Đồ gia dụng(Bếp (tay))",
            "con đầu đã có tay nên không lặp"
        );
        let off = patch_item(&app, &menu, &item, json!({"auto_children": 0})).await;
        assert!(off.json()["data"]["auto_children"].is_null());
        assert_eq!(shape(&public(&app).await), "Đồ gia dụng(Bếp (tay))");
        let on = patch_item(&app, &menu, &item, json!({"auto_children": 50})).await;
        assert_eq!(on.status_code(), StatusCode::OK);
        assert_eq!(shape(&public(&app).await), "Đồ gia dụng(Bếp (tay),Phòng ngủ,Phòng tắm)");
        let to_tag = patch_item(&app, &menu, &item, json!({"term_id": tag})).await;
        assert_eq!(to_tag.status_code(), StatusCode::OK, "{}", to_tag.json());
        assert!(to_tag.json()["data"]["auto_children"].is_null(), "đổi đích thì tắt");
        let on_tag = patch_item(&app, &menu, &item, json!({"auto_children": 2})).await;
        assert_eq!(on_tag.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        // Gửi lại đúng term đang có: giữ `auto_children`.
        let both =
            patch_item(&app, &menu, &item, json!({"term_id": cat, "auto_children": 2})).await;
        assert_eq!(both.status_code(), StatusCode::OK, "{}", both.json());
        let same =
            patch_item(&app, &menu, &item, json!({"term_id": cat, "label": "Gia dụng"})).await;
        assert_eq!(same.status_code(), StatusCode::OK, "{}", same.json());
        assert_eq!(same.json()["data"]["auto_children"], 2);
        // Đổi đích và đặt `auto_children` cùng lúc.
        let both =
            patch_item(&app, &menu, &item, json!({"term_id": cat, "auto_children": 2})).await;
        assert_eq!(both.status_code(), StatusCode::OK, "{}", both.json());
        assert_eq!(both.json()["data"]["auto_children"], 2);
    })
    .await
    .unwrap();
}

/// Mục tự liệt kê thêm một cấp: mục đã ở cấp cuối của menu thì không thêm.
#[tokio::test]
async fn tu_liet_ke_khong_vuot_cap_toi_da() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let cat = make_term(&app, "ada", "category", None, &[("vi", "Cha", "cha")]).await;
        let kid = make_term(&app, "ada", "category", Some(&cat), &[("vi", "Con", "con")]).await;
        live_post(&app, "ada", "Bài", &kid).await;
        let (a, v) = add_url(&app, &menu, &v, "Một", None).await;
        let (b, v) = add_url(&app, &menu, &v, "Hai", Some(&a)).await;
        // Cấp 3: còn chỗ cho một cấp tự liệt kê (cấp 4).
        let third =
            add_item(&app, &menu, &v, json!({"term_id": cat, "auto_children": 5, "parent_id": b}))
                .await;
        assert_eq!(third.status_code(), StatusCode::CREATED, "{}", third.json());
        assert_eq!(shape(&public(&app).await), "Một(Hai(Cha(Con)))");
        // Mục ở cấp 4 (cấp cuối) có `auto_children`: không thêm cấp 5.
        let third_id = third.json()["data"]["id"].as_str().unwrap().to_owned();
        let deepest = add_item(
            &app,
            &menu,
            "*",
            json!({"term_id": cat, "auto_children": 5, "parent_id": third_id}),
        )
        .await;
        assert_eq!(deepest.status_code(), StatusCode::CREATED, "{}", deepest.json());
        assert_eq!(shape(&public(&app).await), "Một(Hai(Cha(Cha,Con)))");
    })
    .await
    .unwrap();
}

/// Term của khách khác không gắn được, không hiện, kể cả khi biết id.
#[tokio::test]
async fn muc_menu_khong_thay_term_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .domain("shared", "shared.example.com")
            .domain("own", "own.example.com")
            .user_in("shared", "token-shared", ADA, &EDITOR)
            .user_in("own", "token-own", ADA, &EDITOR)
            .module(content::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        // Mỗi khách một menu `header` (mỗi vị trí chỉ một menu theo ngôn ngữ).
        let mut menus = std::collections::HashMap::new();
        for token in ["token-shared", "token-own"] {
            let (status, created) = create_menu(
                &app,
                token,
                json!({"name": "Menu", "location": "header", "locale": "vi"}),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            menus.insert(token, created["data"]["id"].as_str().unwrap().to_owned());
        }
        for (owner, other, other_host) in [
            ("token-shared", "token-own", "own.example.com"),
            ("token-own", "token-shared", "shared.example.com"),
        ] {
            let marker = format!("LEAK-{owner}");
            let term = make_term(&app, owner, "category", None, &[("vi", &marker, "chung")]).await;
            let child =
                make_term(&app, owner, "category", Some(&term), &[("vi", &marker, "con")]).await;
            live_post(&app, owner, "Bài", &child).await;
            // Khách kia trỏ thử vào term của khách này: bị từ chối.
            let menu = menus[other].clone();
            let attempt = app
                .post(&format!("/api/v1/menus/{menu}/items"))
                .token(other)
                .header("if-match", "*")
                .json(json!({"term_id": term, "auto_children": 5}))
                .send()
                .await
                .unwrap();
            assert_eq!(attempt.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
            assert!(
                !attempt.text().contains(&marker),
                "lộ tên term của khách kia: {}",
                attempt.text()
            );
            // Khách này tự đặt vào menu của mình: được, và khách kia không thấy gì ở menu công khai của mình.
            let mine_id = menus[owner].clone();
            let ok = app
                .post(&format!("/api/v1/menus/{mine_id}/items"))
                .token(owner)
                .header("if-match", "*")
                .json(json!({"term_id": term, "auto_children": 5}))
                .send()
                .await
                .unwrap();
            assert_eq!(ok.status_code(), StatusCode::CREATED, "{}", ok.json());
            let theirs = app
                .get("/api/v1/menus/public/header?locale=vi")
                .header("host", other_host)
                .send()
                .await
                .unwrap();
            assert!(!theirs.text().contains(&marker), "{other_host} thấy term của khách kia");
            let host = if owner == "token-own" { "own.example.com" } else { "shared.example.com" };
            let uri = "/api/v1/menus/public/header?locale=vi";
            let own = app.get(uri).header("host", host).send().await.unwrap();
            assert_eq!(shape(&own.json()["data"]["items"]), format!("{marker}({marker})"));
        }
    })
    .await
    .unwrap();
}

/// Dữ liệu term ghi bằng đường khác (không qua service) cũng không ra website khi chữ xấu: nhãn từ tên term đi
/// qua cùng bộ kiểm chữ như nhãn tay.
#[test]
fn ten_term_xau_khong_ra_cong_khai() {
    use crate::public::{Live, LiveTerm, publish};
    use crate::service::Node;
    let term = |name: &str| LiveTerm {
        id: Uuid::now_v7(),
        name: name.to_owned(),
        href: "/x".to_owned(),
        is_category: true,
    };
    let (good, bad) = (term("Tốt"), term("Xấu\u{202E}"));
    let item = |term: &LiveTerm| {
        let mut row = super::features::row("");
        row.url = None;
        row.term_id = Some(term.id);
        Node { item: row, children: Vec::new() }
    };
    let nodes = vec![item(&good), item(&bad)];
    let mut live = Live::default();
    live.terms.insert(good.id, good);
    live.terms.insert(bad.id, bad);
    let out = publish(nodes, &live, autoxide_kernel::time::Timestamp::now());
    assert_eq!(out.iter().map(|n| n.label.as_str()).collect::<Vec<_>>(), ["Tốt"]);
}

/// Kết quả `auto_children` của một mục không đổi khi mục khác trong menu xin nhiều hơn.
#[tokio::test]
async fn tu_liet_ke_khong_phu_thuoc_muc_khac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let cat = make_term(&app, "ada", "category", None, &[("vi", "Cha", "cha")]).await;
        let first = make_term(&app, "ada", "category", Some(&cat), &[("vi", "Một", "mot")]).await;
        let second = make_term(&app, "ada", "category", Some(&cat), &[("vi", "Hai", "hai")]).await;
        for (title, term) in [("Bài một", &first), ("Bài hai", &second)] {
            live_post(&app, "ada", title, term).await;
        }
        let a =
            add_item(&app, &menu, &v, json!({"term_id": cat, "auto_children": 1, "label": "A"}))
                .await;
        let a_id = a.json()["data"]["id"].as_str().unwrap().to_owned();
        let v = a.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        let hand =
            add_item(&app, &menu, &v, json!({"term_id": first, "parent_id": a_id, "label": "Tay"}))
                .await;
        assert_eq!(hand.status_code(), StatusCode::CREATED, "{}", hand.json());
        let v = hand.json()["data"]["menu_version"].as_str().unwrap().to_owned();
        assert_eq!(shape(&public(&app).await), "A(Tay)");
        let b =
            add_item(&app, &menu, &v, json!({"term_id": cat, "auto_children": 50, "label": "B"}))
                .await;
        assert_eq!(b.status_code(), StatusCode::CREATED);
        assert_eq!(shape(&public(&app).await), "A(Tay),B(Một,Hai)");
    })
    .await
    .unwrap();
}

/// Mục trỏ trang con: `href` là địa chỉ theo cây cha con của `content`.
#[tokio::test]
async fn muc_tro_trang_con_dung_duong_dan_cay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, v) = header_menu(&app).await;
        let parent = create_published_entry(&app, "Về chúng tôi").await;
        let child = app
            .post("/api/v1/content/entries")
            .token("ada")
            .json(json!({"kind": "page", "locale": "vi", "title": "Đội ngũ", "parent_id": parent}))
            .send()
            .await
            .unwrap();
        assert_eq!(child.status_code(), StatusCode::CREATED, "{}", child.json());
        let child =
            publish_entry(&app, child.json()["data"]["id"].as_str().unwrap().to_owned()).await;
        let added = add_item(&app, &menu, &v, json!({"entry_id": child})).await;
        assert_eq!(added.status_code(), StatusCode::CREATED, "{}", added.json());
        let items = public(&app).await;
        assert_eq!(items[0]["href"], "/ve-chung-toi/doi-ngu");
    })
    .await
    .unwrap();
}

/// Bọc `Content` thật và đếm số lần `menus` gọi hàm đọc chuyên mục con.
struct CountingContent {
    inner: Arc<dyn content::api::Content>,
    child_calls: std::sync::atomic::AtomicUsize,
}

#[autoxide_kernel::async_trait]
impl content::api::Content for CountingContent {
    async fn entry_exists(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        id: Uuid,
    ) -> Result<bool, autoxide_kernel::error::Error> {
        self.inner.entry_exists(tenant, id).await
    }

    async fn entry_unit(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        id: Uuid,
    ) -> Result<Option<Uuid>, autoxide_kernel::error::Error> {
        self.inner.entry_unit(tenant, id).await
    }

    async fn site(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        site: content::api::SiteChoice<'_>,
    ) -> Result<content::api::SiteScope, autoxide_kernel::error::Error> {
        self.inner.site(tenant, site).await
    }

    async fn published_entries(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<content::api::PublishedEntry>, autoxide_kernel::error::Error> {
        self.inner.published_entries(tenant, ids).await
    }

    async fn terms(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        ids: &[Uuid],
        locale: &str,
    ) -> Result<Vec<content::api::TermInfo>, autoxide_kernel::error::Error> {
        self.inner.terms(tenant, ids, locale).await
    }

    async fn children_of_categories_in(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        parent_ids: &[Uuid],
        locale: &str,
        limit_per_parent: u32,
        units: Option<&[Uuid]>,
    ) -> Result<Vec<content::api::TermInfo>, autoxide_kernel::error::Error> {
        self.child_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner
            .children_of_categories_in(tenant, parent_ids, locale, limit_per_parent, units)
            .await
    }
}

fn category_item(
    tenant: &autoxide_kernel::tenancy::TenantContext,
    term: &str,
) -> crate::entity::Item {
    let now = autoxide_kernel::time::Timestamp::now();
    crate::entity::Item {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        menu_id: Uuid::nil(),
        parent_id: None,
        position: 0,
        label: String::new(),
        url: None,
        entry_id: None,
        term_id: Some(Uuid::parse_str(term).unwrap()),
        catalog_kind: None,
        catalog_id: None,
        auto_children: Some(3),
        icon: None,
        highlight: None,
        badge_text: None,
        badge_tone: None,
        badge_from: None,
        badge_until: None,
        feature_title: None,
        feature_summary: None,
        feature_url: None,
        feature_file_id: None,
        created_at: now,
    }
}

/// Dựng menu công khai hỏi `content` chuyên mục con của mọi cha trong MỘT lần gọi, dù có 1 hay 30 mục `auto_children`
/// (đếm số lần gọi `children_of_categories` bằng bộ bọc ở trên; số truy vấn bên trong `content` có test riêng).
#[tokio::test]
async fn chuyen_muc_con_hoi_mot_lan_cho_moi_cha() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let content = app.api::<dyn content::api::Content>().unwrap();
        let mut items = Vec::new();
        for n in 0..30 {
            let (name, slug) = (format!("Cha {n}"), format!("cha-{n}"));
            let parent = make_term(&app, "ada", "category", None, &[("vi", &name, &slug)]).await;
            let (name, slug) = (format!("Con {n}"), format!("con-{n}"));
            let kid =
                make_term(&app, "ada", "category", Some(&parent), &[("vi", &name, &slug)]).await;
            live_post(&app, "ada", &name, &kid).await;
            items.push(category_item(&tenant, &parent));
        }
        let counting = CountingContent { inner: content, child_calls: Default::default() };
        let addresses = content::api::SiteAddresses::default();
        for count in [1, 30] {
            counting.child_calls.store(0, std::sync::atomic::Ordering::SeqCst);
            let live = crate::public::load_live(
                &counting,
                &tenant,
                &items[..count],
                "vi",
                None,
                &addresses,
            )
            .await
            .unwrap();
            assert_eq!(live.children.len(), count, "mỗi cha có đúng một con");
            assert_eq!(counting.child_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        }
    })
    .await
    .unwrap();
}
