//! Test ngôn ngữ của menu: chuẩn hoá mã, danh sách cho phép, rơi về ngôn ngữ mặc định ở endpoint công khai, cài đặt
//! theo khách.

use autoxide_kernel::access::Principal;
use autoxide_kernel::event::Outbox;
use content::api::Content;

use super::*;
use crate::config::{Config, LocaleResolver};
use crate::service::{MenuService, NewMenu};

async fn create(app: &TestApp, body: Value) -> (StatusCode, Value) {
    create_menu(app, "ada", body).await
}

#[tokio::test]
async fn ma_ngon_ngu_duoc_chuan_hoa_khi_tao_va_khi_doc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (status, created) =
            create(&app, json!({"name": "Footer", "location": "footer", "locale": "EN"})).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["locale"], "en");
        // `en` và `EN` là một menu: tạo lần hai là trùng.
        let (status, again) =
            create(&app, json!({"name": "Footer 2", "location": "footer", "locale": "en"})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{again}");
        // Đọc công khai không phân biệt hoa thường.
        let read = app.get("/api/v1/menus/public/footer?locale=EN").send().await.unwrap();
        assert_eq!(read.status_code(), StatusCode::OK, "{}", read.json());
        assert_eq!(read.json()["data"]["locale"], "en");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ngon_ngu_ngoai_danh_sach_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (status, problem) =
            create(&app, json!({"name": "Menu", "location": "header", "locale": "fr"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(problem["code"], "menus.locale_not_allowed");
        assert_eq!(
            problem["detail"],
            "Ngôn ngữ `fr` chưa được bật ở đây. Ngôn ngữ cho phép: vi, en."
        );
        let (status, problem) =
            create(&app, json!({"name": "Menu", "location": "header", "locale": "Tiếng Việt"}))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(problem["code"].as_str().unwrap().contains("validation"), "{problem}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thieu_menu_o_ngon_ngu_hoi_thi_roi_ve_ngon_ngu_mac_dinh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, version) = header_menu(&app).await;
        let _ = version;
        let uri = "/api/v1/menus/public/header";
        let vi = app.get(&format!("{uri}?locale=vi")).send().await.unwrap();
        let en = app.get(&format!("{uri}?locale=en")).send().await.unwrap();
        let none = app.get(uri).send().await.unwrap();
        for answer in [&vi, &en, &none] {
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
            assert_eq!(answer.json()["data"]["locale"], "vi");
        }
        // Thân giống nhau thì ETag giống nhau (cùng nội dung); chính sách cache vẫn công khai, có `Vary`.
        assert_eq!(en.header("etag"), vi.header("etag"));
        assert!(en.header("cache-control").starts_with("public"));
        assert!(
            en.header("vary").to_lowercase().contains("accept-language"),
            "{}",
            en.header("vary")
        );

        // Khi menu `en` được tạo: trả đúng `en`, ETag khác; vị trí khác không có menu: 404.
        let (status, _) =
            create(&app, json!({"name": "Main", "location": "header", "locale": "en"})).await;
        assert_eq!(status, StatusCode::CREATED);
        let en_now = app.get(&format!("{uri}?locale=en-US")).send().await.unwrap();
        // `en-US` không có menu và không phải ngôn ngữ cho phép: vẫn rơi về `vi`, không phải `en`.
        assert_eq!(en_now.json()["data"]["locale"], "vi");
        let en_now = app.get(&format!("{uri}?locale=en")).send().await.unwrap();
        assert_eq!(en_now.json()["data"]["locale"], "en");
        assert_ne!(en_now.header("etag"), vi.header("etag"));
        let missing = app.get("/api/v1/menus/public/footer?locale=en").send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(missing.json()["code"], "menus.public_menu_not_found");
    })
    .await
    .unwrap();
}

/// Content giả: các test dưới đây chỉ cần menu, không cần bài viết.
struct NoEntries;

#[autoxide_kernel::async_trait]
impl Content for NoEntries {
    async fn entry_exists(
        &self,
        _tenant: &autoxide_kernel::tenancy::TenantContext,
        _id: Uuid,
    ) -> Result<bool, autoxide_kernel::error::Error> {
        Ok(false)
    }

    async fn entry_unit(
        &self,
        _tenant: &autoxide_kernel::tenancy::TenantContext,
        _id: Uuid,
    ) -> Result<Option<Uuid>, autoxide_kernel::error::Error> {
        Ok(None)
    }

    async fn site(
        &self,
        _tenant: &autoxide_kernel::tenancy::TenantContext,
        _site: content::api::SiteChoice<'_>,
    ) -> Result<content::api::SiteScope, autoxide_kernel::error::Error> {
        Ok(content::api::SiteScope::Tenant(Default::default()))
    }

    async fn published_entries(
        &self,
        _tenant: &autoxide_kernel::tenancy::TenantContext,
        _ids: &[Uuid],
    ) -> Result<Vec<content::api::PublishedEntry>, autoxide_kernel::error::Error> {
        Ok(Vec::new())
    }

    async fn terms(
        &self,
        _tenant: &autoxide_kernel::tenancy::TenantContext,
        _ids: &[Uuid],
        _locale: &str,
    ) -> Result<Vec<content::api::TermInfo>, autoxide_kernel::error::Error> {
        Ok(Vec::new())
    }

    async fn children_of_categories_in(
        &self,
        _tenant: &autoxide_kernel::tenancy::TenantContext,
        _parent_ids: &[Uuid],
        _locale: &str,
        _limit_per_parent: u32,
        _units: Option<&[Uuid]>,
    ) -> Result<Vec<content::api::TermInfo>, autoxide_kernel::error::Error> {
        Ok(Vec::new())
    }
}

/// Cài đặt theo khách thắng cấu hình chung; đổi có hiệu lực ngay; gỡ thì về cấu hình chung.
#[tokio::test]
async fn ngon_ngu_theo_cai_dat_cua_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let settings = Arc::new(autoxide_testkit::FakeTenantSettings::default());
        let service = MenuService::new(
            Outbox::standalone("menus", crate::events::all()),
            Arc::new(NoEntries),
            LocaleResolver::new(Config::default(), Some(settings.clone())),
            crate::public_cache::PublicCache::new(0),
        );
        let principal = Principal::new(Uuid::from_u128(ADA), EDITOR.map(str::to_owned));
        let new = |locale: &str| NewMenu {
            name: "Menu".to_owned(),
            location: "header".to_owned(),
            locale: locale.to_owned(),
            org_id: None,
        };
        settings.set(tenant.id(), "menus.locales", "en, ja");
        settings.set(tenant.id(), "menus.default_locale", "ja");
        // `vi` (mặc định chung) không còn được phép.
        let error = service.create_menu(&tenant, &principal, new("vi")).await.unwrap_err();
        assert_eq!(error.code(), "menus.locale_not_allowed");
        service.create_menu(&tenant, &principal, new("ja")).await.unwrap();
        // Hỏi `en` (không có menu): rơi về `ja` của khách, không phải `vi` chung.
        let menu = service
            .public_menu(&tenant, content::api::SiteChoice::Tenant, "header", Some("en"))
            .await
            .unwrap();
        assert_eq!(menu.locale, "ja");
        let menu = service
            .public_menu(&tenant, content::api::SiteChoice::Tenant, "header", None)
            .await
            .unwrap();
        assert_eq!(menu.locale, "ja");
        // Gỡ cài đặt: về cấu hình chung (`vi`, `en`).
        settings.remove(tenant.id(), "menus.locales");
        settings.remove(tenant.id(), "menus.default_locale");
        assert!(service.create_menu(&tenant, &principal, new("vi")).await.is_ok());
        let menu = service
            .public_menu(&tenant, content::api::SiteChoice::Tenant, "header", Some("en"))
            .await
            .unwrap();
        assert_eq!(menu.locale, "vi");
    })
    .await
    .unwrap();
}

/// Ngôn ngữ đã bị gỡ khỏi danh sách cho phép: menu cũ của nó còn trong database nhưng không được phát nữa; hỏi tới nó
/// (hay là mặc định cũ) thì rơi về ngôn ngữ mặc định hiện tại như khi thiếu menu.
#[tokio::test]
async fn ngon_ngu_da_go_khoi_danh_sach_khong_duoc_phat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let settings = Arc::new(autoxide_testkit::FakeTenantSettings::default());
        let service = MenuService::new(
            Outbox::standalone("menus", crate::events::all()),
            Arc::new(NoEntries),
            LocaleResolver::new(Config::default(), Some(settings.clone())),
            crate::public_cache::PublicCache::new(0),
        );
        let principal = Principal::new(Uuid::from_u128(ADA), EDITOR.map(str::to_owned));
        for locale in ["vi", "en"] {
            let new = NewMenu {
                name: "Menu".to_owned(),
                location: "header".to_owned(),
                locale: locale.to_owned(),
                org_id: None,
            };
            service.create_menu(&tenant, &principal, new).await.unwrap();
        }
        // Còn cho phép cả hai: hỏi gì được nấy.
        assert_eq!(
            service
                .public_menu(&tenant, content::api::SiteChoice::Tenant, "header", Some("vi"))
                .await
                .unwrap()
                .locale,
            "vi"
        );
        // Gỡ `vi` (và mặc định cũ `vi` không còn trong danh sách nên lấy ngôn ngữ đầu: `en`).
        settings.set(tenant.id(), "menus.locales", "en");
        for asked in [Some("vi"), Some("VI"), None] {
            let menu = service
                .public_menu(&tenant, content::api::SiteChoice::Tenant, "header", asked)
                .await
                .unwrap();
            assert_eq!(menu.locale, "en", "{asked:?}");
        }
        // Qua endpoint công khai cũng vậy (cài đặt thật của app đọc qua HTTP không dựng được ở đây, nên chỉ kiểm
        // service: handler chỉ gọi đúng hàm này).
        // Ngôn ngữ mặc định không có menu thì 404, không lộ menu của ngôn ngữ đã gỡ.
        settings.set(tenant.id(), "menus.locales", "ja");
        let error = service
            .public_menu(&tenant, content::api::SiteChoice::Tenant, "header", Some("vi"))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "menus.public_menu_not_found");
    })
    .await
    .unwrap();
}

/// Bộ nhớ đệm đang bật (M7): gỡ một ngôn ngữ hay đổi ngôn ngữ mặc định có hiệu lực ngay, không trả bản cũ tới hết TTL.
#[tokio::test]
async fn go_ngon_ngu_khong_tra_ban_cu_trong_bo_nho_dem() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let settings = Arc::new(autoxide_testkit::FakeTenantSettings::default());
        let service = MenuService::new(
            Outbox::standalone("menus", crate::events::all()),
            Arc::new(NoEntries),
            LocaleResolver::new(Config::default(), Some(settings.clone())),
            crate::public_cache::PublicCache::new(600),
        );
        let principal = Principal::new(Uuid::from_u128(ADA), EDITOR.map(str::to_owned));
        for locale in ["vi", "en"] {
            let new = NewMenu {
                name: "Menu".to_owned(),
                location: "header".to_owned(),
                locale: locale.to_owned(),
                org_id: None,
            };
            service.create_menu(&tenant, &principal, new).await.unwrap();
        }
        let served = async |asked: &str| {
            service
                .public_menu(&tenant, content::api::SiteChoice::Tenant, "header", Some(asked))
                .await
                .map(|menu| menu.locale)
                .map_err(|error| error.code().to_owned())
        };
        // Đổ đầy bộ nhớ đệm.
        assert_eq!(served("en").await.unwrap(), "en");
        assert_eq!(served("vi").await.unwrap(), "vi");
        assert_eq!(served("fr").await.unwrap(), "vi");
        // Gỡ `en`: hỏi `en` rơi về mặc định ngay.
        settings.set(tenant.id(), "menus.locales", "vi");
        assert_eq!(served("en").await.unwrap(), "vi");
        // Gỡ `vi`, chỉ còn ngôn ngữ chưa có menu: không còn gì để phát, kể cả bản đang trong bộ nhớ đệm.
        settings.set(tenant.id(), "menus.locales", "ja");
        for asked in ["vi", "en", "fr"] {
            assert_eq!(served(asked).await.unwrap_err(), "menus.public_menu_not_found", "{asked}");
        }
    })
    .await
    .unwrap();
}
