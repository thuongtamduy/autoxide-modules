//! Test của module, trên database `TEST_DATABASE_URL` chọn: không đặt là SQLite, URL `postgres://…` là PostgreSQL.
//! Chạy trên cả hai — `./check.sh` làm việc đó.
//!
//! `TestApp` dựng module như server, cùng `content` và `catalog` THẬT (biến thể phải có thật), rồi gọi qua REST, MCP và trait thật.
//! [`audit`] so lại cả sổ với số tồn; gọi nó ở cuối mọi kịch bản có hàng ra vào.

mod availability;
mod batches;
mod costs;
mod counts;
mod daily;
mod files;
mod gone_goods;
mod guards;
mod hold_parts;
mod holds;
mod listing;
mod lost_goods;
mod movements;
mod no_dead_end;
mod org;
mod other_units;
mod overview;
mod paper_races;
mod purchases;
mod races;
mod random;
mod selling_units;
mod serials;
mod serials_and_lots;
mod settings;
mod settle_then_count;
mod settling;
mod tables;
mod tools;
mod transfers;
mod two_houses;
mod upgrade;

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Held, Hold, HoldKey, HoldRequest, Inventory, Quantity};
use crate::entity::{
    Entry, Lot, Purchase, PurchaseLine, ReservationLine, Serial, Stock, Transfer, TransferLine,
    hold_status, kind, purchase_status, serial_state, transfer_status,
};
use crate::reconcile::holds_adrift;
use crate::sellable;

/// Mọi quyền của module.
const ALL: [&str; 8] = [
    "inventory.read",
    "inventory.write",
    "inventory.adjust",
    "inventory.manage",
    "inventory.costs.read",
    "inventory.count",
    "inventory.purchase",
    "inventory.costs.manage",
];
const SHOP: [&str; 6] = [
    "catalog.read",
    "catalog.write",
    "catalog.delete",
    "catalog.prices.write",
    "catalog.publish",
    "kernel.settings.manage",
];
const ADA: u128 = 0xada;

fn everything() -> Vec<&'static str> {
    ALL.into_iter().chain(SHOP).collect()
}

/// `ada`: mọi quyền ở cả khách, kể cả bên `catalog`; `bob`: chỉ đọc kho; `kim`: thủ kho, nhập xuất mà không điều chỉnh.
fn builder(test: &TestDatabase) -> TestAppBuilder<'_> {
    TestApp::builder(test)
        .setting("APP_CATALOG_LAW_PACK", "none")
        .user("ada", ADA, &everything())
        .user("bob", 0xb0b, &["inventory.read"])
        .user("kim", 0x41, &["inventory.read", "inventory.write"])
        .module(content::module())
        .module(::catalog::module())
        .module(crate::module())
}

async fn app(test: &TestDatabase) -> TestApp {
    builder(test).build().await.unwrap()
}

/// Gọi `/api/v1<uri>` với `If-Match: <version>` (`*`: phiên bản nào cũng được).
async fn call(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    version: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let version = if version == "*" { "*".to_owned() } else { format!("\"{version}\"") };
    let method = Method::from_name(method).unwrap();
    let mut request = app
        .request(method, &format!("/api/v1{uri}"))
        .token(who)
        .header("accept-language", "vi")
        .header("if-match", &version);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

/// Lệnh phải thành công; trả `data`.
async fn ok(app: &TestApp, who: &str, method: &str, uri: &str, body: Option<Value>) -> Value {
    let (status, answer) = call(app, who, method, &format!("/inventory{uri}"), "*", body).await;
    assert!(status.is_success(), "{who} {method} {uri}: {status} {answer}");
    answer["data"].clone()
}

/// Lệnh phải hỏng với mã HTTP và mã lỗi này; trả cả thân lỗi.
async fn refused(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
    expected: (u16, &str),
) -> Value {
    let (status, answer) = call(app, who, method, &format!("/inventory{uri}"), "*", body).await;
    let code = answer["code"].as_str().unwrap_or_default();
    assert_eq!((status.as_u16(), code), expected, "{who} {method} {uri}: {answer}");
    answer
}

/// Một chuyến của phiếu chuyển tới, phần còn lại đang trên đường: phải nêu đúng phiên bản vừa đọc. Trả phiếu.
async fn part_came(app: &TestApp, who: &str, transfer: &str, body: Value) -> Value {
    let own = format!("/transfers/{transfer}");
    let version = ok(app, who, "GET", &own, None).await["version"].clone();
    let uri = format!("/inventory{own}/receive");
    let mut body = body;
    body["more_coming"] = json!(true);
    let (status, answer) =
        call(app, who, "POST", &uri, version.as_str().unwrap(), Some(body)).await;
    assert!(status.is_success(), "{who} {uri}: {answer}");
    answer["data"].clone()
}

/// Mọi dòng của một danh sách.
async fn listed(app: &TestApp, who: &str, uri: &str) -> Vec<Value> {
    let (status, page) = call(app, who, "GET", &format!("/inventory{uri}"), "*", None).await;
    assert!(status.is_success(), "{who} {uri}: {page}");
    assert!(page["pagination"]["next_cursor"].is_null(), "{uri}: {page}");
    page["data"].as_array().unwrap().clone()
}

fn id(value: &Value) -> String {
    value["id"].as_str().unwrap_or_else(|| panic!("{value}")).to_owned()
}

fn uuid(value: &str) -> Uuid {
    Uuid::parse_str(value).unwrap()
}

/// `trường:mã` của mọi lỗi đầu vào.
fn problems(answer: &Value) -> Vec<String> {
    let errors = answer["errors"].as_array().unwrap_or_else(|| panic!("{answer}")).iter();
    errors
        .map(|e| format!("{}:{}", e["field"].as_str().unwrap(), e["code"].as_str().unwrap()))
        .collect()
}

/// Hàng một biến thể ở nút `org`, đang bán; `facts`: cờ theo lô, hạn dùng. Trả ID biến thể.
async fn goods_at(app: &TestApp, sku: &str, org: Option<OrgId>, facts: Value) -> String {
    let made = draft_at(app, sku, org, facts).await;
    let uri = format!("/catalog/products/{}/put-on-sale", id(&made));
    let (status, sold) = call(app, "ada", "POST", &uri, "*", None).await;
    assert_eq!(status, StatusCode::OK, "{sold}");
    id(&made["variants"][0])
}

/// Như [`goods_at`], chưa từng mở bán. Trả sản phẩm.
async fn draft_at(app: &TestApp, sku: &str, org: Option<OrgId>, facts: Value) -> Value {
    let mut variant = json!({"sku": sku, "price": {"amount_minor": 100_000}});
    for (name, value) in facts.as_object().cloned().unwrap_or_default() {
        variant[name] = value;
    }
    let body = json!({
        "kind": "physical",
        "org_id": org.map(|org| org.as_uuid()),
        "translations": [{"locale": "vi", "name": format!("Hàng {sku}"), "unit": "cái"}],
        "variants": [variant],
    });
    let (status, made) = call(app, "ada", "POST", "/catalog/products", "*", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    made["data"].clone()
}

async fn goods(app: &TestApp, sku: &str) -> String {
    goods_at(app, sku, None, json!({})).await
}

/// Hàng theo lô và hạn dùng, giữ được 6 tháng.
async fn milk(app: &TestApp, sku: &str) -> String {
    let facts = json!({"track_lots": true, "track_expiry": true, "shelf_life": {"value": 6, "unit": "month"}});
    goods_at(app, sku, None, facts).await
}

async fn warehouse(app: &TestApp, code: &str, more: Value) -> String {
    let mut body = json!({"code": code, "name": format!("Kho {code}")});
    for (name, value) in more.as_object().cloned().unwrap_or_default() {
        body[name] = value;
    }
    // Khách chưa dựng cây: nút gốc.
    if body["org_id"].is_null() {
        body["org_id"] = json!(root_of(app.default_tenant().id()).as_uuid());
    }
    id(&ok(app, "ada", "POST", "/warehouses", Some(body)).await)
}

fn receipt(house: &str, variant: &str, quantity: i64) -> Value {
    json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase",
        "lines": [{"variant_id": variant, "quantity": quantity}]})
}

/// Phiếu nhập có đơn giá (đồng).
fn priced(house: &str, variant: &str, quantity: i64, unit: i64) -> Value {
    let mut body = receipt(house, variant, quantity);
    body["lines"][0]["unit_cost"] = json!({"amount_minor": unit, "currency": "VND"});
    body
}

fn lot_receipt(house: &str, variant: &str, quantity: i64, lot: &str, expires_on: &str) -> Value {
    let mut body = receipt(house, variant, quantity);
    body["lines"][0]["lot"] = json!({"code": lot, "expires_on": expires_on});
    body
}

fn with_serials(mut body: Value, codes: &[&str]) -> Value {
    body["lines"][0]["serials"] = json!(codes);
    body
}

fn adjustment(house: &str, variant: &str, quantity: i64) -> Value {
    json!({"warehouse_id": house, "kind": "adjustment", "reason": "correction",
        "lines": [{"variant_id": variant, "quantity": quantity}]})
}

async fn post(app: &TestApp, body: Value) -> Value {
    ok(app, "ada", "POST", "/movements", Some(body)).await
}

async fn stock(app: &TestApp, house: &str, variant: &str) -> Value {
    ok(app, "ada", "GET", &format!("/warehouses/{house}/stock/{variant}"), None).await
}

/// (có sẵn, đang giữ, bán được) của một dòng tồn.
async fn numbers(app: &TestApp, house: &str, variant: &str) -> (i64, i64, i64) {
    let row = stock(app, house, variant).await;
    let number = |name: &str| row[name].as_i64().unwrap();
    (number("on_hand"), number("reserved"), number("available"))
}

/// Module `orders` giả: gọi thẳng trait.
fn orders(app: &TestApp) -> Arc<dyn Inventory> {
    app.api::<dyn Inventory>().unwrap()
}

fn root(app: &TestApp) -> OrgId {
    root_of(app.default_tenant().id())
}

fn of(variant: &str, quantity: i64) -> Quantity {
    Quantity { variant_id: uuid(variant), quantity }
}

/// `orders:7` thành khoá của module `orders`.
fn named(key: &str) -> HoldKey<'_> {
    let (module, id) = key.split_once(':').unwrap();
    HoldKey::new(module, id)
}

/// Giữ hàng ở nút gốc, phải được.
async fn hold(app: &TestApp, key: &str, lines: &[Quantity]) -> Hold {
    let request = HoldRequest::new(named(key), root(app), lines);
    match orders(app).hold(&app.default_tenant(), Actor::system(), request).await.unwrap() {
        Held::Held(hold) => hold,
        Held::Short(short) => panic!("{short:?}"),
    }
}

async fn deliver(app: &TestApp) {
    while app.deliver_events().await.unwrap() > 0 {}
}

async fn drain(app: &TestApp) {
    for _ in 0..40 {
        if app.run_jobs().await.unwrap() + app.deliver_events().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep running");
}

/// Mọi bất biến của sổ, trên MỌI dòng tồn của khách: tổng sổ = lô = tồn, số thứ tự liền mạch, số dư chạy khớp, không số nào âm, dòng tồn nào
/// cũng ghi đúng mức; rồi [`audit_holds`]. Trả số dòng sổ.
async fn audit_tenant(tenant: &TenantContext) -> usize {
    let read = tenant.db().read_latest();
    let stocks = read.find::<Stock>().order_asc(Stock::ID).all().await.unwrap();
    let mut lots: BTreeMap<Uuid, Vec<Lot>> = BTreeMap::new();
    for lot in read.find::<Lot>().all().await.unwrap() {
        lots.entry(lot.stock_id).or_default().push(lot);
    }
    let entries = read.find::<Entry>().order_asc(Entry::SEQUENCE).all().await.unwrap();
    let total = entries.len();
    let mut ledger: BTreeMap<Uuid, Vec<Entry>> = BTreeMap::new();
    for entry in entries {
        ledger.entry(entry.stock_id).or_default().push(entry);
    }
    let find = read.find::<Serial>().filter(Serial::STATE.eq(serial_state::IN_STOCK.to_owned()));
    let serials = find.all().await.unwrap();
    for stock in &stocks {
        let own = lots.remove(&stock.id).unwrap_or_default();
        let lines = ledger.remove(&stock.id).unwrap_or_default();
        let place = format!("{stock:#?}\n{own:#?}\n{lines:#?}");
        let (mut on_hand, mut reserved) = (0, 0);
        for (at, line) in lines.iter().enumerate() {
            on_hand += line.on_hand_delta;
            reserved += line.reserved_delta;
            assert_eq!(line.sequence, i64::try_from(at).unwrap() + 1, "{place}");
            assert_eq!((line.on_hand_after, line.reserved_after), (on_hand, reserved), "{place}");
            assert!(on_hand >= 0 && reserved >= 0, "{place}");
            assert_eq!((line.warehouse_id, line.org_id), (stock.warehouse_id, stock.org_id));
        }
        assert_eq!((stock.on_hand, stock.reserved), (on_hand, reserved), "{place}");
        assert_eq!(stock.sequence, i64::try_from(lines.len()).unwrap(), "{place}");
        let sums =
            (own.iter().map(|lot| lot.on_hand).sum(), own.iter().map(|lot| lot.reserved).sum());
        assert_eq!((stock.on_hand, stock.reserved), sums, "{place}");
        for lot in &own {
            let of_lot = || lines.iter().filter(|line| line.lot_id == lot.id);
            let sums = (
                of_lot().map(|line| line.on_hand_delta).sum(),
                of_lot().map(|line| line.reserved_delta).sum(),
            );
            assert_eq!((lot.on_hand, lot.reserved), sums, "{place}");
            // Giá vốn của lô là tổng các dòng sổ, theo từng thứ tiền; không bao giờ có giá cho nhiều cái hơn số đang có.
            let mut costed = 0;
            let mut worth: BTreeMap<&str, i64> = BTreeMap::new();
            for line in of_lot() {
                costed += line.costed_delta;
                if let Some(code) = &line.cost_currency {
                    *worth.entry(code).or_default() += line.cost_delta_minor;
                }
            }
            worth.retain(|_, minor| *minor != 0);
            let own = lot.cost_currency.as_deref().filter(|_| lot.cost_minor != 0);
            let own = own.map(|code| (code, lot.cost_minor)).into_iter().collect();
            assert_eq!((lot.costed, worth), (costed, own), "{place}");
            assert!((0..=lot.on_hand).contains(&lot.costed) && lot.cost_minor >= 0, "{place}");
            assert_eq!(lot.cost_currency.is_some(), lot.costed > 0, "{place}");
            // Số chiếc có số sê-ri là số dòng đang nằm ở lô.
            let pieces = serials.iter().filter(|one| one.lot_id == lot.id);
            let pieces = i64::try_from(pieces.count()).unwrap();
            assert_eq!(lot.serials, pieces, "{place}");
            assert!(lot.serials <= lot.on_hand, "{place}");
        }
        let expired: i64 = own
            .iter()
            .map(|lot| sellable::unsellable(lot, sellable::today(stock.updated_at)))
            .sum();
        let left = sellable::available(stock, expired);
        assert_eq!(stock.level, sellable::level_of(left, stock.low_threshold), "{place}");
    }
    assert!(lots.is_empty() && ledger.is_empty(), "lô hay dòng sổ không thuộc dòng tồn nào");
    audit_holds(tenant).await;
    audit_papers(tenant).await;
    total
}

/// Phiếu chuyển: số đã gửi luôn chia hết cho các phần; giá vốn ở phiếu chỉ là của phần chưa vào kho nào. Đơn mua: "đang tới" đúng với số còn chờ.
async fn audit_papers(tenant: &TenantContext) {
    let read = tenant.db().read_latest();
    let papers = read.find::<Transfer>().all().await.unwrap();
    for line in read.find::<TransferLine>().all().await.unwrap() {
        let paper = papers.iter().find(|paper| paper.id == line.transfer_id);
        let paper = paper.expect("dòng phiếu chuyển không có phiếu");
        let parts =
            [line.received.unwrap_or(0), line.extra, line.returned, line.lost, line.missing()];
        assert!(parts.iter().all(|part| *part >= 0), "{line:#?}");
        assert!((0..=line.missing() + line.lost).contains(&line.costed), "{line:#?}");
        let open = paper.status == transfer_status::IN_TRANSIT && line.missing() > 0;
        assert_eq!(line.open, open, "{paper:#?} {line:#?}");
        let odd = paper.discrepancy || paper.status == transfer_status::IN_TRANSIT;
        assert!(line.missing() == 0 || odd, "{paper:#?} {line:#?}");
    }
    let papers = read.find::<Purchase>().all().await.unwrap();
    for line in read.find::<PurchaseLine>().all().await.unwrap() {
        let paper = papers.iter().find(|paper| paper.id == line.purchase_id).unwrap();
        let open = paper.status == purchase_status::OPEN && line.received < line.quantity;
        assert_eq!(line.open, open, "{paper:#?} {line:#?}");
    }
}

/// Hàng đang giữ: số giữ của lô bằng tổng các dòng còn giữ (cùng phép kiểm mà lượt đầu ngày chạy), và mỗi phần của lần giữ nói đúng điều sổ kho ghi.
async fn audit_holds(tenant: &TenantContext) {
    assert_eq!(holds_adrift(tenant).await.unwrap(), []);
    let read = tenant.db().read_latest();
    // (lần giữ, lô) → (còn giữ, đã đi), theo các dòng rồi trừ dần theo sổ.
    let mut parts: BTreeMap<(Uuid, Uuid), (i64, i64)> = BTreeMap::new();
    for line in read.find::<ReservationLine>().all().await.unwrap() {
        let part = parts.entry((line.reservation_id, line.lot_id)).or_default();
        match line.status.as_str() {
            hold_status::HELD => part.0 += line.quantity,
            hold_status::COMMITTED => part.1 += line.quantity,
            _ => {}
        }
    }
    let of_holds = [kind::HOLD, kind::RELEASE, kind::SALE].map(str::to_owned);
    let find = read.find::<Entry>().filter(Entry::KIND.is_in(of_holds));
    for entry in find.all().await.unwrap() {
        let part = parts.entry((entry.source_id, entry.lot_id)).or_default();
        part.0 -= entry.reserved_delta;
        part.1 += entry.on_hand_delta;
    }
    parts.retain(|_, part| *part != (0, 0));
    assert!(parts.is_empty(), "dòng giữ khác sổ: {parts:#?}");
}

async fn audit(app: &TestApp) -> usize {
    audit_tenant(&app.default_tenant()).await
}

/// Cây tổ chức: gốc → A → A1; gốc → B.
struct Tree {
    root: OrgId,
    a: OrgId,
    b: OrgId,
    a1: OrgId,
}

impl Tree {
    fn planned() -> Tree {
        let unit = || OrgId::from_uuid(Uuid::now_v7());
        Tree { root: unit(), a: unit(), b: unit(), a1: unit() }
    }

    async fn plant(mut self, tenant: &TenantContext) -> Tree {
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        self.root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        OrgTree::insert(&write, tenant.id(), self.a, self.root, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), self.b, self.root, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), self.a1, self.a, 8).await.unwrap();
        write.commit().await.unwrap();
        self
    }
}
