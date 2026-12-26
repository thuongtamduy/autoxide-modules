//! Test của giá nâng cao, trên cả SQLite và PostgreSQL. Đồng hồ của test đứng yên ở giờ test đặt.
//!
//! [`World::pays`] hỏi CẢ website lẫn `api::Catalog::list_prices` rồi đòi hai bên bằng nhau: mọi test dùng nó đều kiểm luôn điều đó.

mod access;
mod boundaries;
mod changes;
mod concurrency;
mod relocation;
mod sources;

use autoxide_kernel::access::Scope;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Catalog, ListPrice, PriceQuery};
use crate::tests::{ALL, Tree, id, ok, ok_as, on_sale, public, refused, send, simple};

/// Ngày 01/01/2030, `hour`:`minute` UTC.
pub(crate) fn at(hour: i8, minute: i8) -> Timestamp {
    Timestamp::from_utc(2030, 1, 1, hour, minute, 0).unwrap()
}

/// Cây gốc → A → A1, gốc → B, mỗi nút một website cùng tên khoá (`a`, `a1`, `b`). `ada`: mọi quyền cả khách; `north`: mọi quyền ở A;
/// `store`: đọc và đặt giá ở A1; `south`: ở B; `bob`: đọc cả khách.
pub(crate) struct World {
    pub app: TestApp,
    pub tree: Tree,
}

impl World {
    /// Đồng hồ đứng ở 08:00.
    pub(crate) async fn new(test: &TestDatabase) -> World {
        World::starting(test, at(8, 0)).await
    }

    pub(crate) async fn starting(test: &TestDatabase, now: Timestamp) -> World {
        test.clock().set(now);
        let tree = Tree::planned(autoxide_kernel::tenancy::OrgId::from_uuid(Uuid::nil()));
        let all: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let prices = [("catalog.read", Scope::Subtree), ("catalog.prices.write", Scope::Subtree)];
        let mut ada = ALL.to_vec();
        ada.push("kernel.settings.manage");
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ada)
            .user("bob", 0xb0b, &["catalog.read"])
            .member("north", 1, tree.a, &all)
            .member("store", 2, tree.a1, &prices)
            .member("south", 3, tree.b, &prices)
            .publish_users()
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app, None).await;
        tree.websites(&app, "ada").await;
        World { app, tree }
    }

    /// Hàng `name` một biến thể, giá niêm yết 100.000 đ, đang bán, ở nút gốc. Mở bán từ 08:00.
    pub(crate) async fn product(&self, name: &str) -> Value {
        let mut body = simple(name, "");
        body["variants"][0]["sku"] = Value::Null;
        on_sale(&self.app, "ada", body).await
    }

    /// `ada` đặt giá phải được; trả các dòng kết quả.
    pub(crate) async fn change(&self, body: Value) -> Value {
        ok(&self.app, "POST", "/price-changes", Some(body)).await["changes"].clone()
    }

    pub(crate) fn go(&self, to: Timestamp) {
        self.app.clock().set(to);
    }

    /// Chạy hết job đã tới giờ (`run_jobs` chạy mỗi module một job mỗi lượt).
    pub(crate) async fn work(&self) {
        while self.app.run_jobs().await.unwrap() > 0 {}
    }

    /// Giá người mua trả tại website của nút (`a`, `a1`, `b`; `None`: website cả khách) cho hàng `product`: website và `list_prices` phải
    /// cùng số.
    pub(crate) async fn pays(&self, product: &Value, site: Option<&str>) -> Paid {
        let name = product["translations"][0]["slug"].as_str().unwrap();
        let place = site.map(|site| format!("&site={site}")).unwrap_or_default();
        let (status, page) = public(&self.app, &format!("/products/{name}?locale=vi{place}")).await;
        assert!(status.is_success(), "{page}");
        let shown = page["data"]["variants"][0]["price"].clone();
        let (_, list) = public(&self.app, &format!("/products?locale=vi{place}")).await;
        let row = list["data"].as_array().unwrap().iter().find(|one| one["id"] == product["id"]);
        assert_eq!(row.unwrap()["price_from"], shown, "danh sách và trang sản phẩm");
        let org = match site {
            Some("a") => self.tree.a,
            Some("a1") => self.tree.a1,
            Some("b") => self.tree.b,
            _ => autoxide_kernel::tenancy::OrgId::from_uuid(
                product["org_id"].as_str().unwrap().parse().unwrap(),
            ),
        };
        let charged = self.charged(product, org, None).await.unwrap();
        let shown = Paid {
            amount: shown["amount_minor"].as_i64().unwrap(),
            struck: shown["compare_at_minor"].as_i64(),
        };
        assert_eq!(shown, Paid::of(charged), "website và list_prices tại {site:?}");
        shown
    }

    /// `list_prices` tại nút `org`, có thể kèm bảng giá.
    pub(crate) async fn charged(
        &self,
        product: &Value,
        org: autoxide_kernel::tenancy::OrgId,
        list: Option<Uuid>,
    ) -> Option<ListPrice> {
        let ids = [variant(product)];
        let mut query = PriceQuery::new(org, Currency::VND, &ids);
        if let Some(list) = list {
            query = query.for_price_list(list);
        }
        let tenant = self.app.default_tenant();
        let catalog = self.app.api::<dyn Catalog>().unwrap();
        catalog.list_prices(&tenant, query).await.unwrap().pop()
    }

    /// Sổ lịch sử của hàng, cũ trước: (loại, giá, lúc áp dụng).
    pub(super) async fn history(&self, product: &Value) -> Vec<(String, Option<i64>, String)> {
        let uri = format!("/price-history?product_id={}&order=asc", id(product));
        let lines = ok(&self.app, "GET", &uri, None).await;
        let line = |one: &Value| {
            let text = |name: &str| one[name].as_str().unwrap().to_owned();
            (text("kind"), one["amount_minor"].as_i64(), text("effective_at"))
        };
        lines.as_array().unwrap().iter().map(line).collect()
    }
}

/// Giá và giá gạch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Paid {
    pub amount: i64,
    pub struck: Option<i64>,
}

impl Paid {
    fn of(price: ListPrice) -> Self {
        Paid { amount: price.amount_minor, struck: price.compare_at_minor }
    }
}

pub(super) fn paid(amount: i64, struck: Option<i64>) -> Paid {
    Paid { amount, struck }
}

pub(crate) fn variant(product: &Value) -> Uuid {
    product["variants"][0]["id"].as_str().unwrap().parse().unwrap()
}

/// Dòng sổ như [`World::history`] trả.
pub(super) fn line(
    kind: &str,
    amount: Option<i64>,
    at: Timestamp,
) -> (String, Option<i64>, String) {
    (kind.to_owned(), amount, at.to_json_string())
}

/// Service như `start` dựng, để gọi thẳng việc của job.
pub(super) fn service() -> super::changes::PriceService {
    let events = crate::events::all().into_iter().chain(super::events::all());
    let outbox = autoxide_kernel::event::Outbox::standalone("catalog", events);
    let jobs = autoxide_kernel::job::JobQueue::new("catalog");
    let shops = crate::config::Shops::new(crate::config::Shop::default(), None);
    super::changes::PriceService::new(outbox, jobs, shops)
}
