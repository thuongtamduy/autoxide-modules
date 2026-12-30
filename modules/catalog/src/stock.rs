//! Hàng còn hay hết, để LỌC danh sách: bản ghi lại từ event của module `inventory`. `catalog` không gọi, không đọc bảng của module đó
//! (`inventory` dựa trên `catalog`, chiều ngược lại là vòng); không có nó trong chương trình thì hai bảng ở đây rỗng.
//!
//! - `catalog_stock`: mỗi kho × biến thể một dòng, còn hay hết. Event không theo thứ tự nên giữ số thứ tự sổ và giờ của event đã nghe.
//! - `catalog_stock_place`: kho nào đang bật, phục vụ nơi bán nào. Cùng luật với `inventory` (`warehouses.rs`).
//!
//! **Chỉ để lọc.** Chậm hơn kho một nhịp giao event, không biết kho của nút đang khoá, không tính hàng cho đặt trước: website hỏi từng biến thể ở
//! `GET /inventory/public/availability`, và lúc đặt hàng `inventory` mới là nơi quyết.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{
    Col, Cond, Queries as _, Record, RecordInfo, Sub, TenantKey, TenantRead, TenantTx,
    is_unique_violation,
};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use serde::Deserialize;
use uuid::Uuid;

use crate::bundles::BundleItem;
use crate::entity::{Product, Variant};
use crate::permissions::CATALOG_READ;
use crate::products::Kind;

const NO_OWNER: Option<Col<Stock, Uuid>> = None;

const STOCK_OUT: &str = "inventory.stock_out";
const STOCK_BACK: &str = "inventory.stock_back";
const PLACE_CHANGED: &str = "inventory.warehouse_changed";
const RESTATED: &str = "inventory.state_restated";
/// Mức tồn của `inventory` khi không còn gì để bán.
const OUT: &str = "out_of_stock";

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_stock", scope = tenant)]
pub(crate) struct Stock {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của kho.
    pub org_id: Uuid,
    pub warehouse_id: Uuid,
    pub variant_id: Uuid,
    pub in_stock: bool,
    /// Số thứ tự sổ kho của event cuối đã nghe.
    pub sequence: i64,
    /// Giờ của event đó: hết hạn lúc nửa đêm đổi mức tồn mà không thêm dòng sổ nào.
    pub told_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_stock_place", scope = tenant)]
pub(crate) struct StockPlace {
    /// ID của kho.
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub active: bool,
    /// `own_unit`, `units_below` hay `everyone`.
    pub serves: String,
    pub told_at: Timestamp,
}

/// Lọc danh sách của người bán.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StockChoice {
    /// Có biến thể đang bật còn hàng ở một kho đang bật.
    In,
    /// Kho đã từng có nó, và không biến thể đang bật nào còn hàng ở kho đang bật nào.
    Out,
}

impl StockChoice {
    pub(crate) fn parse(raw: &str) -> Result<Self, Error> {
        match raw {
            "in_stock" => Ok(StockChoice::In),
            "out_of_stock" => Ok(StockChoice::Out),
            _ => Err(Error::validation(vec![FieldError::new(
                "stock",
                "invalid",
                "must be `in_stock` or `out_of_stock`",
            )])),
        }
    }

    /// Sản phẩm khớp, chỉ xét kho ở các nút người gọi được đọc hàng.
    pub(crate) fn products(
        self,
        read: &TenantRead<'_>,
        principal: &Principal,
    ) -> Result<Cond<Product>, Error> {
        let holding = |rows: Sub<Stock, Uuid>| -> Result<Cond<Product>, Error> {
            let rows = rows.filter(principal.scope(&CATALOG_READ, Stock::ORG_ID, NO_OWNER)?);
            let variants = read
                .sub(Variant::ID)
                .filter(Variant::ACTIVE.eq(true))
                .filter(Variant::ID.exists_in(rows, Stock::VARIANT_ID));
            Ok(Product::ID.exists_in(variants, Variant::PRODUCT_ID))
        };
        // Kho đã tắt thì không bán được gì từ đó.
        let open = read.sub(StockPlace::ID).filter(StockPlace::ACTIVE.eq(true));
        let left = read.sub(Stock::ID).filter(Stock::IN_STOCK.eq(true));
        let left = holding(left.filter(Stock::WAREHOUSE_ID.exists_in(open, StockPlace::ID)))?;
        Ok(match self {
            StockChoice::In => left,
            StockChoice::Out => Cond::all().with(holding(read.sub(Stock::ID))?).with(!left),
        })
    }
}

/// Các kho mà một website lấy được hàng, đọc một lần cho cả request.
#[derive(Debug, Clone)]
pub(crate) struct Shelves(Vec<Uuid>);

impl Shelves {
    /// `units`: các nút website thấy, nút của chính nó đứng đầu; `None`: website của cả khách, bán từ kho phục vụ nút gốc.
    pub(crate) async fn at(
        read: &TenantRead<'_>,
        tenant: &TenantContext,
        units: Option<&[Uuid]>,
    ) -> Result<Shelves, Error> {
        let root = [root_of(tenant.id()).as_uuid()];
        let units = units.unwrap_or(&root);
        let own = units.first().copied().unwrap_or(root[0]);
        let from_above = Cond::all()
            .with(StockPlace::SERVES.eq("units_below".to_owned()))
            .with(StockPlace::ORG_ID.is_in(units.to_vec()));
        let serving = Cond::any()
            .with(StockPlace::ORG_ID.eq(own))
            .with(StockPlace::SERVES.eq("everyone".to_owned()))
            .with(from_above);
        let find = read.find::<StockPlace>().filter(StockPlace::ACTIVE.eq(true)).filter(serving);
        let rows = find.order_asc(StockPlace::ID).select((StockPlace::ID,)).all().await?;
        Ok(Shelves(rows.into_iter().map(|(id,)| id).collect()))
    }

    /// Biến thể ở cột `variant` của bảng `R` còn hàng: nằm trong một kho ở đây; hay không cần kho (hàng số, dịch vụ); hay là combo mà món
    /// nào cũng vậy. Số lượng của từng món trong combo thì không xét: chỉ biết còn hay hết.
    pub(crate) fn holding<R: Record>(
        &self,
        read: &TenantRead<'_>,
        variant: Col<R, Uuid>,
    ) -> Cond<R> {
        let physical = Kind::Physical.as_str().to_owned();
        let stored = || {
            read.sub(Stock::ID)
                .filter(Stock::IN_STOCK.eq(true))
                .filter(Stock::WAREHOUSE_ID.is_in(self.0.clone()))
        };
        let of_kind = |kinds: Cond<Product>| {
            let products = read.sub(Product::ID).filter(kinds);
            read.sub(Variant::ID).filter(Variant::PRODUCT_ID.exists_in(products, Product::ID))
        };
        let goods = of_kind(Cond::all().with(Product::KIND.eq(physical.clone())));
        // Món phải có tồn mà không kho nào ở đây còn.
        let lacking = read
            .sub(BundleItem::ID)
            .filter(BundleItem::COMPONENT_ID.exists_in(goods, Variant::ID))
            .filter(!BundleItem::COMPONENT_ID.exists_in(stored(), Stock::VARIANT_ID));
        let other = of_kind(Cond::all().with(Product::KIND.ne(physical)));
        let needs_none = Cond::all()
            // `R` có thể chính là bảng biến thể: câu con tương quan trên cùng một bảng thì không nói được dòng ở ngoài.
            .with(variant.in_sub(other))
            .with(!variant.exists_in(lacking, BundleItem::VARIANT_ID));
        Cond::any().with(variant.exists_in(stored(), Stock::VARIANT_ID)).with(needs_none)
    }
}

/// Dòng của các biến thể vừa bị xoá hẳn. Gọi SAU khi xoá biến thể: event tồn kho giữ khoá biến thể rồi mới ghi dòng mới ([`keep_stocks`]).
pub(crate) async fn erase(transaction: &TenantTx, variants: &[Uuid]) -> Result<(), Error> {
    for chunk in variants.chunks(500) {
        let gone = Stock::VARIANT_ID.is_in(chunk.to_vec());
        transaction.delete::<Stock>().filter(gone).exec().await?;
    }
    Ok(())
}

// ---- nghe ----------------------------------------------------------------------------------------------------------------

/// Phần cần của `inventory.stock_out`, `inventory.stock_back`.
#[derive(Debug, Deserialize)]
struct Told {
    org_id: Uuid,
    warehouse_id: Uuid,
    variant_id: Uuid,
    sequence: i64,
}

/// Phần cần của `inventory.warehouse_changed`.
#[derive(Debug, Deserialize)]
struct PlaceTold {
    before: Option<PlaceState>,
    after: Option<PlaceState>,
}

#[derive(Debug, Deserialize)]
struct PlaceState {
    id: Uuid,
    org_id: Uuid,
    active: bool,
    serves: String,
    /// Lần đổi cuối của kho, luôn tăng: so bằng nó thì hai máy chủ lệch giờ cũng không lẫn. Vắng ở event ghi
    /// trước khi `inventory` có trường này: khi đó dùng giờ của event.
    updated_at: Option<Timestamp>,
}

/// Phần cần của `inventory.state_restated`.
#[derive(Debug, Deserialize)]
struct StateTold {
    warehouses: Vec<PlaceState>,
    stocks: Vec<StockTold>,
}

#[derive(Debug, Deserialize)]
struct StockTold {
    #[serde(flatten)]
    stock: Told,
    level: String,
}

struct Listener;

#[autoxide_kernel::async_trait]
impl EventHandler for Listener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let tenant = &event.tenant;
        let work = || async {
            let transaction = tenant.db().begin_write().await?;
            match event.name.as_str() {
                STOCK_OUT | STOCK_BACK => heard_stock(&transaction, event).await?,
                PLACE_CHANGED => heard_place(&transaction, event).await?,
                RESTATED => heard_state(&transaction, event).await?,
                _ => {}
            }
            transaction.commit().await
        };
        match tenant.db().write_with_retry(work).await {
            // Hai event đầu tiên của một dòng tới cùng lúc: lần này dòng đã có.
            Err(error) if is_unique_violation(&error) => tenant.db().write_with_retry(work).await,
            done => done,
        }
    }
}

/// Như core giao event `name` của module `inventory` cho [`Listener`].
#[cfg(test)]
pub(crate) async fn hear(tenant: &TenantContext, name: &str, payload: serde_json::Value) {
    let event = Delivered::new(tenant.clone(), "inventory", name, payload);
    Listener.handle(&event).await.unwrap();
}

fn read_payload<T: serde::de::DeserializeOwned>(event: &Delivered) -> Result<T, Error> {
    serde_json::from_value(event.payload.clone())
        .map_err(|error| Error::internal(format!("event `{}`: {error}", event.name)))
}

async fn heard_stock(transaction: &TenantTx, event: &Delivered) -> Result<(), Error> {
    let told: Told = read_payload(event)?;
    keep_stocks(transaction, event, vec![(told, event.name == STOCK_BACK)]).await
}

async fn heard_place(transaction: &TenantTx, event: &Delivered) -> Result<(), Error> {
    let told: PlaceTold = read_payload(event)?;
    // Kho bị xoá thì chưa từng có hàng: giữ dòng, tắt nó, để event cũ tới muộn không bật lại.
    let gone = told.after.is_none();
    let Some(mut state) = told.after.or(told.before) else { return Ok(()) };
    if gone {
        // Xoá là việc cuối cùng của một kho, mà bản chụp mang giờ của lần đổi TRƯỚC đó: phải thắng cả event của lần đổi ấy tới muộn.
        state.active = false;
        let last = state.updated_at.map(|at| at + Duration::from_micros(1));
        state.updated_at = last.max(Some(event.occurred_at));
    }
    keep_places(transaction, event, vec![state]).await
}

/// `inventory` kể lại tình trạng lúc này: cho kho và hàng có từ trước khi module này biết nghe.
async fn heard_state(transaction: &TenantTx, event: &Delivered) -> Result<(), Error> {
    let told: StateTold = read_payload(event)?;
    keep_places(transaction, event, told.warehouses).await?;
    let stocks = told.stocks.into_iter().map(|one| (one.stock, one.level != OUT));
    keep_stocks(transaction, event, stocks.collect()).await
}

/// Ghi tình trạng các dòng `told` (và còn hàng không) như event kể, trừ dòng đã nghe điều mới hơn.
async fn keep_stocks(
    transaction: &TenantTx,
    event: &Delivered,
    told: Vec<(Told, bool)>,
) -> Result<(), Error> {
    // Mỗi (biến thể, kho) một dòng, sắp và khoá cùng một thứ tự: hai event cùng lúc không chờ nhau vòng tròn.
    let told: BTreeMap<(Uuid, Uuid), (Told, bool)> = told
        .into_iter()
        .map(|(told, in_stock)| ((told.variant_id, told.warehouse_id), (told, in_stock)))
        .collect();
    let variants: BTreeSet<Uuid> = told.keys().map(|(variant, _)| *variant).collect();
    let warehouses: BTreeSet<Uuid> = told.keys().map(|(_, warehouse)| *warehouse).collect();
    let near = Cond::all()
        .with(Stock::VARIANT_ID.is_in(variants))
        .with(Stock::WAREHOUSE_ID.is_in(warehouses));
    let slots = (Stock::ID, Stock::VARIANT_ID, Stock::WAREHOUSE_ID);
    let seen = transaction.find::<Stock>().filter(near).select(slots).all().await?;
    let seen: BTreeMap<(Uuid, Uuid), Uuid> = seen
        .into_iter()
        .map(|(id, variant, warehouse)| ((variant, warehouse), id))
        .filter(|(slot, _)| told.contains_key(slot))
        .collect();
    // Dòng chưa có: event có thể tới sau khi biến thể đã bị xoá hẳn, ghi thì không còn gì xoá nó. Khoá biến thể TRƯỚC dòng tồn, cùng thứ tự với
    // lệnh xoá; hàng trong thùng rác vẫn còn biến thể.
    let new = told.keys().filter(|slot| !seen.contains_key(slot)).map(|(variant, _)| *variant);
    let new: BTreeSet<Uuid> = new.collect();
    let mut alive = BTreeSet::new();
    if !new.is_empty() {
        let find = transaction.find::<Variant>().with_deleted().filter(Variant::ID.is_in(new));
        let found = find.order_asc(Variant::ID).for_share().all().await?;
        alive.extend(found.into_iter().map(|variant| variant.id));
    }
    let known = Stock::ID.is_in(seen.values().copied());
    let known = transaction.find::<Stock>().filter(known).order_asc(Stock::ID).for_update();
    let known: HashMap<(Uuid, Uuid), Stock> = known
        .all()
        .await?
        .into_iter()
        .map(|row| ((row.variant_id, row.warehouse_id), row))
        .collect();
    let mut fresh = Vec::new();
    for (slot, (told, in_stock)) in told {
        let Some(old) = known.get(&slot) else {
            // Event khác vừa thêm đúng dòng này thì index duy nhất từ chối, và `Listener` làm lại từ đầu.
            if alive.contains(&told.variant_id) {
                fresh.push(Stock {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(event.tenant.id()),
                    org_id: told.org_id,
                    warehouse_id: told.warehouse_id,
                    variant_id: told.variant_id,
                    in_stock,
                    sequence: told.sequence,
                    told_at: event.occurred_at,
                });
            }
            continue;
        };
        if (old.sequence, old.told_at) > (told.sequence, event.occurred_at) {
            continue;
        }
        let update = transaction
            .update::<Stock>()
            .set(Stock::ORG_ID, told.org_id)
            .set(Stock::IN_STOCK, in_stock)
            .set(Stock::SEQUENCE, told.sequence)
            .set(Stock::TOLD_AT, event.occurred_at);
        update.filter(Stock::ID.eq(old.id)).exec().await?;
    }
    transaction.insert_many(fresh).exec().await.map(drop)
}

/// Như [`keep_stocks`], cho kho.
async fn keep_places(
    transaction: &TenantTx,
    event: &Delivered,
    told: Vec<PlaceState>,
) -> Result<(), Error> {
    let told: BTreeMap<Uuid, PlaceState> =
        told.into_iter().map(|state| (state.id, state)).collect();
    let known = StockPlace::ID.is_in(told.keys().copied());
    let known = transaction.find::<StockPlace>().filter(known).order_asc(StockPlace::ID);
    let known: HashMap<Uuid, StockPlace> =
        known.for_update().all().await?.into_iter().map(|row| (row.id, row)).collect();
    let mut fresh = Vec::new();
    for (id, state) in told {
        let told_at = state.updated_at.unwrap_or(event.occurred_at);
        let Some(old) = known.get(&id) else {
            fresh.push(StockPlace {
                id,
                tenant_id: TenantKey::new(event.tenant.id()),
                org_id: state.org_id,
                active: state.active,
                serves: state.serves,
                told_at,
            });
            continue;
        };
        if old.told_at > told_at {
            continue;
        }
        let update = transaction
            .update::<StockPlace>()
            .set(StockPlace::ORG_ID, state.org_id)
            .set(StockPlace::ACTIVE, state.active)
            .set(StockPlace::SERVES, state.serves)
            .set(StockPlace::TOLD_AT, told_at);
        update.filter(StockPlace::ID.eq(id)).exec().await?;
    }
    transaction.insert_many(fresh).exec().await.map(drop)
}

pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest.records([RecordInfo::of::<Stock>(), RecordInfo::of::<StockPlace>()])
}

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    let listener = Arc::new(Listener);
    for event in [STOCK_OUT, STOCK_BACK, PLACE_CHANGED, RESTATED] {
        // Module kho có thể không có trong chương trình.
        context.subscribe(Subscription::optional(event, listener.clone()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::time::Duration;
    use autoxide_testkit::TestDatabase;
    use serde_json::json;

    use super::*;

    /// Event không theo thứ tự và có thể tới hai lần: chỉ tình trạng mới nhất được giữ.
    #[tokio::test]
    async fn event_toi_lon_xon() {
        TestDatabase::run(async |test| {
            let app = crate::tests::app(test).await;
            let tenant = app.default_tenant();
            let (house, unit) = (Uuid::now_v7(), Uuid::now_v7());
            let body = crate::tests::simple("Hàng", "HANG");
            let made = crate::tests::ok(&app, "POST", "/products", Some(body)).await;
            let variant = made["variants"][0]["id"].clone();
            let now = Timestamp::now();
            let hear = async |name: &str, minute: i64, payload: serde_json::Value| {
                let mut event = Delivered::new(tenant.clone(), "inventory", name, payload);
                event.occurred_at = now + Duration::from_mins(minute);
                for _ in 0..2 {
                    Listener.handle(&event).await.unwrap();
                }
            };
            let stock = |sequence: i64| json!({"org_id": unit, "warehouse_id": house, "variant_id": variant, "sequence": sequence, "level": "x"});
            let left = async || {
                let rows = tenant.db().read_latest().find::<Stock>().all().await.unwrap();
                assert_eq!(rows.len(), 1);
                rows[0].in_stock
            };
            hear(STOCK_BACK, 5, stock(7)).await;
            hear(STOCK_OUT, 1, stock(3)).await;
            assert!(left().await, "event cũ tới muộn");
            // Hết hạn lúc nửa đêm: cùng số thứ tự sổ, giờ sau hơn.
            hear(STOCK_OUT, 9, stock(7)).await;
            assert!(!left().await);
            hear(STOCK_BACK, 5, stock(7)).await;
            assert!(!left().await);

            let place = |active: bool| json!({"id": house, "org_id": unit, "code": "A", "active": active, "serves": "everyone"});
            let known = async || {
                let rows = tenant.db().read_latest().find::<StockPlace>().all().await.unwrap();
                assert_eq!(rows.len(), 1);
                rows[0].active
            };
            hear(PLACE_CHANGED, 5, json!({"before": place(true), "after": null})).await;
            hear(PLACE_CHANGED, 1, json!({"before": null, "after": place(true)})).await;
            assert!(!known().await, "kho đã xoá không sống lại");
            hear(PLACE_CHANGED, 7, json!({"before": place(false), "after": place(true)})).await;
            assert!(known().await);
            // Hai máy chủ lệch đồng hồ: giờ đổi của chính kho quyết, không phải giờ của event.
            let at = |active: bool, minute: i64| {
                let mut place = place(active);
                place["updated_at"] = json!(now + Duration::from_mins(minute));
                place
            };
            hear(RESTATED, 30, json!({"warehouses": [at(true, 10)], "stocks": []})).await;
            hear(PLACE_CHANGED, 20, json!({"before": at(true, 10), "after": at(false, 11)})).await;
            assert!(!known().await);
            hear(PLACE_CHANGED, 21, json!({"before": at(false, 11), "after": at(true, 12)})).await;
            assert!(known().await);
            // Xoá thắng cả event của lần đổi cuối tới muộn.
            hear(PLACE_CHANGED, 0, json!({"before": at(true, 12), "after": null})).await;
            hear(PLACE_CHANGED, 21, json!({"before": at(false, 11), "after": at(true, 12)})).await;
            assert!(!known().await);
        })
        .await
        .unwrap();
    }

    /// Tin tồn kho tới sau, hay cùng lúc, với lệnh xoá hẳn hàng: không để lại dòng nào, vì không còn gì xoá nó nữa. Hàng trong thùng rác thì vẫn
    /// nhận tin: nó khôi phục được.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn tin_toi_sau_khi_xoa_han() {
        TestDatabase::run(async |test| {
            let app = crate::tests::app(test).await;
            let tenant = app.default_tenant();
            let rows = async || tenant.db().read_latest().find::<Stock>().count().await.unwrap();
            let remove = async |uri: &str| {
                let answer = crate::tests::send(&app, "ada", "DELETE", uri, "*", None).await;
                assert!(answer.0.is_success(), "{}", answer.1);
            };
            for round in 0..8 {
                let body = crate::tests::simple("Hàng", &format!("HANG-{round}"));
                let made = crate::tests::ok(&app, "POST", "/products", Some(body)).await;
                let uri = format!("/products/{}", crate::tests::id(&made));
                let told = |sequence: i64, house: u128| {
                    let house = Uuid::from_u128(house);
                    json!({"org_id": house, "warehouse_id": house, "variant_id": made["variants"][0]["id"],
                        "sequence": sequence, "level": "x"})
                };
                remove(&uri).await;
                hear(&tenant, STOCK_BACK, told(1, 5)).await;
                assert_eq!(rows().await, 1, "hàng trong thùng rác");
                let trash = format!("/trash{uri}");
                // Cả dòng đã có (kho 5) lẫn dòng mới (kho 6).
                tokio::join!(
                    remove(&trash),
                    hear(&tenant, STOCK_OUT, told(2, 5)),
                    hear(&tenant, STOCK_BACK, told(3, 6)),
                );
                assert_eq!(rows().await, 0, "vòng {round}");
                hear(&tenant, STOCK_BACK, told(4, 7)).await;
                assert_eq!(rows().await, 0, "vòng {round}, tin tới muộn");
            }
        })
        .await
        .unwrap();
    }
}
