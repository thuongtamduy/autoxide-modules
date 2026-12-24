//! Đổi slug thì địa chỉ cũ chuyển hướng: một bước, không vòng, không che thứ đang bán, không lộ thứ đang ẩn.

use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::{at, at_site, setting};
use crate::tests::categories::category;
use crate::tests::concurrency::race;
use crate::tests::{Tree, app, id, ok, on_sale, pan, public, public_names, simple};

fn slug(locale: &str, name: &str, slug: &str) -> Option<Value> {
    Some(json!({"translations": [{"locale": locale, "name": name, "slug": slug}]}))
}

#[tokio::test]
async fn doi_slug_san_pham() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = on_sale(&app, "ada", pan()).await;
        let uri = format!("/products/{}", id(&made));
        assert_eq!(at(&app, "/san-pham/chao-gang").await, "product");
        assert_eq!(at(&app, "/en/san-pham/cast-iron-pan/?x=1").await, "product");
        assert_eq!(at(&app, "/en/san-pham/chao-gang").await, "404", "slug của ngôn ngữ khác");
        for next in ["b", "c"] {
            ok(&app, "PATCH", &uri, slug("vi", "Chảo gang", next)).await;
        }
        // Mọi địa chỉ cũ tới thẳng địa chỉ hiện tại; ngôn ngữ kia không đổi.
        for old in ["chao-gang", "b"] {
            assert_eq!(at(&app, &format!("/san-pham/{old}")).await, "301 /san-pham/c", "{old}");
        }
        assert_eq!(at(&app, "/en/san-pham/cast-iron-pan").await, "product");
        assert_eq!(at(&app, "/en/san-pham/b").await, "404");
        // Quay về địa chỉ cũ: không vòng lặp.
        ok(&app, "PATCH", &uri, slug("vi", "Chảo gang", "chao-gang")).await;
        assert_eq!(at(&app, "/san-pham/chao-gang").await, "product");
        for old in ["b", "c"] {
            assert_eq!(at(&app, &format!("/san-pham/{old}")).await, "301 /san-pham/chao-gang");
        }
        // Bỏ một ngôn ngữ: 410 ở mọi địa chỉ của nó; thêm lại thì địa chỉ cũ lại dẫn đi.
        ok(&app, "PATCH", &uri, slug("en", "Pan", "pan")).await;
        ok(&app, "PATCH", &uri, Some(json!({"remove_locales": ["en"]}))).await;
        for old in ["cast-iron-pan", "pan"] {
            assert_eq!(at(&app, &format!("/en/san-pham/{old}")).await, "410", "{old}");
        }
        ok(&app, "PATCH", &uri, slug("en", "New pan", "new-pan")).await;
        for old in ["cast-iron-pan", "pan"] {
            assert_eq!(at(&app, &format!("/en/san-pham/{old}")).await, "301 /en/san-pham/new-pan");
        }
    })
    .await
    .unwrap();
}

/// Sản phẩm nháp không có địa chỉ: đổi slug không để lại gì, tạo ở địa chỉ cũ của hàng khác không lấy mất nó; mở bán rồi thì lấy.
#[tokio::test]
async fn khong_lo_ban_nhap_khong_chiem_dia_chi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let pan = on_sale(&app, "ada", simple("Chảo", "A")).await;
        let pan_uri = format!("/products/{}", id(&pan));
        ok(&app, "PATCH", &pan_uri, slug("vi", "Chảo", "chao-moi")).await;
        assert_eq!(at(&app, "/san-pham/chao").await, "301 /san-pham/chao-moi");

        // Tên trùng: slug tự sinh tránh địa chỉ cũ của hàng khác.
        let twin = ok(&app, "POST", "/products", Some(simple("Chảo", "B"))).await;
        assert_eq!(twin["translations"][0]["slug"], "chao-2");
        let twin_uri = format!("/products/{}", id(&twin));
        assert_eq!(at(&app, "/san-pham/chao-2").await, "404", "bản nháp");
        ok(&app, "PATCH", &twin_uri, slug("vi", "Chảo", "chao")).await;
        assert_eq!(at(&app, "/san-pham/chao-2").await, "404", "nháp đổi slug không để lại gì");
        assert_eq!(at(&app, "/san-pham/chao").await, "301 /san-pham/chao-moi", "nháp không lấy");
        ok(&app, "PATCH", &twin_uri, slug("vi", "Chảo", "chao-3")).await;
        assert_eq!(at(&app, "/san-pham/chao").await, "301 /san-pham/chao-moi");

        // Mở bán ở đó thì người đọc tới nó; rời đi thì địa chỉ theo nó.
        ok(&app, "PATCH", &twin_uri, slug("vi", "Chảo", "chao")).await;
        ok(&app, "POST", &format!("{twin_uri}/put-on-sale"), None).await;
        assert_eq!(at(&app, "/san-pham/chao").await, "product");
        assert_eq!(public_names(&app, "/products?locale=vi").await.len(), 2);
        ok(&app, "PATCH", &twin_uri, slug("vi", "Chảo", "chao-3")).await;
        assert_eq!(at(&app, "/san-pham/chao").await, "301 /san-pham/chao-3");

        // Đích không hiện nữa (khách đổi tiền tệ, chưa có giá mới): địa chỉ cũ không nói nó ở đâu.
        assert!(setting(&app, "catalog.currency", "USD").await.is_success());
        assert_eq!(at(&app, "/san-pham/chao").await, "404");
    })
    .await
    .unwrap();
}

/// Hàng ngừng bán: còn trang, ghi "ngừng bán", địa chỉ cũ vẫn dẫn tới; không ở danh sách.
#[tokio::test]
async fn hang_ngung_ban_con_trang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = on_sale(&app, "ada", simple("Áo", "AO")).await;
        let uri = format!("/products/{}", id(&made));
        let (_, page) = public(&app, "/products/ao?locale=vi").await;
        assert_eq!(page["data"]["sale_status"], "on_sale");
        ok(&app, "POST", &format!("{uri}/stop-selling"), None).await;
        ok(&app, "PATCH", &uri, slug("vi", "Áo", "ao-cu")).await;
        assert_eq!(at(&app, "/san-pham/ao").await, "301 /san-pham/ao-cu");
        let (_, page) = public(&app, "/products/ao-cu?locale=vi").await;
        assert_eq!(page["data"]["sale_status"], "discontinued", "{page}");
        assert_eq!(public_names(&app, "/products?locale=vi").await, Vec::<String>::new());
        assert_eq!(public_names(&app, "/products?locale=vi&q=ao").await, Vec::<String>::new());
        // Tắt hết biến thể sau khi ngừng bán: trang vẫn còn.
        let variant = format!("{uri}/variants/{}", id(&made["variants"][0]));
        ok(&app, "PATCH", &variant, Some(json!({"active": false}))).await;
        let (_, page) = public(&app, "/products/ao-cu?locale=vi").await;
        assert_eq!(page["data"]["variants"], json!([]));
        // Bản nháp chưa từng bán thì không.
        ok(&app, "POST", "/products", Some(simple("Nháp", "N"))).await;
        assert_eq!(at(&app, "/san-pham/nhap").await, "404");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn danh_muc_va_thuong_hieu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let kitchen = category(&app, "Bếp", None).await;
        let pans = category(&app, "Chảo", Some(&kitchen)).await;
        let (kitchen, pans) = (format!("/categories/{kitchen}"), format!("/categories/{pans}"));
        assert_eq!(at(&app, "/danh-muc/chao").await, "category");
        ok(&app, "PATCH", &pans, slug("vi", "Chảo", "chao-cac-loai")).await;
        assert_eq!(at(&app, "/danh-muc/chao").await, "301 /danh-muc/chao-cac-loai");
        // Danh mục cha ẩn: con của nó cũng ẩn, địa chỉ cũ không nói tên mới; đổi tên lúc ẩn thì hiện lại vẫn dẫn đúng.
        ok(&app, "PATCH", &kitchen, Some(json!({"visible": false}))).await;
        assert_eq!(at(&app, "/danh-muc/chao").await, "404");
        ok(&app, "PATCH", &pans, slug("vi", "Chảo", "bi-mat")).await;
        assert_eq!(at(&app, "/danh-muc/chao-cac-loai").await, "404");
        ok(&app, "PATCH", &kitchen, Some(json!({"visible": true}))).await;
        for old in ["chao", "chao-cac-loai"] {
            assert_eq!(at(&app, &format!("/danh-muc/{old}")).await, "301 /danh-muc/bi-mat");
        }
        // Xoá khi đang hiện: 410; xoá khi đang ẩn: như chưa từng có.
        ok(&app, "DELETE", &pans, None).await;
        for old in ["chao", "chao-cac-loai", "bi-mat"] {
            assert_eq!(at(&app, &format!("/danh-muc/{old}")).await, "410", "{old}");
        }
        let hidden = json!({"visible": false, "translations": [{"locale": "vi", "name": "Kín"}]});
        let hidden = id(&ok(&app, "POST", "/categories", Some(hidden)).await);
        let hidden = format!("/categories/{hidden}");
        ok(&app, "PATCH", &hidden, slug("vi", "Kín", "kin-2")).await;
        ok(&app, "DELETE", &hidden, None).await;
        for old in ["kin", "kin-2"] {
            assert_eq!(at(&app, &format!("/danh-muc/{old}")).await, "404", "{old}");
        }
        // Danh mục mới ở địa chỉ đã gỡ thắng.
        category(&app, "Chảo", None).await;
        assert_eq!(at(&app, "/danh-muc/chao").await, "category");

        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Mộc"}))).await);
        let brand = format!("/brands/{brand}");
        ok(&app, "PATCH", &brand, Some(json!({"slug": "bep-moc"}))).await;
        assert_eq!(at(&app, "/thuong-hieu/bep-moc").await, "brand");
        assert_eq!(at(&app, "/en/thuong-hieu/moc").await, "301 /en/thuong-hieu/bep-moc");
        ok(&app, "DELETE", &brand, None).await;
        assert_eq!(at(&app, "/thuong-hieu/moc").await, "410");
        for (path, code) in [
            ("/", "404"),
            ("/san-pham", "404"),
            ("/gi-do/chao", "404"),
            ("a", "400"),
            ("/a/../b", "400"),
        ] {
            assert_eq!(at(&app, path).await, code, "{path}");
        }
    })
    .await
    .unwrap();
}

/// Hai website dùng chung không gian slug: địa chỉ cũ của website này không bị website kia lấy, và không dẫn sang hàng của website kia.
#[tokio::test]
async fn dia_chi_cu_theo_website() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id());
        let tree = Tree::planned(root).plant(&app, None).await;
        let sites = json!({"a": {"org_id": tree.a.as_uuid()}, "b": {"org_id": tree.b.as_uuid()}});
        assert!(setting(&app, "content.sites", &sites.to_string()).await.is_success());
        let sell = async |app: &TestApp, name: &str, sku: &str, org: uuid::Uuid| {
            let mut body = simple(name, sku);
            body["org_id"] = json!(org);
            format!("/products/{}", id(&on_sale(app, "ada", body).await))
        };
        let of_a = sell(&app, "Áo", "A", tree.a.as_uuid()).await;
        ok(&app, "PATCH", &of_a, slug("vi", "Áo", "ao-a")).await;
        let of_b = sell(&app, "Khác", "B", tree.b.as_uuid()).await;
        ok(&app, "PATCH", &of_b, slug("vi", "Khác", "ao")).await;
        assert_eq!(at_site(&app, "/san-pham/ao", "&site=a").await, "301 /san-pham/ao-a");
        assert_eq!(at_site(&app, "/san-pham/ao", "&site=b").await, "product");
        assert_eq!(at_site(&app, "/san-pham/khac", "&site=a").await, "404", "không lộ hàng của B");
        ok(&app, "PATCH", &of_b, slug("vi", "Khác", "ao-b")).await;
        assert_eq!(at_site(&app, "/san-pham/ao", "&site=a").await, "301 /san-pham/ao-a");
        assert_eq!(at_site(&app, "/san-pham/ao", "&site=b").await, "301 /san-pham/ao-b");
        assert_eq!(at_site(&app, "/san-pham/ao-a", "&site=b").await, "404");
        assert_eq!(at_site(&app, "/san-pham/ao", "&site=x").await, "404");
    })
    .await
    .unwrap();
}

/// Hai lệnh cùng lúc trên một địa chỉ: một hàng rời đi, một hàng vào. Dù bên nào trước, địa chỉ luôn dẫn tới đúng một hàng đang bán.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn roi_va_chiem_dia_chi_cung_luc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for round in 0..6 {
            let name = |who: &str| format!("{who} {round}");
            let first = on_sale(&app, "ada", simple(&name("Một"), &format!("M{round}"))).await;
            let second = on_sale(&app, "ada", simple(&name("Hai"), &format!("H{round}"))).await;
            let (first, second) =
                (format!("/products/{}", id(&first)), format!("/products/{}", id(&second)));
            let (spot, away) = (format!("mot-{round}"), format!("mot-moi-{round}"));
            let results = race(
                &app,
                ("PATCH", &first, "*", slug("vi", "Một", &away)),
                ("PATCH", &second, "*", slug("vi", "Hai", &spot)),
            )
            .await;
            let found = at(&app, &format!("/san-pham/{spot}")).await;
            if results[1].0 == 200 {
                assert_eq!(found, "product");
                // Hàng vào sau mà rời đi thì địa chỉ theo nó.
                let next = format!("hai-moi-{round}");
                ok(&app, "PATCH", &second, slug("vi", "Hai", &next)).await;
                let found = at(&app, &format!("/san-pham/{spot}")).await;
                assert_eq!(found, format!("301 /san-pham/{next}"));
            } else {
                assert_eq!(results[1], (409, "catalog.slug_taken".to_owned()));
                assert_eq!(found, format!("301 /san-pham/{away}"));
            }
        }
    })
    .await
    .unwrap();
}
