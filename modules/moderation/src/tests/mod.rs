//! Test của module, trên database `TEST_DATABASE_URL` chọn: không đặt là SQLite, URL `postgres://…` là PostgreSQL.
//! Chạy trên cả hai — `./check.sh` làm việc đó.
//!
//! Nguồn dữ liệu ở đây là một module `shop` giả ([`kit::Shop`]): hàng nằm trong bộ nhớ, event đi qua outbox và bộ phát THẬT của core. Ghép với
//! bốn module thật: `server/tests/moderation.rs`.

mod advise;
mod ai_away;
mod ai_kit;
mod ai_limits;
mod ai_pictures;
mod ai_races;
mod ai_scan;
mod ai_settings;
mod flow;
mod keywords;
mod moves;
mod notices;
mod plans;
mod rescans;
mod rules;
mod units;

use std::sync::Arc;

use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) use kit::*;

/// Mọi quyền của module, kèm quyền đọc hàng.
pub(crate) const ALL: [&str; 5] =
    ["moderation.read", "moderation.review", "moderation.manage", "moderation.ai", "shop.read"];

/// `ada` có mọi quyền ở cả khách; `eve` xem được danh sách nhưng không xem được hàng; `bob` chỉ xem.
pub(crate) fn builder<'a>(test: &'a TestDatabase, shelf: &Arc<Shelf>) -> TestAppBuilder<'a> {
    TestApp::builder(test)
        .user("ada", 0xada, &ALL)
        .user("eve", 0xe5e, &["moderation.read", "moderation.review"])
        .user("bob", 0xb0b, &["moderation.read", "shop.read"])
        .module(Shop(shelf.clone()))
        .module(crate::module())
}

pub(crate) async fn app(test: &TestDatabase) -> (TestApp, Arc<Shelf>) {
    let shelf = Arc::new(Shelf::default());
    let app = builder(test, &shelf).build().await.unwrap();
    (app, shelf)
}

/// Gọi `/api/v1/moderation<uri>`; `version` trống thì không gửi `If-Match`.
pub(crate) async fn send(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    version: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app
        .request(Method::from_name(method).unwrap(), &format!("/api/v1/moderation{uri}"))
        .token(who)
        .header("accept-language", "vi");
    if !version.is_empty() {
        let quoted = if version == "*" { "*".to_owned() } else { format!("\"{version}\"") };
        request = request.header("if-match", &quoted);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    let json = answer.header("content-type").contains("json");
    (status, if json { answer.json() } else { Value::String(answer.text()) })
}

pub(crate) async fn ok(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> Value {
    let (status, answer) = send(app, who, method, uri, "", body).await;
    assert!(status.is_success(), "{method} {uri}: {status} {answer}");
    answer
}

/// Tên các bản ghi trong danh sách, theo thứ tự hiện.
pub(crate) async fn titles(app: &TestApp, who: &str, query: &str) -> Vec<String> {
    let page = ok(app, who, "GET", &format!("/items{query}"), None).await;
    let rows = page["data"].as_array().unwrap();
    rows.iter().map(|row| row["title"].as_str().unwrap().to_owned()).collect()
}

/// Mục duy nhất đang chờ.
pub(crate) async fn only(app: &TestApp) -> Value {
    let page = ok(app, "ada", "GET", "/items", None).await;
    let rows = page["data"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{page}");
    rows[0].clone()
}

/// Gọi tool `moderation.<name>` bằng `who`, trả `data`.
pub(crate) async fn tool(app: &TestApp, who: &str, name: &str, arguments: Value) -> Value {
    let client = app.mcp(who).await.unwrap();
    let call = autoxide_testkit::tool(&format!("moderation.{name}"), arguments);
    let answer = client.call_tool(call).await.unwrap();
    assert_ne!(answer.is_error, Some(true), "{name}: {answer:?}");
    answer.structured_content.unwrap()["data"].clone()
}

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_else(|| panic!("{key}: {value}"))
}

/// Giao mọi event và chạy mọi job tới hạn, tới khi không còn gì.
pub(crate) async fn settle(app: &TestApp) {
    loop {
        deliver(app).await;
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
}

/// Số mục đang chờ như trang tổng quan của `who` hiện, ở nút `org` (`None`: mọi nút); `None`: người này không thấy con số đó.
pub(crate) async fn open_items(app: &TestApp, who: &str, org: Option<Uuid>) -> Option<i64> {
    let query = org.map(|org| format!("?org_id={org}")).unwrap_or_default();
    let uri = format!("/api/v1/kernel/figures{query}");
    let page = app.get(&uri).token(who).send().await.unwrap().json();
    let figures = page["data"].as_array().unwrap_or_else(|| panic!("{page}"));
    let figure = figures.iter().find(|figure| figure["id"] == "moderation.open_items")?;
    assert_eq!(figure["available"], json!(true), "{figure}");
    figure["count"].as_i64()
}

pub(crate) async fn add_keyword(app: &TestApp, phrase: &str) -> Value {
    ok(app, "ada", "POST", "/keywords", Some(json!({"phrase": phrase}))).await["data"].clone()
}

pub(crate) fn root(app: &TestApp) -> Uuid {
    autoxide_kernel::tenancy::root_of(app.default_tenant().id()).as_uuid()
}

// Khối `mod … {}` ngay trong file: luật `unstable-feature` của core chỉ bỏ qua mã test viết ở dạng này.
#[cfg(test)]
mod kit {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    use autoxide_kernel::access::{Permission, ScopedPermission};
    use autoxide_kernel::error::Error;
    use autoxide_kernel::event::{Actor, Event, EventInfo, Outbox};
    use autoxide_kernel::http::Schema;
    use autoxide_kernel::migration::prelude::*;
    use autoxide_kernel::migration::{
        HelperTable, ModuleMigrations, drop_helper_tables, helper_tables,
    };
    use autoxide_kernel::module::{Manifest, Module, StartContext};
    use autoxide_kernel::tenancy::TenantContext;
    use autoxide_kernel::unstable::content::{
        ContentField, ContentKind, ContentRecord, ContentSource, Want,
    };
    use autoxide_kernel::unstable::migration::Migrator;
    pub(crate) use autoxide_kernel::unstable::storage::Storage;
    use autoxide_testkit::TestApp;
    use uuid::Uuid;

    const SHOP_READ: ScopedPermission = ScopedPermission::new("shop.read", "Read goods.");

    const KINDS: &[ContentKind] = &[
        ContentKind::new("shop.item", "item", "/api/v1/shop/items/{id}", SHOP_READ.permission())
            .changed_by(&["shop.item_saved"])
            .removed_by(&["shop.item_deleted"]),
        // Của riêng một người, và có dữ liệu cá nhân: bộ quét này không đụng tới.
        ContentKind::new("shop.wish", "wish", "/api/v1/shop/wishes/{id}", SHOP_READ.permission())
            .owned()
            .changed_by(&["shop.item_saved"]),
        ContentKind::new("shop.buyer", "buyer", "/api/v1/shop/buyers/{id}", SHOP_READ.permission())
            .personal_with(SHOP_READ.permission())
            .changed_by(&["shop.item_saved"]),
    ];

    const FIELDS: &[ContentField] = &[
        ContentField::outside("shop.item", "name", &["ItemRequest.name"]),
        ContentField::outside("shop.item", "photo", &["ItemRequest.photo"]),
        ContentField::here("shop.item", "note", &["ItemRequest.note"]),
        ContentField::here("shop.wish", "name", &["WishRequest.name"]),
        ContentField::personal("shop.buyer", "name", &["BuyerRequest.name"]),
        ContentField::never("Numbers and codes only.", &["ItemRequest.code"]),
    ];

    type Goods = BTreeMap<(Uuid, Uuid), ContentRecord>;
    type Once = Box<dyn FnOnce(&Shelf) + Send>;

    /// Hàng của mọi khách, trong bộ nhớ.
    #[derive(Default)]
    pub(crate) struct Shelf {
        goods: Mutex<Goods>,
        /// Hàng đang trên đường sang khách có slug này; tới nơi khi khách đó được hỏi lần đầu.
        arriving: Mutex<Vec<(String, ContentRecord)>>,
        /// Số lần còn báo lỗi khi nạp.
        failures: AtomicUsize,
        /// Chạy một lần ngay SAU lần nạp tới: giả một người sửa hàng trong lúc đang quét.
        after_load: Mutex<Option<Once>>,
        loads: AtomicUsize,
    }

    impl Shelf {
        fn goods(&self) -> MutexGuard<'_, Goods> {
            self.goods.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Đặt hàng lên kệ, KHÔNG phát event (như dữ liệu có từ trước khi cài module).
        pub(crate) fn put(&self, tenant: &TenantContext, org: Uuid, name: &str) -> Uuid {
            let id = Uuid::now_v7();
            self.set(tenant, id, org, name, "");
            id
        }

        pub(crate) fn set(
            &self,
            tenant: &TenantContext,
            id: Uuid,
            org: Uuid,
            name: &str,
            note: &str,
        ) {
            let mut record = ContentRecord::new(id, org, name, true);
            record.text("name", Some("vi"), name);
            record.text("note", None, note);
            self.goods().insert((tenant.id().as_uuid(), id), record);
        }

        /// Sửa hàng đang có trên kệ, KHÔNG phát event.
        pub(crate) fn edit(
            &self,
            tenant: &TenantContext,
            id: Uuid,
            edit: impl FnOnce(&mut ContentRecord),
        ) {
            edit(self.goods().get_mut(&(tenant.id().as_uuid(), id)).unwrap());
        }

        pub(crate) fn remove(&self, tenant: &TenantContext, id: Uuid) {
            self.goods().remove(&(tenant.id().as_uuid(), id));
        }

        /// Gọi TRƯỚC khi tách / gộp: `moved` rời khách `from`, `copied` ở lại và có thêm một bản, cả hai sang khách slug `to`. Lượt tách / gộp của
        /// testkit chạy luôn job quét lại bên trong, nên hàng phải có sẵn ở khách nhận lúc đó, như dòng của module thật đi cùng một lượt chép.
        pub(crate) fn send(&self, from: &TenantContext, to: &str, moved: &[Uuid], copied: &[Uuid]) {
            let from = from.id().as_uuid();
            let mut goods = self.goods();
            let moved = moved.iter().filter_map(|id| goods.remove(&(from, *id)));
            let mut leaving: Vec<ContentRecord> = moved.collect();
            leaving.extend(copied.iter().filter_map(|id| goods.get(&(from, *id)).cloned()));
            let mut arriving = self.arriving.lock().unwrap();
            arriving.extend(leaving.into_iter().map(|record| (to.to_owned(), record)));
        }

        /// Hàng của khách `tenant`, sau khi nhận những thứ vừa sang; chúng nằm ở nút gốc của khách đó.
        fn goods_of(&self, tenant: &TenantContext) -> MutexGuard<'_, Goods> {
            let mut goods = self.goods();
            let mut arriving = self.arriving.lock().unwrap();
            for (_, mut record) in arriving.extract_if(.., |(to, _)| to == tenant.slug()) {
                record.org_id = autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid();
                goods.insert((tenant.id().as_uuid(), record.id), record);
            }
            goods
        }

        pub(crate) fn fail(&self, times: usize) {
            self.failures.store(times, Ordering::SeqCst);
        }

        pub(crate) fn after_next_load(&self, work: impl FnOnce(&Shelf) + Send + 'static) {
            *self.after_load.lock().unwrap() = Some(Box::new(work));
        }

        pub(crate) fn loads(&self) -> usize {
            self.loads.load(Ordering::SeqCst)
        }
    }

    pub(crate) struct Goodies(pub Arc<Shelf>);

    #[autoxide_kernel::async_trait]
    impl ContentSource for Goodies {
        async fn load(
            &self,
            tenant: &TenantContext,
            _: &str,
            ids: &[Uuid],
            _: Want,
        ) -> Result<Vec<ContentRecord>, Error> {
            self.0.loads.fetch_add(1, Ordering::SeqCst);
            let left = |left: usize| left.checked_sub(1);
            if self.0.failures.try_update(Ordering::SeqCst, Ordering::SeqCst, left).is_ok() {
                return Err(Error::internal("the shop is closed"));
            }
            let found: Vec<ContentRecord> = {
                let goods = self.0.goods_of(tenant);
                let tenant = tenant.id().as_uuid();
                ids.iter().filter_map(|id| goods.get(&(tenant, *id)).cloned()).collect()
            };
            let work = self.0.after_load.lock().unwrap().take();
            if let Some(work) = work {
                work(&self.0);
            }
            Ok(found)
        }

        async fn ids_after(
            &self,
            tenant: &TenantContext,
            _: &str,
            after: Uuid,
            limit: u64,
        ) -> Result<Vec<Uuid>, Error> {
            let goods = self.0.goods_of(tenant);
            let tenant = tenant.id().as_uuid();
            let ids = goods.keys().filter(|(of, id)| *of == tenant && *id > after);
            Ok(ids.map(|(_, id)| *id).take(usize::try_from(limit).unwrap()).collect())
        }
    }

    /// Lỗi của `files` khi không mở được: đang chờ quét virus, hay không có. Ở đây vì luật của core đòi mã lỗi ngoài khối test phải thuộc module.
    pub(crate) fn no_file(pending: bool) -> Error {
        if pending {
            return Error::conflict("files.scan_pending", "Not scanned yet.");
        }
        Error::not_found("files.file_not_found", "There is no such file.")
    }

    pub(crate) struct Shop(pub Arc<Shelf>);

    impl Module for Shop {
        fn manifest(&self) -> Manifest {
            Manifest::new("shop", "Goods, for tests.")
                .migrations(|| vec![Box::new(ShopEvents)])
                .permissions([permission()])
                .events([SAVED, DELETED])
                .unstable(|unstable| {
                    unstable.content(KINDS.iter().copied(), FIELDS.iter().copied())
                })
        }

        fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
            context.contribute::<dyn ContentSource>(Arc::new(Goodies(self.0.clone())))
        }
    }

    fn permission() -> Permission {
        SHOP_READ.permission()
    }

    struct ShopEvents;

    impl Migration for ShopEvents {
        fn name(&self) -> &'static str {
            "m0001_events"
        }

        fn up(&self, plan: &mut Plan) {
            helper_tables(plan, "shop", &[HelperTable::Events]);
        }

        fn down(&self, plan: &mut Plan) {
            drop_helper_tables(plan, "shop", &[HelperTable::Events]);
        }
    }

    /// Something happened to an item.
    #[derive(Debug, serde::Serialize, Schema)]
    struct ItemSaved {
        id: Uuid,
    }

    impl Event for ItemSaved {
        const NAME: &'static str = "shop.item_saved";
    }

    /// An item is gone for good.
    #[derive(Debug, serde::Serialize, Schema)]
    struct ItemDeleted {
        id: Uuid,
    }

    impl Event for ItemDeleted {
        const NAME: &'static str = "shop.item_deleted";
    }

    const SAVED: EventInfo = EventInfo::of::<ItemSaved>("An item was saved.");
    const DELETED: EventInfo = EventInfo::of::<ItemDeleted>("An item was deleted.");

    async fn tell<E: Event>(tenant: &TenantContext, id: Uuid, event: &E) {
        let transaction = tenant.db().begin_write().await.unwrap();
        Outbox::standalone("shop", [SAVED, DELETED])
            .record(&transaction, tenant, Actor::system(), Some(format!("shop.item:{id}")), event)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
    }

    /// Phát "hàng `id` vừa lưu", như module thật làm trong transaction của nó.
    pub(crate) async fn saved(tenant: &TenantContext, id: Uuid) {
        tell(tenant, id, &ItemSaved { id }).await;
    }

    pub(crate) async fn deleted(tenant: &TenantContext, id: Uuid) {
        tell(tenant, id, &ItemDeleted { id }).await;
    }

    /// Giao mọi event đang chờ, như bộ phát của máy chủ.
    pub(crate) async fn deliver(app: &TestApp) {
        while app.deliver_events().await.unwrap() > 0 {}
    }

    /// Lùi mọi migration của module (kể cả bước nâng bảng phụ của kernel xen giữa) rồi nâng lại.
    pub(crate) async fn redo(app: &TestApp) {
        let all = crate::migration::all();
        let migrator = Migrator::new(vec![ModuleMigrations::new("moderation", all)]).unwrap();
        while !migrator.down(app.database(), "moderation", 1).await.unwrap().is_empty() {}
        migrator.up(app.database()).await.unwrap();
    }

    /// Mọi ô của mọi bảng trong database của khách mặc định, thành chữ: để kiểm một thứ KHÔNG nằm ở đâu cả.
    pub(crate) async fn dump(app: &TestApp) -> String {
        use autoxide_kernel::config::DatabaseBackend;
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let mut all = String::new();
        let every = autoxide_testkit::all_tenants(app.database());
        let read = every.read_latest();
        // SQLite cất cả byte lẫn chữ trong một cột nên đổi sang chữ là hỏng: lấy dạng hex rồi tự đọc lại.
        let hex = app.database().backend() == DatabaseBackend::Sqlite;
        for table in autoxide_testkit::schema_snapshot(app.database()).await.unwrap().tables {
            for column in table.columns.iter().filter(|_| !table.virtual_table) {
                let (table, column) = (&table.name, &column.name);
                let cell = if hex { "hex(\"@\")" } else { "CAST(\"@\" AS TEXT)" };
                let sql = format!("SELECT {} FROM \"{table}\"", cell.replace('@', column));
                let cells: Vec<(Option<String>,)> = read.sql(&sql).all().await.unwrap();
                for cell in cells.into_iter().filter_map(|(cell,)| cell) {
                    if hex {
                        let byte = |at: usize| u8::from_str_radix(&cell[at..at + 2], 16).unwrap();
                        let bytes: Vec<u8> = (0..cell.len()).step_by(2).map(byte).collect();
                        all.push_str(&String::from_utf8_lossy(&bytes));
                    } else {
                        all.push_str(&cell);
                    }
                    all.push('\n');
                }
            }
        }
        all
    }
}
