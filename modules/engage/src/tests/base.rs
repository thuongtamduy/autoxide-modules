//! Test khung của module: khởi động, công tắc theo khách, bảng đúng luật.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{PeoplePage, PersonalData, Subject, SubjectData, USER_DELETED};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use super::*;
use crate::people::{People, PersonPart};
use crate::switches::{Part, Switches};

#[tokio::test]
async fn khoi_dong_va_binh_luan_tat_san() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        assert!(app.module_names().contains(&"engage"));
        let answer = app.get("/api/v1/engage/public/features").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        let shown = &answer.json()["data"];
        assert_eq!(*shown, json!({"forms": true, "newsletter": true, "comments": false}));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cong_tac_theo_tung_khach() {
    TestDatabase::run(async |test| {
        let app = builder(test).tenant("a").tenant_dedicated("b").build().await.unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let settings = Arc::new(FakeTenantSettings::default());
        let switches = Switches::new(Some(settings.clone()));
        settings.set(a.id(), "engage.comments_enabled", "true");
        settings.set(a.id(), "engage.forms_enabled", "false");
        // Giá trị sai dạng coi như chưa đặt.
        settings.set(a.id(), "engage.newsletter_enabled", "có");

        assert!(switches.is_on(&a, Part::Comments).await.unwrap());
        assert!(!switches.is_on(&a, Part::Forms).await.unwrap());
        assert!(switches.is_on(&a, Part::Newsletter).await.unwrap());
        // Khách khác không bị ảnh hưởng.
        assert!(!switches.is_on(&b, Part::Comments).await.unwrap());
        assert!(switches.is_on(&b, Part::Forms).await.unwrap());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cong_tac_chi_nhan_true_hay_false() {
    TestDatabase::run(async |test| {
        let app =
            builder(test).user("ada", 0xada, &["kernel.settings.manage"]).build().await.unwrap();
        let put = async |value: &str| {
            app.put("/api/v1/kernel/settings/engage.comments_enabled")
                .token("ada")
                .json(json!({"value": value}))
                .send()
                .await
                .unwrap()
        };
        let wrong = put("yes").await;
        assert_eq!(wrong.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", wrong.json());
        assert_eq!(wrong.json()["errors"][0]["code"], "choice");
        assert!(put("true").await.status_code().is_success());
        let answer = app.get("/api/v1/engage/public/features").send().await.unwrap();
        assert_eq!(answer.json()["data"]["comments"], true);
    })
    .await
    .unwrap();
}

/// Module rỗng mang tên một module của core mà `engage` khai phụ thuộc: danh sách module có bản đang TẮT thì kernel kiểm
/// đủ phụ thuộc.
pub(super) struct Stub(pub(super) &'static str);

impl Module for Stub {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.0, "Stand-in for a module of the core.")
    }

    fn start(&mut self, _context: &mut StartContext<'_>) -> Result<(), Error> {
        Ok(())
    }
}

/// Tắt module (AUTOXIDE_MODULES) thì chương trình vẫn khởi động, việc dọn theo hạn lưu đăng ký được.
#[tokio::test]
async fn module_tat_van_dang_ky_viec_don() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module(Stub("auth"))
            .module(Stub("mail"))
            .module(content::module())
            .module_turned_off(crate::module())
            .build()
            .await
            .unwrap();
        assert!(!app.module_names().contains(&"engage"));
    })
    .await
    .unwrap();
}

/// Điều `cargo autoxide check` không thấy từ mã nguồn, hỏi thẳng database: mọi bảng thuộc module (`engage_…`), không
/// foreign key ra ngoài, bảng cấp khách có `tenant_id` đứng đầu mọi key và index.
#[tokio::test]
async fn bang_theo_dung_luat() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        let connection = test.connect().await.unwrap();
        let ownership =
            autoxide_testkit::schema_ownership_violations(&connection, &app.module_names())
                .await
                .unwrap();
        assert_eq!(ownership, Vec::<String>::new());

        let snapshot = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
        let control_plane = app.control_plane_tables();
        let tenancy = autoxide_testkit::schema_tenancy_violations(&snapshot, &control_plane);
        assert_eq!(tenancy, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Một phần giả: đếm lần quên, và có thể hỏng.
struct FakePart {
    name: &'static str,
    broken: bool,
    forgotten: std::sync::atomic::AtomicUsize,
}

#[autoxide_kernel::async_trait]
impl PersonPart for FakePart {
    fn name(&self) -> &'static str {
        self.name
    }

    async fn export(&self, _tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        Ok(json!({"id": user_id}))
    }

    async fn forget(&self, _tenant: &TenantContext, _user_id: Uuid) -> Result<(), Error> {
        if self.broken {
            return Err(Error::internal("broken"));
        }
        self.forgotten.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// Mỗi phần nêu một người chung và một người riêng.
    async fn people(&self, _: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let own = u128::try_from(self.name.len()).unwrap();
        Ok(page.merge([vec![Uuid::from_u128(100), Uuid::from_u128(own)]]))
    }

    async fn export_subject(&self, _: &TenantContext, subject: &Subject) -> Result<Value, Error> {
        Ok(if *subject == Subject::Phone("+84912345678".to_owned()) {
            json!(1)
        } else {
            Value::Null
        })
    }

    async fn forget_subject(&self, tenant: &TenantContext, _: &Subject) -> Result<(), Error> {
        self.forget(tenant, Uuid::nil()).await
    }
}

/// Kernel chỉ nhận một phần dữ liệu cá nhân mỗi module: `people.rs` gom ba phần; một phần hỏng không chặn phần khác.
#[tokio::test]
async fn du_lieu_ca_nhan_gom_moi_phan() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        let part = |name, broken| {
            Arc::new(FakePart { name, broken, forgotten: std::sync::atomic::AtomicUsize::new(0) })
        };
        let (broken, fine) = (part("forms", true), part("comments", false));
        let people = People { parts: vec![broken, fine.clone()] };
        let user = Uuid::now_v7();
        let tenant = app.default_tenant();
        let listed = modules_common::people_check::listed(&people, &tenant).await.unwrap();
        assert_eq!(listed, [5, 8, 100].map(Uuid::from_u128), "gộp các phần, mỗi người một lần");
        let exported = PersonalData::export(&people, &tenant, user).await.unwrap();
        assert_eq!(exported, json!({"forms": {"id": user}, "comments": {"id": user}}));

        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            USER_DELETED,
            json!({"before": {"id": user}, "after": null}),
        );
        assert!(people.handle(&deleted).await.is_err(), "the kernel must deliver it again");
        assert_eq!(fine.forgotten.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Người không có tài khoản: như vậy, và phần không giữ gì thì không có mặt.
        let phone = Subject::Phone("+84912345678".to_owned());
        let email = Subject::Email("ada@example.com".to_owned());
        let exported = SubjectData::export(&people, &tenant, &phone).await.unwrap();
        assert_eq!(exported, json!({"forms": 1, "comments": 1}));
        assert!(SubjectData::export(&people, &tenant, &email).await.unwrap().is_null());
        assert!(SubjectData::erase(&people, &tenant, &email).await.is_err());
        assert_eq!(fine.forgotten.load(std::sync::atomic::Ordering::SeqCst), 2);
    })
    .await
    .unwrap();
}
