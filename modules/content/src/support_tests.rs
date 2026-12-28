//! Chỗ DUY NHẤT mà test của module dùng phần thử nghiệm của core (`autoxide_kernel::unstable`): core đổi chúng thì chỉ sửa
//! ở đây. Mã chạy thật không dùng (`docs/DECISIONS.md`).

pub(crate) use kit::*;

// Khối `mod … {}` ngay trong file: luật `unstable-feature` của core chỉ bỏ qua mã test viết ở dạng này.
#[cfg(test)]
mod kit {
    use autoxide_kernel::access::{Principal, Recheck};
    use autoxide_kernel::error::Error;
    use autoxide_kernel::event::{Actor, Event, EventInfo, Outbox};
    use autoxide_kernel::http::Schema;
    use autoxide_kernel::migration::prelude::*;
    use autoxide_kernel::migration::{
        HelperTable, ModuleMigrations, drop_helper_tables, helper_tables,
    };
    use autoxide_kernel::module::{Later, Manifest, Module, StartContext};
    use autoxide_kernel::unstable::access::{Authenticator, PermissionCatalog, StepUp};
    pub(crate) use autoxide_kernel::unstable::db::SqlQueries;
    use autoxide_kernel::unstable::migration::Migrator;
    pub(crate) use autoxide_kernel::unstable::tenancy::{
        RelocationInput, RelocationKind, TenantRelocations,
    };
    use autoxide_testkit::TestApp;

    /// Cài đặt `name` của khách mặc định đã là `value` từ trước khi module kiểm lúc lưu (hay từ một khách vừa gộp vào): ghi thẳng, rồi `who` lưu
    /// một cài đặt vô hại để bộ nhớ đệm cài đặt được đọc lại.
    pub(crate) async fn stored(app: &TestApp, who: &str, name: &str, value: &str) {
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        // raw-sql: bảng của kernel không có record công khai.
        write
            .sql(
                "INSERT INTO kernel_tenant_settings (tenant_id, name, value, secret, updated_at) \
                 VALUES (:owner, :name, :value, :secret, :now)",
            )
            .bind("owner", app.default_tenant().id().as_uuid())
            .bind("name", name.to_owned())
            .bind("value", value.to_owned())
            .bind("secret", false)
            .bind("now", autoxide_kernel::time::Timestamp::now())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let put = app.put("/api/v1/kernel/settings/content.feed_size").token(who);
        let answer = put.json(serde_json::json!({"value": "20"})).send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.text());
    }

    /// Lùi mọi migration từ `first` trở đi (theo thứ tự ngược) rồi nâng lại, trên database đang có dữ liệu của `app`.
    pub(crate) async fn redo_from(app: &TestApp, first: &str) {
        let all = crate::migration::all();
        let at = all.iter().position(|step| step.name() == first).unwrap();
        let steps = u32::try_from(all.len() - at).unwrap();
        let migrator = Migrator::new(vec![ModuleMigrations::new("content", all)]).unwrap();
        migrator.down(app.database(), "content", steps).await.unwrap();
        migrator.up(app.database()).await.unwrap();
    }

    fn migrator() -> Migrator {
        let own = ModuleMigrations::new("content", crate::migration::all());
        Migrator::new(vec![own]).unwrap()
    }

    /// Lùi đúng một bước gần nhất (migration của module, hay bản nâng bảng phụ của kernel xen giữa chúng); trả tên bước
    /// vừa lùi, `None`: đã về database trống.
    pub(crate) async fn step_down(app: &TestApp) -> Option<String> {
        let done = migrator().down(app.database(), "content", 1).await;
        done.unwrap_or_else(|error| panic!("lùi hỏng: {error}")).pop().map(|step| step.name)
    }

    /// Chạy đúng một bước `name`.
    pub(crate) async fn step_up(app: &TestApp, name: &str) {
        let only = |_: &str, step: &str| step == name;
        let done = migrator().up_where(app.database(), &only).await;
        let done = done.unwrap_or_else(|error| panic!("{name}: nâng hỏng: {error}"));
        assert_eq!(done.len(), 1, "{name}: {done:?}");
    }

    /// Bộ kiểm lại quyền theo người dùng giả của `app`, như `StartContext::recheck` trao cho module.
    pub(crate) fn recheck(app: &TestApp) -> Recheck {
        let users = Later::ready(app.api::<dyn Authenticator>());
        let own = vec![("content", crate::permissions::all().to_vec())];
        Recheck::new(users, PermissionCatalog::new(own).unwrap())
    }

    /// `principal` đăng nhập đã lâu, ở khách đánh dấu `permission` là nhạy cảm (phải xác nhận lại).
    pub(crate) fn stale(principal: Principal, permission: &str) -> Principal {
        let step_up = StepUp::new(None, autoxide_kernel::time::Duration::from_mins(10));
        principal.with_step_up(step_up.with_marked([permission.to_owned()]))
    }

    /// Module `auth` giả: chỉ có bảng event, để phát "tài khoản bị xoá" qua bộ phát THẬT của kernel tới mọi module.
    pub(crate) struct Auth;

    impl Module for Auth {
        fn manifest(&self) -> Manifest {
            Manifest::new("auth", "Accounts, for tests.")
                .migrations(|| vec![Box::new(AuthEvents)])
                .events([ACCOUNT_DELETED])
        }

        fn start(&mut self, _: &mut StartContext<'_>) -> Result<(), Error> {
            Ok(())
        }
    }

    struct AuthEvents;

    impl Migration for AuthEvents {
        fn name(&self) -> &'static str {
            "m0001_events"
        }

        fn up(&self, plan: &mut Plan) {
            helper_tables(plan, "auth", &[HelperTable::Events]);
        }

        fn down(&self, plan: &mut Plan) {
            drop_helper_tables(plan, "auth", &[HelperTable::Events]);
        }
    }

    #[derive(Debug, serde::Serialize, Schema)]
    struct Account {
        id: uuid::Uuid,
    }

    /// An account was deleted.
    #[derive(Debug, serde::Serialize, Schema)]
    struct AccountDeleted {
        before: Account,
    }

    impl Event for AccountDeleted {
        const NAME: &'static str = autoxide_kernel::privacy::USER_DELETED;
    }

    const ACCOUNT_DELETED: EventInfo = EventInfo::of::<AccountDeleted>("An account was deleted.");

    /// Tài khoản `user` ở khách mặc định bị xoá: ghi event như `auth`, rồi giao mọi event đang chờ.
    pub(crate) async fn delete_account(app: &TestApp, user: u128) {
        let tenant = app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        let event = AccountDeleted { before: Account { id: uuid::Uuid::from_u128(user) } };
        Outbox::standalone("auth", [ACCOUNT_DELETED])
            .record(&transaction, &tenant, Actor::system(), None, &event)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        deliver(app).await;
    }

    /// Giao mọi event đang chờ, như bộ phát của máy chủ.
    pub(crate) async fn deliver(app: &TestApp) {
        while app.deliver_events().await.unwrap() > 0 {}
    }
}
