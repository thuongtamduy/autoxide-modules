//! Nhập / xuất file, qua REST thật và job thật: xuất rồi nhập lại không đổi gì, chạy thử không ghi, lỗi đúng dòng đúng cột,
//! quyền và phạm vi chi nhánh xét lúc job chạy, file xuất chỉ người tạo tải được.

use autoxide_kernel::access::{Principal, Scope};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::tests::{ALL, Tree, id, ok, ok_as, on_sale, pan, send, simple};

const IMPORTS: &str = "/api/v1/kernel/imports";
const BEN: u128 = 0xbe17;

fn rights(names: &[&str]) -> Principal {
    Principal::new(Uuid::from_u128(BEN), names.iter().map(|name| (*name).to_owned()))
}

/// `ada` mọi quyền; `ben` mọi quyền trừ đặt giá; khách `beta` trống với `eve`.
async fn app(test: &TestDatabase) -> TestApp {
    let mut ada = ALL.to_vec();
    ada.push("kernel.settings.manage");
    let ben: Vec<&str> =
        ALL.iter().copied().filter(|name| *name != "catalog.prices.write").collect();
    TestApp::builder(test)
        .user("ada", 0xada, &ada)
        .user("ben", BEN, &ben)
        .tenant("beta")
        .user_in("beta", "eve", 0xe7e, &ALL)
        .publish_users()
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn drain(app: &TestApp) {
    for _ in 0..40 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep running");
}

/// Xếp một lượt nhập (chưa chạy job); trả ID.
async fn queue(app: &TestApp, who: &str, importer: &str, csv: &str, dry_run: bool) -> String {
    let uri = format!("{IMPORTS}?importer={importer}&dry_run={dry_run}");
    let request = app.request(Method::POST, &uri).token(who).bytes(csv.as_bytes().to_vec());
    let answer = request.send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
    id(&answer.json()["data"])
}

async fn run(app: &TestApp, who: &str, import: &str) -> Value {
    drain(app).await;
    let request = app.request(Method::GET, &format!("{IMPORTS}/{import}")).token(who);
    let answer = request.send().await.unwrap();
    answer.json()["data"].clone()
}

/// Nhập và chạy; trả lượt nhập và lỗi `(dòng, cột, mã)`.
pub(crate) async fn import(
    app: &TestApp,
    who: &str,
    importer: &str,
    csv: &str,
    dry_run: bool,
) -> (Value, Vec<(i64, String, String)>) {
    let import = queue(app, who, importer, csv, dry_run).await;
    let view = run(app, who, &import).await;
    assert_eq!(view["status"], "succeeded", "{view}");
    let request =
        app.request(Method::GET, &format!("{IMPORTS}/{import}/errors?limit=100")).token(who);
    let answer = request.send().await.unwrap().json();
    let errors = answer["data"].as_array().unwrap().iter().map(|error| {
        let column = error["column"].as_str().unwrap_or("-").to_owned();
        let code = error["code"].as_str().unwrap().to_owned();
        (error["row"].as_i64().unwrap(), column, code)
    });
    (view, errors.collect())
}

/// Nhập phải không lỗi dòng nào; trả số dòng đã ghi.
async fn clean(app: &TestApp, who: &str, importer: &str, csv: &str, dry_run: bool) -> i64 {
    let (view, errors) = import(app, who, importer, csv, dry_run).await;
    assert_eq!(errors, [], "{importer}: {view}\n{csv}");
    view["rows_written"].as_i64().unwrap()
}

async fn start_export(app: &TestApp, who: &str, kind: &str) -> String {
    let made = ok_as(app, who, "POST", "/exports", Some(json!({"kind": kind}))).await;
    id(&made)
}

async fn download(app: &TestApp, who: &str, export: &str) -> (StatusCode, String) {
    let uri = format!("/api/v1/catalog/exports/{export}/file");
    let answer = app.request(Method::GET, &uri).token(who).send().await.unwrap();
    (answer.status_code(), answer.text().to_string())
}

async fn export(app: &TestApp, who: &str, kind: &str) -> String {
    let export = start_export(app, who, kind).await;
    drain(app).await;
    let (status, file) = download(app, who, &export).await;
    assert_eq!(status, StatusCode::OK, "{kind}: {file}");
    file
}

fn line(csv: &str, containing: &str) -> String {
    csv.lines().find(|line| line.contains(containing)).unwrap_or_default().to_owned()
}

/// Danh mục hai cấp hai ngôn ngữ, thương hiệu, chảo ba cỡ đang bán có giá thêm bằng USD, và một nháp tên giống công thức.
/// Định nghĩa thuộc tính dùng trong dữ liệu mẫu (file không mang định nghĩa).
async fn attributes(app: &TestApp, who: &str) {
    for body in [
        json!({"kind": "text", "code": "xuat-xu", "names": {"vi": "Xuất xứ"}}),
        json!({"kind": "number", "code": "do-day", "names": {"vi": "Độ dày"}}),
        json!({"kind": "choices", "code": "bep", "names": {"vi": "Bếp"},
            "choices": [{"code": "tu", "names": {"vi": "Từ"}}, {"code": "ga", "names": {"vi": "Ga"}}]}),
    ] {
        ok_as(app, who, "POST", "/attributes", Some(body)).await;
    }
}

async fn seed(app: &TestApp) -> (Value, Value) {
    attributes(app, "ada").await;
    let parent = ok(
        app,
        "POST",
        "/categories",
        Some(json!({"translations": [
            {"locale": "vi", "name": "Bếp"}, {"locale": "en", "name": "Kitchen"}
        ]})),
    )
    .await;
    let child = ok(
        app,
        "POST",
        "/categories",
        Some(json!({"parent_id": id(&parent), "sort_order": 2, "visible": false,
            "translations": [{"locale": "vi", "name": "Chảo", "description": "Dòng một\nDòng hai; =2"}]})),
    )
    .await;
    let brand = ok(app, "POST", "/brands", Some(json!({"name": "+Hãng \"A\", B"}))).await;
    let mut body = pan();
    body["category_ids"] = json!([id(&child), id(&parent)]);
    body["brand_id"] = json!(id(&brand));
    let pan = on_sale(app, "ada", body).await;
    let variant = id(&pan["variants"][0]);
    ok(
        app,
        "PUT",
        &format!("/products/{}/variants/{variant}/price", id(&pan)),
        Some(json!({"currency": "USD", "amount_minor": 2500, "tax_included": false})),
    )
    .await;
    let uri = format!("/products/{}", id(&pan));
    let values = json!({"values": {"xuat-xu": {"vi": "Việt Nam; =1", "en": "Vietnam"}, "do-day": 2.5, "bep": ["ga", "tu"]}});
    ok(app, "PATCH", &format!("{uri}/attributes"), Some(values)).await;
    let own = Some(json!({"values": {"do-day": 3}}));
    ok(app, "PATCH", &format!("{uri}/variants/{variant}/attributes"), own).await;
    let seo = json!({"meta_title": "Chảo tốt", "meta_description": "=Mô tả", "canonical_url": "/san-pham/chao-gang", "noindex": true});
    ok(app, "PUT", &format!("{uri}/seo/vi"), Some(seo)).await;
    let seo = json!({"meta_title": "Mọi đồ bếp", "canonical_url": "https://example.com/bep"});
    ok(app, "PUT", &format!("/categories/{}/seo/vi", id(&parent)), Some(seo)).await;
    let pan = ok(app, "GET", &uri, None).await;
    let mut draft = simple("=HYPERLINK(\"x\")", "-SKU+1");
    draft["translations"][0]["description"] = json!("@đầu dòng\n-gạch");
    let draft = ok(app, "POST", "/products", Some(draft)).await;
    let draft = ok(app, "GET", &format!("/products/{}", id(&draft)), None).await;
    (pan, draft)
}

#[tokio::test]
async fn xuat_roi_nhap_lai_khong_doi_gi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (pan, draft) = seed(&app).await;
        let categories = ok(&app, "GET", "/categories", None).await;
        let brands = ok(&app, "GET", "/brands", None).await;
        let files = [
            ("catalog.brands", export(&app, "ada", "brands").await),
            ("catalog.categories", export(&app, "ada", "categories").await),
            ("catalog.products", export(&app, "ada", "products").await),
        ];
        let products = &files[2].1;
        assert!(products.starts_with("\u{feff}\"sku\","), "{products}");
        // Chặn công thức: ô và đầu dòng trong ô.
        assert!(products.contains("\"'-SKU+1\""), "{products}");
        assert!(products.contains("\"'=HYPERLINK(\"\"x\"\")\""), "{products}");
        assert!(products.contains("\"'@đầu dòng\n'-gạch\""), "{products}");

        // `ben` không có quyền giá vẫn nhập lại được: không giá nào đổi.
        for (importer, file) in &files {
            for (who, dry_run) in [("ada", true), ("ada", false), ("ben", false)] {
                clean(&app, who, importer, file, dry_run).await;
            }
        }
        for product in [&pan, &draft] {
            let now = ok(&app, "GET", &format!("/products/{}", id(product)), None).await;
            assert_eq!(&now, product);
        }
        assert_eq!(ok(&app, "GET", "/categories", None).await, categories);
        assert_eq!(ok(&app, "GET", "/brands", None).await, brands);

        // Sang khách trống (nút của khách cũ để trống): tạo lại đúng như cũ, chạy thử trước không báo lỗi nào.
        let org = pan["org_id"].as_str().unwrap();
        attributes(&app, "eve").await;
        for (importer, file) in &files {
            let file = file.replace(org, "");
            clean(&app, "eve", importer, &file, true).await;
            assert_eq!(ok_as(&app, "eve", "GET", "/products", None).await, json!([]));
            clean(&app, "eve", importer, &file, false).await;
        }
        let made = ok_as(&app, "eve", "GET", "/products?q=CG24", None).await;
        let made = ok_as(&app, "eve", "GET", &format!("/products/{}", id(&made[0])), None).await;
        // Giá trị tuỳ chọn không biến thể nào dùng (28 cm) không có dòng nào trong file nên không sang.
        let mut used = pan["options"].clone();
        used[0]["values"].as_array_mut().unwrap().remove(0);
        assert_eq!(made["options"], used);
        let told = |product: &Value| {
            let variants = product["variants"].as_array().unwrap().iter();
            let variants: Vec<Value> = variants
                .map(|one| json!([one["sku"], one["barcode"], one["options"], one["prices"]]))
                .collect();
            (variants, product["translations"].clone(), product["tax_category"].clone())
        };
        // Giá gạch chỉ có ở file xuất, không sang.
        let mut plain = pan.clone();
        for variant in plain["variants"].as_array_mut().unwrap() {
            for price in variant["prices"].as_array_mut().unwrap() {
                price["compare_at_minor"] = Value::Null;
            }
        }
        assert_eq!(told(&made), told(&plain));
        assert_eq!(made["category_ids"].as_array().unwrap().len(), 2);
        // Thuộc tính theo mã và theo biến thể (ID định nghĩa, biến thể là của khách mới).
        let values = |product: &Value| {
            let shared = product["attributes"].as_array().unwrap().iter();
            let shared: Vec<Value> = shared.map(|one| json!([one["code"], one["value"]])).collect();
            let own = product["variants"].as_array().unwrap().iter();
            let own: Vec<Value> = own
                .map(|one| one["attributes"].as_array().map_or_else(Vec::new, Clone::clone))
                .map(|values| values.iter().map(|one| json!([one["code"], one["value"]])).collect())
                .collect();
            (shared, own)
        };
        assert_eq!(values(&made), values(&pan), "{made}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loi_theo_dong_va_cot() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let csv = "sku,name,price,brand,active,barcode,slug,option1,value1,compare_at_price\n\
            A1,Áo,100000,,,,,,,\n\
            A2,Lẻ,10.5,,,,,,,\n\
            A3,Phẩy,\"590,000\",,,,,,,\n\
            A4,Hãng lạ,1,khong-co,,,,,,\n\
            A5,Cờ,1,,co,4.00638E+12,,,,\n\
            A6,,1,,,,,,,\n\
            A7,Mã vạch sai,1,,,4006381333932,,,,\n\
            A8,Thiếu giá trị,1,,,,,Cỡ,,\n\
            B1,Quần,200000,,,,quan,Cỡ,M,300000\n\
            B2,Quần,210000,,,,quan,Cỡ,L,\n\
            B3,Quần trùng cỡ,1,,,,quan,Cỡ,L,\n";
        let expected = vec![
            (3, "price".to_owned(), "integer".to_owned()),
            (4, "price".to_owned(), "integer".to_owned()),
            (5, "brand".to_owned(), "not_found".to_owned()),
            (6, "barcode".to_owned(), "spreadsheet_number".to_owned()),
            (6, "active".to_owned(), "boolean".to_owned()),
            (7, "name".to_owned(), "required".to_owned()),
            (8, "barcode".to_owned(), "check_digit".to_owned()),
            (9, "value1".to_owned(), "required".to_owned()),
        ];
        // Chạy thử: xét từng dòng trên dữ liệu đang có (nên không thấy B3 trùng cỡ với B2), không ghi gì.
        let (view, errors) = import(&app, "ada", "catalog.products", csv, true).await;
        assert_eq!(errors, expected, "{view}");
        assert_eq!(view["rows_written"], 0);
        assert_eq!(ok(&app, "GET", "/products", None).await, json!([]));

        // Ghi thật: dòng hỏng không làm hỏng dòng khác.
        let (view, errors) = import(&app, "ada", "catalog.products", csv, false).await;
        assert_eq!(view["rows_written"], 3, "{errors:?}");
        let mut expected = expected;
        expected.push((12, "option1".to_owned(), "catalog.option_combination_taken".to_owned()));
        assert_eq!(errors, expected);
        let products = ok(&app, "GET", "/products?order=asc", None).await;
        assert_eq!(products.as_array().unwrap().len(), 2, "{products}");
        let pants = ok(&app, "GET", &format!("/products/{}", id(&products[1])), None).await;
        assert_eq!(pants["variants"].as_array().unwrap().len(), 2, "{pants}");
        // Giá gạch trong file bị bỏ qua.
        assert_eq!(pants["variants"][0]["prices"][0]["compare_at_minor"], Value::Null, "{pants}");

        // Chạy lại cùng file: không tạo trùng.
        let (view, _) = import(&app, "ada", "catalog.products", csv, false).await;
        assert_eq!(view["rows_written"], 3, "{view}");
        assert_eq!(ok(&app, "GET", "/products?order=asc", None).await, products);
        let again = ok(&app, "GET", &format!("/products/{}", id(&products[1])), None).await;
        assert_eq!(again, pants);

        // Đổi giá bằng file chỉ có SKU và giá; dùng `;` và có BOM như Excel.
        clean(&app, "ada", "catalog.products", "\u{feff}sku;price\nb1;250000\n", false).await;
        let pants = ok(&app, "GET", &format!("/products/{}", id(&products[1])), None).await;
        assert_eq!(pants["variants"][0]["prices"][0]["amount_minor"], 250_000);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn file_cu_khong_de_len_sua_doi_moi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(pan())).await;
        let file = export(&app, "ada", "products").await;
        let variant = id(&made["variants"][0]);
        let price = format!("/products/{}/variants/{variant}/price", id(&made));
        ok(&app, "PUT", &price, Some(json!({"amount_minor": 600_000}))).await;
        // Dòng đổi giá về số cũ, và dòng đổi tên trong file cũ: từ chối; dòng không đổi gì thì qua.
        let (_, errors) = import(&app, "ada", "catalog.products", &file, false).await;
        assert!(!errors.is_empty());
        assert!(
            errors.iter().all(|(_, column, code)| column == "version" && code == "stale"),
            "{errors:?}"
        );
        let now = ok(&app, "GET", &format!("/products/{}", id(&made)), None).await;
        assert_eq!(now["variants"][0]["prices"][0]["amount_minor"], 600_000);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quyen_xet_luc_job_chay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        let uri = format!("/products/{}", id(&made));
        let amount = async || {
            ok(&app, "GET", &uri, None).await["variants"][0]["prices"][0]["amount_minor"].clone()
        };
        // Không có quyền giá: không đổi giá được, dù đổi được tên; không tạo được hàng có giá.
        let csv = "sku,name,price\nAO,Áo mới,100000\nAO,Áo mới,1\nQUAN,Quần,5\n";
        let (_, errors) = import(&app, "ben", "catalog.products", csv, false).await;
        let denied = |row| (row, "price".to_owned(), "permission_denied".to_owned());
        assert_eq!(errors, [denied(3), denied(4)]);
        assert_eq!(amount().await, 100_000);
        assert_eq!(ok(&app, "GET", &uri, None).await["translations"][0]["name"], "Áo mới");

        // Có quyền lúc gửi, bị rút trước khi job chạy: không đổi được giá.
        app.users().set("ben", rights(&ALL));
        let queued = queue(&app, "ben", "catalog.products", "sku,price\nAO,7\n", false).await;
        app.users().set("ben", rights(&["catalog.read", "catalog.write"]));
        let view = run(&app, "ben", &queued).await;
        assert_eq!((&view["rows_written"], &view["rows_failed"]), (&json!(0), &json!(1)), "{view}");
        assert_eq!(amount().await, 100_000);
        // Rút cả quyền nhập: lượt hỏng trước khi ghi.
        app.users().set("ben", rights(&ALL));
        let queued = queue(&app, "ben", "catalog.products", "sku,price\nAO,7\n", false).await;
        app.users().set("ben", rights(&["catalog.read"]));
        let view = run(&app, "ben", &queued).await;
        assert_eq!(view["status"], "failed", "{view}");
        assert_eq!(amount().await, 100_000);

        // Xuất cũng vậy.
        app.users().set("ben", rights(&["catalog.read"]));
        let export = start_export(&app, "ben", "products").await;
        app.users().set("ben", rights(&[]));
        drain(&app).await;
        app.users().set("ben", rights(&["catalog.read"]));
        let made = ok_as(&app, "ben", "GET", &format!("/exports/{export}"), None).await;
        assert_eq!(
            (&made["status"], &made["error_code"]),
            (&json!("failed"), &json!("permission_revoked"))
        );
        assert_eq!(download(&app, "ben", &export).await.0, StatusCode::CONFLICT);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_nhanh_khac_khong_cham_toi() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned(autoxide_kernel::tenancy::OrgId::from_uuid(Uuid::nil()));
        let grants: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .member("north", 1, tree.a, &grants)
            .member("south", 2, tree.b, &grants)
            .publish_users()
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app, None).await;
        let brand = ok_as(&app, "north", "POST", "/brands", Some(json!({"name": "Bắc"}))).await;
        let category = json!({"translations": [{"locale": "vi", "name": "Bắc"}]});
        let category = ok_as(&app, "north", "POST", "/categories", Some(category)).await;
        let mut body = simple("Áo Bắc", "N-1");
        body["brand_id"] = json!(id(&brand));
        body["category_ids"] = json!([id(&category)]);
        let made = on_sale(&app, "north", body).await;
        let uri = format!("/products/{}", id(&made));

        // Của nhánh khác: đổi gì cũng vậy, kể cả gửi đúng giá đang có (không đoán được giá), kể cả theo slug.
        let csv = "sku,name,price,slug\nN-1,,100000,\nN-1,Đổi,1,\nS-9,Chen,1,ao-bac\n";
        for dry_run in [true, false] {
            let (view, errors) = import(&app, "south", "catalog.products", csv, dry_run).await;
            let refused = |row, column: &str| (row, column.to_owned(), "no_access".to_owned());
            assert_eq!(
                errors,
                [refused(2, "sku"), refused(3, "sku"), refused(4, "slug")],
                "{view}"
            );
        }
        for (importer, csv, column) in [
            ("catalog.brands", "brand,name\nbac,Đổi\n", "brand"),
            ("catalog.categories", "category,name\nbac,Đổi\n", "category"),
        ] {
            let (_, errors) = import(&app, "south", importer, csv, false).await;
            assert_eq!(errors, [(2, column.to_owned(), "no_access".to_owned())]);
        }
        // Không tạo được ở nút ngoài phạm vi, không gắn được thương hiệu, danh mục của nhánh khác.
        let csv = format!(
            "sku,name,org_id,brand,categories\nS-1,Lấn,{},,\nS-2,Mượn,,bac,\nS-3,Mượn,,,bac\n",
            tree.a.as_uuid()
        );
        let (view, errors) = import(&app, "south", "catalog.products", &csv, false).await;
        assert_eq!((view["rows_written"].as_i64(), errors.len()), (Some(0), 3), "{errors:?}");
        assert_eq!(ok_as(&app, "north", "GET", &uri, None).await, made);

        // Người chỉ có quyền ở một nhánh xuất đúng hàng mình thấy, không có gì của nhánh kia; file của người khác như không
        // có.
        ok_as(&app, "south", "POST", "/brands", Some(json!({"name": "Nam"}))).await;
        ok_as(&app, "south", "POST", "/products", Some(simple("Áo Nam", "S-7"))).await;
        for (kind, own, other) in [("products", "S-7", "N-1"), ("brands", "Nam", "Bắc")] {
            let file = export(&app, "south", kind).await;
            assert!(file.contains(own) && !file.contains(other), "{kind}: {file}");
        }
        let file = export(&app, "south", "categories").await;
        assert!(!file.contains("bac"), "{file}");
        let theirs = start_export(&app, "north", "products").await;
        drain(&app).await;
        assert_eq!(download(&app, "south", &theirs).await.0, StatusCode::NOT_FOUND);
        assert_eq!(download(&app, "ada", &theirs).await.0, StatusCode::NOT_FOUND);
        let (status, _) =
            send(&app, "south", "GET", &format!("/exports/{theirs}"), "*", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, file) = download(&app, "north", &theirs).await;
        assert_eq!(status, StatusCode::OK);
        assert!(line(&file, "N-1").contains("Áo Bắc"), "{file}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn giu_nam_luot_xuat_va_tach_khach_duoc() {
    TestDatabase::run(async |test| {
        let boss = || Principal::new(Uuid::from_u128(0xada), ALL.map(str::to_owned));
        let app = TestApp::builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "ada", boss())
            .publish_users()
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let root = autoxide_kernel::tenancy::root_of(acme.id());
        let tree = Tree::planned(root).plant(&app, Some("acme")).await;
        let mut body = simple("Áo", "AO");
        body["org_id"] = json!(tree.a.as_uuid());
        ok(&app, "POST", "/products", Some(body)).await;
        let first = start_export(&app, "ada", "brands").await;
        for _ in 0..5 {
            start_export(&app, "ada", "products").await;
        }
        drain(&app).await;
        let mine = ok(&app, "GET", "/exports", None).await;
        assert_eq!(mine.as_array().unwrap().len(), 5, "{mine}");
        let (status, _) = send(&app, "ada", "GET", &format!("/exports/{first}"), "*", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Một lượt còn chờ lúc tách: bảng tạm không đi theo, không chặn lượt tách.
        start_export(&app, "ada", "products").await;
        drain(&app).await;
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        drain(&app).await;
        assert_eq!(ok_as(&app, "north", "GET", "/exports", None).await, json!([]));
        assert!(export(&app, "north", "products").await.contains("AO"));
    })
    .await
    .unwrap();
}

/// Đổi ô chứa `from` ở DÒNG ĐẦU TIÊN chứa nó thành `to`, như người sửa một ô trong bảng tính.
fn edit_cell(file: &str, from: &str, to: &str) -> String {
    assert!(file.contains(from), "{from}: {file}");
    file.replacen(from, to, 1)
}

#[tokio::test]
async fn sua_mot_o_trong_file_xuat_thi_doi_dung_o_do() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (pan, _) = seed(&app).await;
        let uri = format!("/products/{}", id(&pan));
        let file = export(&app, "ada", "products").await;
        // Giá, tên, thương hiệu... chỉ ghi ở một dòng: không dòng nào sau đè giá trị cũ lại.
        let file = edit_cell(&file, "\"590000\"", "\"555000\"");
        let file = edit_cell(&file, "\"Chảo gang\"", "\"Chảo gang mới\"");
        clean(&app, "ada", "catalog.products", &file, false).await;
        let now = ok(&app, "GET", &uri, None).await;
        assert_eq!(now["variants"][1]["prices"].as_array().unwrap().len(), 1, "{now}");
        let prices: Vec<i64> = now["variants"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|variant| variant["prices"].as_array().unwrap())
            .filter_map(|price| price["amount_minor"].as_i64())
            .collect();
        assert!(prices.contains(&555_000) && !prices.contains(&590_000), "{prices:?}");
        assert!(now["translations"].to_string().contains("Chảo gang mới"), "{now}");

        let categories = export(&app, "ada", "categories").await;
        let categories = edit_cell(&categories, "\"2\",\"false\"", "\"7\",\"true\"");
        clean(&app, "ada", "catalog.categories", &categories, false).await;
        let listed = ok(&app, "GET", "/categories", None).await.to_string();
        assert!(listed.contains("\"sort_order\":7"), "{listed}");

        // Địa chỉ và lựa chọn của biến thể đã có: nói rõ là file không đổi được, không lặng lẽ bỏ qua.
        let csv = "sku,locale,slug,option1,value1\nCG24,vi,dia-chi-khac,,\nCG24,vi,,size|,26|\n";
        let (_, errors) = import(&app, "ada", "catalog.products", csv, false).await;
        let refused = |row, column: &str| (row, column.to_owned(), "cannot_change".to_owned());
        assert_eq!(errors, [refused(2, "slug"), refused(3, "value1")]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sua_sau_khi_xep_hang_khong_bi_de() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        let file = export(&app, "ada", "products").await;
        let file = edit_cell(&file, "\"100000\"", "\"90000\"");
        let queued = queue(&app, "ada", "catalog.products", &file, false).await;
        let price = format!("/products/{}/variants/{}/price", id(&made), id(&made["variants"][0]));
        ok(&app, "PUT", &price, Some(json!({"amount_minor": 600_000}))).await;
        let view = run(&app, "ada", &queued).await;
        assert_eq!((&view["rows_written"], &view["rows_failed"]), (&json!(0), &json!(1)), "{view}");
        let now = ok(&app, "GET", &format!("/products/{}", id(&made)), None).await;
        assert_eq!(now["variants"][0]["prices"][0]["amount_minor"], 600_000);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khoa_danh_muc_trung_thi_bao_va_ky_tu_la_chi_hong_dong_do() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let named = |locale: &str| json!({"translations": [{"locale": locale, "name": "X", "slug": "dup"}]});
        let first = ok(&app, "POST", "/categories", Some(named("en"))).await;
        ok(&app, "POST", "/categories", Some(named("vi"))).await;
        let mut body = simple("Áo", "AO");
        body["category_ids"] = json!([id(&first)]);
        let made = ok(&app, "POST", "/products", Some(body)).await;
        let file = export(&app, "ada", "products").await;
        let (_, errors) = import(&app, "ada", "catalog.products", &file, false).await;
        assert_eq!(errors, [(2, "categories".to_owned(), "ambiguous".to_owned())]);
        let now = ok(&app, "GET", &format!("/products/{}", id(&made)), None).await;
        assert_eq!(now["category_ids"], made["category_ids"]);

        // Ký tự NUL: chỉ dòng đó hỏng (PostgreSQL không nhận nó).
        let csv = "sku,name,price,brand\nA\u{0}1,Một,1,\nB1,Hai,1,b\u{0}\nC1,Ba,1,\n";
        let (view, errors) = import(&app, "ada", "catalog.products", csv, false).await;
        assert_eq!(view["rows_written"], 1, "{errors:?}");
        let refused = |row, column: &str| (row, column.to_owned(), "characters".to_owned());
        assert_eq!(errors, [refused(2, "sku"), refused(3, "brand")]);
        let (_, errors) = import(&app, "ada", "catalog.brands", "brand,name\nBad Key,X\n", false).await;
        assert_eq!(errors[0].1, "brand", "{errors:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ten_tuy_chon_khong_doi_va_dong_dau_hong_thi_khong_tao_thieu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (pan, _) = seed(&app).await;
        // Tên tuỳ chọn lặp ở nhiều dòng: đổi một dòng thì dòng đó bị báo, không lặng lẽ giữ tên cũ.
        let file = export(&app, "ada", "products").await;
        let renamed = edit_cell(&file, "size|Cỡ", "size|Kích thước");
        let (_, errors) = import(&app, "ada", "catalog.products", &renamed, false).await;
        assert_eq!(errors, [(2, "option1".to_owned(), "cannot_change".to_owned())]);

        // Sang khách chưa có thương hiệu, danh mục: dòng đầu hỏng thì dòng ngôn ngữ sau không tạo sản phẩm thiếu dữ liệu.
        let file = file.replace(pan["org_id"].as_str().unwrap(), "");
        for dry_run in [true, false] {
            let (view, errors) = import(&app, "eve", "catalog.products", &file, dry_run).await;
            assert!(
                errors.contains(&(3, "sku".to_owned(), "first_row_failed".to_owned())),
                "{errors:?}: {view}"
            );
        }
        assert_eq!(ok_as(&app, "eve", "GET", "/products?q=CG", None).await, json!([]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dong_khong_co_phien_ban_khong_mo_cua_cho_dong_cu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(pan())).await;
        let file = export(&app, "ada", "products").await;
        let price = format!("/products/{}/variants/{}/price", id(&made), id(&made["variants"][1]));
        ok(&app, "PUT", &price, Some(json!({"amount_minor": 600_000}))).await;
        let changed = ok(&app, "GET", &format!("/products/{}", id(&made)), None).await;
        // Một dòng viết tay (không `version`) đổi cùng sản phẩm, đặt ngay trên các dòng của file cũ.
        let (header, rows) = file.split_once("\r\n").unwrap();
        let mut cells = vec![String::new(); header.split(',').count()];
        let columns: Vec<&str> = header.trim_start_matches('\u{feff}').split(',').collect();
        for (column, value) in [("sku", "CG26"), ("locale", "vi"), ("summary", "Mới")] {
            let at = columns.iter().position(|name| name.trim_matches('"') == column).unwrap();
            cells[at] = value.to_owned();
        }
        let file = format!("{header}\r\n{}\r\n{rows}", cells.join(","));
        let (_, errors) = import(&app, "ada", "catalog.products", &file, false).await;
        assert!(
            errors.iter().any(|(_, column, code)| column == "version" && code == "stale"),
            "{errors:?}"
        );
        let now = ok(&app, "GET", &format!("/products/{}", id(&made)), None).await;
        assert_eq!(now["variants"][1]["prices"], changed["variants"][1]["prices"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thuoc_tinh_va_seo_qua_file() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        attributes(&app, "ada").await;
        let made = ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        let uri = format!("/products/{}", id(&made));
        // Thuộc tính, lựa chọn không có: dòng lỗi, không tạo gì; JSON sai cũng vậy. Dòng khác vẫn ghi.
        let csv = "sku,attributes,meta_title,noindex\n\
            AO,\"{\"\"mau\"\": 1}\",,\n\
            AO,\"{\"\"bep\"\": [\"\"cui\"\"]}\",,\n\
            AO,do-day=2,,\n\
            AO,\"{\"\"do-day\"\": 2}\",Áo đẹp,true\n";
        let (view, errors) = import(&app, "ada", "catalog.products", csv, false).await;
        let at = |row, column: &str, code: &str| (row, column.to_owned(), code.to_owned());
        assert_eq!(
            errors,
            [
                at(2, "attributes", "not_found"),
                at(3, "attributes", "not_found"),
                at(4, "attributes", "format")
            ],
            "{view}"
        );
        let now = ok(&app, "GET", &uri, None).await;
        assert_eq!(now["attributes"][0]["value"], 2, "{now}");
        assert_eq!(now["translations"][0]["seo"]["meta_title"], "Áo đẹp");
        assert_eq!(now["translations"][0]["seo"]["noindex"], true);
        assert_eq!(ok(&app, "GET", "/attributes", None).await.as_array().unwrap().len(), 3);
        // `null` là bỏ giá trị; chạy thử không ghi.
        let csv = "sku,attributes,meta_title\nAO,\"{\"\"do-day\"\": null}\",Khác\n";
        clean(&app, "ada", "catalog.products", csv, true).await;
        assert_eq!(ok(&app, "GET", &uri, None).await, now);
        clean(&app, "ada", "catalog.products", csv, false).await;
        let after = ok(&app, "GET", &uri, None).await;
        assert_eq!(after["attributes"], json!([]), "{after}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_xuat_cung_quyen_voi_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        ok(&app, "POST", "/brands", Some(json!({"name": "Hãng"}))).await;
        let ada = app.mcp("ada").await.unwrap();
        let call = async |name: &str, args: Value| {
            let answer = ada.call_tool(tool(&format!("catalog.{name}"), args)).await.unwrap();
            (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
        };
        let (error, made) = call("create_export", json!({"kind": "brands"})).await;
        assert!(!error, "{made}");
        drain(&app).await;
        let (error, read) = call("get_export", json!({"id": made["data"]["id"]})).await;
        assert!(!error && read["data"]["content"].as_str().unwrap().contains("Hãng"), "{read}");
        // Không có `catalog.read` thì không tạo được; của người khác như không có.
        app.users().set("ben", rights(&[]));
        let ben = app.mcp("ben").await.unwrap();
        let answer =
            ben.call_tool(tool("catalog.get_export", json!({"id": made["data"]["id"]}))).await;
        assert!(answer.map_or(true, |answer| answer.is_error == Some(true)));
    })
    .await
    .unwrap();
}

/// Số đo và bảo hành đi qua file: xuất rồi nhập lại không đổi gì, khai hàng loạt được, ô sai báo đúng cột.
#[tokio::test]
async fn so_do_va_bao_hanh_trong_file() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let head = "sku,name,net_content,shelf_life,tracking,warranty,warranty_place,warranty_exclusions\n";
        let row = "NC,Nước cam,6x330 ml,12 month,lots|expiry,24 month|purchase,Hà Nội,Rơi vỡ\nBH,Bát,1 piece,,,none,,\n";
        clean(&app, "ada", "catalog.products", &format!("{head}{row}"), false).await;
        let file = export(&app, "ada", "products").await;
        for cell in ["\"6x330 ml\"", "\"12 month\"", "\"lots|expiry\"", "\"24 month|purchase\"", "\"Rơi vỡ\""] {
            assert!(line(&file, "\"NC\"").contains(cell), "{cell}: {file}");
        }
        assert!(line(&file, "\"BH\"").contains("\"1 piece\",\"\",\"none\",\"none\""), "{file}");
        assert_eq!(clean(&app, "ada", "catalog.products", &file, false).await, 2);
        assert_eq!(export(&app, "ada", "products").await, file, "nhập lại không đổi gì, kể cả phiên bản");
        // Ô trống giữ nguyên.
        clean(&app, "ada", "catalog.products", "sku,shelf_life,tracking\nNC,1 year,\n", false).await;
        let after = export(&app, "ada", "products").await;
        assert!(line(&after, "\"NC\"").contains("\"6x330 ml\",\"1 year\",\"lots|expiry\""), "{after}");
        let bad = "sku,net_content,shelf_life,tracking,warranty\nNC,1.5 l,,,\nNC,5 lb,,,\nNC,,soon,,\nNC,,,all,\nNC,,,expiry,\nNC,,,,0 day\n";
        let (_, errors) = import(&app, "ada", "catalog.products", bad, false).await;
        let found: Vec<(&str, &str)> = errors.iter().map(|(_, column, code)| (column.as_str(), code.as_str())).collect();
        let expected = [("net_content", "format"), ("net_content", "unit"), ("shelf_life", "format"),
            ("tracking", "invalid"), ("tracking", "needs_lots"), ("warranty", "range")];
        assert_eq!(found, expected);
    })
    .await
    .unwrap();
}

/// Cùng một người, cùng một file: gửi qua REST là họ viết; gọi tool nhập của core qua MCP là AI viết, dù job chạy sau đó.
#[tokio::test]
async fn nhap_qua_mcp_mang_nhan_ai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let file = |slug: &str, sku: &str| format!("slug,locale,name,sku\n{slug},vi,Chảo,{sku}\n");
        clean(&app, "ada", "catalog.products", &file("tay", "TAY"), false).await;
        let client = app.mcp("ada").await.unwrap();
        let input = json!({"importer": "catalog.products", "content": file("may", "MAY")});
        let answer = client.call_tool(tool("kernel.create_import", input)).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        client.cancel().await.unwrap();
        drain(&app).await;
        // Event, và nhật ký chép từ nó, cũng nói lệnh nào đi qua MCP.
        assert_eq!(kit::through_mcp(&app, "catalog.product_created").await, [false, true]);
        let mut labels = Vec::new();
        for one in ok(&app, "GET", "/products?order=asc", None).await.as_array().unwrap() {
            let full = ok(&app, "GET", &format!("/products/{}", id(one)), None).await;
            let text = &full["translations"][0];
            labels.push((text["slug"].clone(), text["ai_label"].clone()));
        }
        let expected = [("tay", "none"), ("may", "ai_generated")];
        assert_eq!(labels, expected.map(|(slug, label)| (json!(slug), json!(label))));
    })
    .await
    .unwrap();
}

/// Chỗ test dùng phần thử nghiệm của core: khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    use autoxide_testkit::TestApp;

    /// Mỗi event `name` của module tới qua MCP hay không, theo thứ tự ghi.
    pub(super) async fn through_mcp(app: &TestApp, name: &str) -> Vec<bool> {
        let read = autoxide_testkit::all_tenants(app.database()).read_latest();
        // raw-sql: hàng đợi event của kernel không có record công khai.
        let sql = "SELECT actor_via_mcp FROM catalog_events WHERE name = :name ORDER BY id";
        let rows: Vec<(Option<bool>,)> =
            read.sql(sql).bind("name", name.to_owned()).all().await.unwrap();
        rows.into_iter().map(|(via,)| via.unwrap_or_default()).collect()
    }
}
