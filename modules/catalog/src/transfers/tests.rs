//! Nhập / xuất file, qua REST thật và job thật: xuất rồi nhập lại không đổi gì, chạy thử không ghi, lỗi đúng dòng đúng cột,
//! quyền và phạm vi chi nhánh xét lúc job chạy, bộ lọc của file xuất chỉ làm hẹp.

mod access;
mod columns;

use std::sync::Arc;

use autoxide_kernel::access::{Principal, Scope};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::tests::{ALL, Tree, id, ok, ok_as, on_sale, pan, simple};

use self::lab::Storage;

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod lab {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

const IMPORTS: &str = "/api/v1/kernel/imports";
const EXPORTS: &str = "/api/v1/kernel/exports";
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
        .provide::<dyn Storage>(Arc::new(MemoryStorage::new()))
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

/// Xin xuất `catalog.<kind>` với bộ lọc `filters` (chưa chạy job); trả ID.
async fn start_export(app: &TestApp, who: &str, kind: &str, filters: Value) -> String {
    let body = json!({"exporter": format!("catalog.{kind}"), "filters": filters});
    let answer = app.request(Method::POST, EXPORTS).token(who).json(body).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
    id(&answer.json()["data"])
}

async fn download(app: &TestApp, who: &str, export: &str) -> (StatusCode, String) {
    let uri = format!("{EXPORTS}/{export}/download");
    let answer = app.request(Method::GET, &uri).token(who).send().await.unwrap();
    (answer.status_code(), answer.text().to_string())
}

/// Xuất và tải file về. Mọi ô được đặt trong ngoặc kép (core chỉ đặt khi cần), để chỗ gọi tìm và sửa được đúng một ô.
pub(crate) async fn export(app: &TestApp, who: &str, kind: &str) -> String {
    filtered(app, who, kind, json!({})).await
}

async fn filtered(app: &TestApp, who: &str, kind: &str, filters: Value) -> String {
    let export = start_export(app, who, kind, filters).await;
    drain(app).await;
    let (status, file) = download(app, who, &export).await;
    assert_eq!(status, StatusCode::OK, "{kind}: {file}");
    quoted(&file)
}

fn quoted(file: &str) -> String {
    let mut out = String::new();
    // Đang ở trong một ô có ngoặc kép; ô không có ngoặc kép thì thêm ở hai đầu.
    let (mut inside, mut bare) = (false, false);
    let mut start = true;
    for character in file.chars() {
        if start && character != '\u{feff}' {
            start = false;
            bare = character != '"';
            if bare {
                out.push('"');
            }
        }
        if !bare && character == '"' {
            inside = !inside;
        }
        let ends = !inside && matches!(character, ',' | '\r' | '\n');
        if ends && bare {
            out.push('"');
        }
        bare &= !ends;
        out.push(character);
        start |= ends && character != '\r';
    }
    out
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
