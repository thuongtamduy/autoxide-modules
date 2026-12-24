//! Danh sách công khai lọc và đếm theo thuộc tính, theo tuỳ chọn.

use autoxide_testkit::http::StatusCode;

use super::*;
use crate::tests::public_names;

async fn names(app: &TestApp, attributes: &str) -> Vec<String> {
    public_names(app, &format!("/products?locale=vi&order=asc&attributes={attributes}")).await
}

/// Ba áo, một nháp; màu và cỡ là tuỳ chọn, chất liệu là thuộc tính.
async fn shop(app: &TestApp) {
    attribute(app, choice("Màu", &["Đỏ", "Xanh", "Tím"])).await;
    attribute(app, choice("Cỡ", &["S", "M", "L"])).await;
    attribute(app, choice("Chất liệu", &["Lụa", "Vải"])).await;
    let one = on_sale(app, "ada", shirt("Một", &[("do", "s", 1000), ("xanh", "m", 1000)])).await;
    let two = on_sale(app, "ada", shirt("Hai", &[("do", "m", 1000), ("do", "l", 0)])).await;
    let three = on_sale(app, "ada", shirt("Ba", &[("xanh", "s", 1000)])).await;
    let draft = ok(app, "POST", "/products", Some(shirt("Nháp", &[("do", "m", 1000)]))).await;
    for (product, value) in [(&one, "vai"), (&two, "vai"), (&three, "lua"), (&draft, "vai")] {
        set(app, &format!("/products/{}", id(product)), json!({"chat-lieu": value})).await;
    }
}

#[tokio::test]
async fn loc_va_dem() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        shop(&app).await;
        assert_eq!(names(&app, "").await, ["Một", "Hai", "Ba"]);
        assert_eq!(names(&app, "mau:do").await, ["Một", "Hai"]);
        assert_eq!(names(&app, "mau:do,xanh;chat-lieu:lua").await, ["Ba"]);
        // Một biến thể phải vừa đỏ vừa M: áo "Một" có đỏ S và xanh M nên không khớp.
        assert_eq!(names(&app, "mau:do;co:m").await, ["Hai"]);
        // Cỡ L của áo "Hai" đang tắt.
        assert_eq!(names(&app, "co:l").await, Vec::<String>::new());
        assert_eq!(names(&app, "mau:tim").await, Vec::<String>::new());

        let all = filters(&app, "").await;
        assert_eq!((&all["total"], &all["capped"]), (&json!(3), &json!(false)));
        // Tím không áo nào có, L chỉ có ở biến thể tắt: không hiện.
        assert_eq!(counted(&all, "mau"), ["do=2", "xanh=2"]);
        assert_eq!(counted(&all, "co"), ["s=2", "m=2"]);
        assert_eq!(counted(&all, "chat-lieu"), ["lua=1", "vai=2"]);
        assert_eq!(all["attributes"][0]["values"][0]["name"], "Đỏ");
        // Đang chọn đỏ: màu vẫn đếm như chưa chọn màu, thứ khác đếm trong áo đỏ. "Một" chỉ có đỏ S.
        let red = filters(&app, "&attributes=mau:do").await;
        assert_eq!(red["total"], 2);
        assert_eq!(counted(&red, "mau"), ["do=2*", "xanh=2"]);
        assert_eq!(counted(&red, "co"), ["s=1", "m=1"]);
        assert_eq!(counted(&red, "chat-lieu"), ["vai=2"]);
        let both = filters(&app, "&attributes=mau:do;co:m").await;
        assert_eq!(both["total"], 1);
        assert_eq!(counted(&both, "mau"), ["do=1*", "xanh=1"]);
        assert_eq!(counted(&both, "co"), ["s=1", "m=1*"]);
        // Đang chọn thứ không còn: vẫn hiện để bỏ chọn được.
        assert_eq!(
            counted(&filters(&app, "&attributes=mau:tim").await, "mau"),
            ["do=2", "xanh=2", "tim=0*"]
        );
        // Số đếm bằng số dòng của danh sách khi chọn đúng giá trị đó.
        for (filter, code) in [("", "mau"), ("chat-lieu:vai;", "mau"), ("mau:do;", "co")] {
            let counts = counted(&filters(&app, &format!("&attributes={filter}")).await, code);
            for one in counts {
                let (value, count) = one.split_once('=').unwrap();
                let listed = names(&app, &format!("{filter}{code}:{value}")).await;
                assert_eq!(listed.len().to_string(), count, "{filter} {code}:{value}");
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_dung_sai_va_nhieu_lua_chon() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let weight = json!({"kind": "number", "code": "nang", "names": {"vi": "Nặng"}, "units": {"vi": "kg"}, "filterable": true});
        attribute(&app, weight).await;
        attribute(&app, json!({"kind": "boolean", "code": "tu", "names": {"vi": "Bếp từ"}, "filterable": true})).await;
        let mut uses = choice("Dùng cho", &["Chiên", "Nấu", "Nướng"]);
        uses["kind"] = json!("choices");
        attribute(&app, uses).await;
        for (name, values) in [
            ("Nhẹ", json!({"nang": -0.5, "tu": true, "dung-cho": ["chien"]})),
            ("Vừa", json!({"nang": 2.5, "tu": false, "dung-cho": ["chien", "nau"]})),
            ("To", json!({"nang": 10, "tu": true, "dung-cho": ["nau"]})),
            ("Trống", json!({})),
        ] {
            let made = on_sale(&app, "ada", simple(name, &format!("SKU-{}", values.to_string().len()))).await;
            set(&app, &format!("/products/{}", id(&made)), values).await;
        }
        for (filter, expected) in [
            ("nang:2.5", vec!["Vừa"]),
            ("nang:-0.5..2.5", vec!["Nhẹ", "Vừa"]),
            ("nang:2.51..", vec!["To"]),
            ("nang:..0", vec!["Nhẹ"]),
            ("tu:true", vec!["Nhẹ", "To"]),
            ("tu:false", vec!["Vừa"]),
            ("dung-cho:nau", vec!["Vừa", "To"]),
            ("dung-cho:nuong,chien;tu:true", vec!["Nhẹ"]),
        ] {
            assert_eq!(names(&app, filter).await, expected, "{filter}");
        }
        let all = filters(&app, "").await;
        assert_eq!(all["total"], 4);
        let number = &all["attributes"][0];
        assert_eq!((&number["min"], &number["max"], &number["unit"]), (&json!(-0.5), &json!(10.0), &json!("kg")));
        assert_eq!(counted(&all, "tu"), ["true=2", "false=1"]);
        assert_eq!(counted(&all, "dung-cho"), ["chien=2", "nau=2"]);
        // Khoảng của số đang lọc không co lại theo chính nó.
        let heavy = filters(&app, "&attributes=nang:5..;tu:true").await;
        assert_eq!((&heavy["total"], &heavy["attributes"][0]["min"], &heavy["attributes"][0]["max"]), (&json!(1), &json!(-0.5), &json!(10.0)));
        assert_eq!(counted(&heavy, "dung-cho"), ["nau=1"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trang_san_pham_va_thu_khong_hien() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let material = attribute(&app, choice("Chất liệu", &["Gang", "Nhôm"])).await;
        attribute(&app, json!({"kind": "text", "code": "bao-quan", "names": {"vi": "Bảo quản", "en": "Care"}, "sort_order": 1})).await;
        let hidden = attribute(&app, json!({"kind": "text", "code": "ghi-chu", "names": {"vi": "Ghi chú"}, "visible": false})).await;
        let made = on_sale(&app, "ada", pan()).await;
        let uri = format!("/products/{}", id(&made));
        set(&app, &uri, json!({"chat-lieu": "gang", "bao-quan": {"vi": "Lau khô"}, "ghi-chu": {"vi": "nội bộ"}})).await;
        set(&app, &format!("{uri}/variants/{}", id(&made["variants"][0])), json!({"chat-lieu": "nhom"})).await;
        let (_, page) = public(&app, "/products/chao-gang?locale=vi").await;
        assert_eq!(page["data"]["attributes"], json!([
            {"code": "chat-lieu", "name": "Chất liệu", "kind": "choice", "unit": "", "value": "Gang"},
            {"code": "bao-quan", "name": "Bảo quản", "kind": "text", "unit": "", "value": "Lau khô"},
        ]));
        assert_eq!(values(&page["data"]["variants"][0]), json!({"chat-lieu": "Nhôm"}));
        assert_eq!(page["data"]["variants"][1]["attributes"], json!([]));
        assert!(!page.to_string().contains("ghi-chu") && !page.to_string().contains("nội bộ"));
        // Thiếu bản dịch thì lấy ngôn ngữ mặc định, như tên tuỳ chọn.
        let (_, page) = public(&app, "/products/cast-iron-pan?locale=en").await;
        assert_eq!((&page["data"]["attributes"][1]["name"], &page["data"]["attributes"][1]["value"]), (&json!("Care"), &json!("Lau khô")));
        // Giá trị riêng của biến thể thắng khi lọc: còn đúng một biến thể gang.
        assert_eq!(counted(&filters(&app, "").await, "chat-lieu"), ["gang=1", "nhom=1"]);

        let bad = |attributes: &str| format!("/products?locale=vi&attributes={attributes}");
        // Không lọc được, ẩn, không có: báo như nhau; sai dạng; đếm tổng.
        for uri in [bad("bao-quan:x"), bad("ghi-chu:x"), bad("khong-co:x"), bad("chat-lieu"), format!("{}&count=true", bad("chat-lieu:gang")), "/product-filters?locale=vi&attributes=khong-co:x".to_owned()] {
            let (status, answer) = public(&app, &uri).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {answer}");
        }
        // Tắt lọc: mất khỏi bộ lọc ngay, bật lại thì có ngay, không phải lưu lại sản phẩm nào.
        let uri = format!("/attributes/{}", id(&material));
        ok(&app, "PATCH", &uri, Some(json!({"filterable": false}))).await;
        assert_eq!(filters(&app, "").await["attributes"], json!([]));
        ok(&app, "PATCH", &uri, Some(json!({"filterable": true}))).await;
        assert_eq!(names(&app, "chat-lieu:nhom").await, ["Chảo gang"]);
        ok(&app, "PATCH", &format!("/attributes/{}", id(&hidden)), Some(json!({"visible": true}))).await;
        assert!(public(&app, "/products/chao-gang?locale=vi").await.1.to_string().contains("nội bộ"));

        let answer = app.get("/api/v1/catalog/public/product-filters?locale=vi").send().await.unwrap();
        assert!(answer.header("cache-control").contains("public"));
        assert!(!answer.header("etag").is_empty());
    })
    .await
    .unwrap();
}

/// Danh mục, thương hiệu, ô tìm thu hẹp cả số đếm; danh mục ẩn thì 404 như danh sách.
#[tokio::test]
async fn dem_theo_danh_muc_va_o_tim() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        shop(&app).await;
        let body = json!({"translations": [{"locale": "vi", "name": "Áo"}]});
        let category = id(&ok(&app, "POST", "/categories", Some(body)).await);
        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Hãng"}))).await);
        let list = ok(&app, "GET", "/products?q=hai", None).await;
        let change = json!({"category_ids": [category], "brand_id": brand});
        ok(&app, "PATCH", &format!("/products/{}", id(&list[0])), Some(change)).await;
        for narrowed in
            [format!("&category={category}"), format!("&brand={brand}"), "&q=HAI".to_owned()]
        {
            let found = filters(&app, &narrowed).await;
            assert_eq!(
                (&found["total"], counted(&found, "mau")),
                (&json!(1), vec!["do=1".to_owned()]),
                "{narrowed}"
            );
        }
        assert_eq!(
            filters(&app, "&q=khong").await,
            json!({"total": 0, "capped": false, "price": null, "attributes": []})
        );
        ok(&app, "PATCH", &format!("/categories/{category}"), Some(json!({"visible": false})))
            .await;
        let (_, answer) =
            public(&app, &format!("/product-filters?locale=vi&category={category}")).await;
        assert_eq!(answer["code"], "catalog.public_category_not_found");
    })
    .await
    .unwrap();
}
