//! Chỗ DUY NHẤT mà test của module dùng phần thử nghiệm của core (`autoxide_kernel::unstable`): core đổi chúng thì chỉ sửa
//! ở đây. Mã chạy thật không dùng (`docs/DECISIONS.md`).

pub(crate) use kit::*;

// Khối `mod … {}` ngay trong file: luật `unstable-feature` của core chỉ bỏ qua mã test viết ở dạng này.
#[cfg(test)]
mod kit {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use autoxide_kernel::access::{Principal, Recheck};
    use autoxide_kernel::error::Error;
    use autoxide_kernel::event::{Actor, Event, EventInfo, Outbox};
    use autoxide_kernel::http::Schema;
    use autoxide_kernel::migration::prelude::*;
    use autoxide_kernel::migration::{
        HelperTable, ModuleMigrations, drop_helper_tables, helper_tables,
    };
    use autoxide_kernel::module::{Later, Manifest, Module, StartContext};
    use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId};
    use autoxide_kernel::unstable::access::{Authenticator, PermissionCatalog, StepUp};
    pub(crate) use autoxide_kernel::unstable::db::SqlQueries;
    pub(crate) use autoxide_kernel::unstable::entitlement::Entitlements;
    use autoxide_kernel::unstable::entitlement::{Limit, TenantAccess, TenantEntitlements};
    use autoxide_kernel::unstable::migration::Migrator;
    pub(crate) use autoxide_kernel::unstable::tenancy::OrgNodes;
    use autoxide_testkit::TestApp;

    /// Đứng thay module `organizations`: nút nào có trong cây thì gắn được tên miền (đã xin core, `docs/CORE-REQUESTS.md`).
    pub(crate) struct Nodes;

    #[autoxide_kernel::async_trait]
    impl OrgNodes for Nodes {
        async fn has_node(&self, tenant: &TenantContext, org: OrgId) -> Result<bool, Error> {
            OrgTree::contains(&tenant.db().read_latest(), tenant.id(), org).await
        }
    }

    /// Gói dịch vụ giả của mọi khách (trừ khách mặc định); khoá thì khách chỉ đọc.
    #[derive(Default)]
    pub(crate) struct FakePlan(AtomicBool);

    impl FakePlan {
        pub(crate) fn lock(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[autoxide_kernel::async_trait]
    impl Entitlements for FakePlan {
        async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
            let mut plan = TenantEntitlements::default().enable_module("content");
            if self.0.load(Ordering::SeqCst) {
                plan.access = TenantAccess::ReadOnly;
            }
            Ok(Arc::new(plan))
        }

        async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
            Ok(())
        }

        async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
            Ok(())
        }

        async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
            Ok(())
        }

        async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
            Ok(())
        }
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
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
    }
}
