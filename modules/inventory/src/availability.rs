//! Nơi bán ở một nút bán được bao nhiêu của từng biến thể. Số câu truy vấn không theo số biến thể.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::db::{Queries as _, TenantLatest};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{OrgTree, TenantContext};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use crate::api::{Availability, MAX_IDS, Place, StockLevel, StockQuery};
use crate::entity::{Lot, Stock, Warehouse, level};
use crate::goods::{Goods, bundles};
use crate::sellable::{available, is_expired, level_of, today, unsellable};
use crate::service::InventoryService;
use crate::warehouses::usable;

pub(crate) fn too_many() -> Error {
    Error::validation(vec![
        FieldError::new("variant_ids", "length", "must have at most {max} ids")
            .with_param("max", MAX_IDS),
    ])
}

/// Hàng nằm trong kho mà không giữ cho đơn mới được.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Unsellable {
    /// Ở lô đã hết hạn.
    pub expired: i64,
    /// Chưa giữ cho ai, ở lô còn quá ít ngày (`Stock::min_days_left`).
    pub short_dated: i64,
}

impl Unsellable {
    pub(crate) fn total(self) -> i64 {
        self.expired + self.short_dated
    }
}

/// Phần không bán được của mỗi dòng tồn trong `stocks`. Dòng không có lô nào như vậy thì vắng mặt.
pub(crate) async fn unsellable_of(
    read: &TenantLatest<'_>,
    stocks: impl IntoIterator<Item = Uuid>,
    today: Date,
) -> Result<HashMap<Uuid, Unsellable>, Error> {
    let find = read.find::<Lot>().filter(Lot::STOCK_ID.is_in(stocks));
    let find = find.filter(Lot::SELL_UNTIL.lt(Some(today))).filter(Lot::ON_HAND.gt(0));
    let mut found: HashMap<Uuid, Unsellable> = HashMap::new();
    for lot in find.all().await? {
        let own = found.entry(lot.stock_id).or_default();
        let part = unsellable(&lot, today);
        if is_expired(lot.expires_on, today) {
            own.expired += part
        } else {
            own.short_dated += part
        }
    }
    Ok(found)
}

/// Phần của một biến thể ở các kho phục vụ nơi bán.
#[derive(Default)]
struct Shelves {
    places: Vec<Place>,
    backorder: bool,
    /// Có kho còn hàng mà chưa tới ngưỡng sắp hết.
    plenty: bool,
}

impl Shelves {
    fn total(&self) -> i64 {
        self.places.iter().map(|place| place.available).sum()
    }
}

fn tracked(
    variant_id: Uuid,
    total: i64,
    backorder: bool,
    plenty: bool,
    places: Vec<Place>,
) -> Availability {
    let level = match total {
        ..=0 => StockLevel::OutOfStock,
        _ if plenty => StockLevel::InStock,
        _ => StockLevel::LowStock,
    };
    Availability { variant_id, tracked: true, available: total.max(0), backorder, level, places }
}

impl InventoryService {
    pub(crate) async fn available_at(
        &self,
        tenant: &TenantContext,
        query: StockQuery<'_>,
    ) -> Result<Vec<Availability>, Error> {
        if query.variant_ids.len() > MAX_IDS {
            return Err(too_many());
        }
        let asked: BTreeSet<Uuid> = query.variant_ids.iter().copied().collect();
        if asked.is_empty() {
            return Ok(Vec::new());
        }
        let goods = Goods::load(self.catalog.as_ref(), tenant, asked.iter().copied()).await?;
        let read = tenant.db().read_latest();
        OrgTree::ensure_exists(&read, tenant.id(), query.org_id).await?;
        let mut houses = usable(&read, tenant, query.org_id.as_uuid()).await?;
        if let Some(only) = query.warehouse_id {
            houses.retain(|house| house.id == only);
        }
        self.available_in(tenant, &goods, &houses, asked).await
    }

    /// Số bán được của `asked` ở các kho `houses` (đã theo thứ tự ưu tiên). Biến thể mà `goods` không có thì bỏ qua.
    async fn available_in(
        &self,
        tenant: &TenantContext,
        goods: &Goods,
        houses: &[Warehouse],
        asked: BTreeSet<Uuid>,
    ) -> Result<Vec<Availability>, Error> {
        let combos: Vec<Uuid> = asked.iter().copied().filter(|id| goods.is_bundle(*id)).collect();
        let combos = bundles(self.catalog.as_ref(), tenant, &combos).await?;
        let inside: BTreeSet<Uuid> = combos.values().flatten().map(|(id, _)| *id).collect();
        let parts = Goods::load(self.catalog.as_ref(), tenant, inside.iter().copied()).await?;
        let direct = asked.iter().copied().filter(|id| goods.is_tracked(*id));
        let counted = direct.chain(inside.iter().copied().filter(|id| parts.is_tracked(*id)));
        let shelves = shelves(&tenant.db().read_latest(), houses, counted.collect()).await?;
        let none = Shelves::default();
        let shelf = |id: Uuid| shelves.get(&id).unwrap_or(&none);
        let everywhere = houses.iter().any(|house| house.allow_backorder);
        let mut answers = Vec::new();
        for id in asked {
            if goods.is_tracked(id) {
                let one = shelf(id);
                // Biến thể chưa có dòng tồn ở đâu: theo mặc định của kho.
                let backorder = one.backorder || (everywhere && !shelves.contains_key(&id));
                let places = one.places.iter().copied().filter(|place| place.available > 0);
                answers.push(tracked(id, one.total(), backorder, one.plenty, places.collect()));
            } else if goods.is_bundle(id) {
                let contents = combos.get(&id).map(Vec::as_slice).unwrap_or_default();
                answers.push(bundle(id, contents, &parts, everywhere, &shelves));
            } else if goods.get(id).is_some() {
                answers.push(Availability {
                    variant_id: id,
                    tracked: false,
                    available: 0,
                    backorder: false,
                    level: StockLevel::InStock,
                    places: Vec::new(),
                });
            }
        }
        Ok(answers)
    }
}

/// Combo bán được bằng món ít nhất cho phép. Món không có tồn (dịch vụ) thì không giới hạn; món đã bị xoá thì combo hết hàng.
fn bundle(
    id: Uuid,
    contents: &[(Uuid, i64)],
    parts: &Goods,
    everywhere: bool,
    shelves: &HashMap<Uuid, Shelves>,
) -> Availability {
    let (mut whole, mut backorder, mut plenty) = (None::<i64>, true, true);
    let mut missing = contents.is_empty();
    for (part, each) in contents {
        if parts.get(*part).is_none() {
            missing = true;
        } else if parts.is_tracked(*part) {
            let shelf = shelves.get(part);
            let count = shelf.map_or(0, Shelves::total).max(0) / (*each).max(1);
            whole = Some(whole.map_or(count, |known| known.min(count)));
            backorder &= shelf.map_or(everywhere, |shelf| shelf.backorder);
            plenty &= shelf.is_some_and(|shelf| shelf.plenty);
        }
    }
    if missing {
        return tracked(id, 0, false, false, Vec::new());
    }
    match whole {
        Some(whole) => tracked(id, whole, backorder, plenty, Vec::new()),
        None => Availability {
            variant_id: id,
            tracked: false,
            available: 0,
            backorder: false,
            level: StockLevel::InStock,
            places: Vec::new(),
        },
    }
}

async fn shelves(
    read: &TenantLatest<'_>,
    houses: &[Warehouse],
    variants: BTreeSet<Uuid>,
) -> Result<HashMap<Uuid, Shelves>, Error> {
    let mut found: HashMap<Uuid, Shelves> = HashMap::new();
    if houses.is_empty() || variants.is_empty() {
        return Ok(found);
    }
    let find = read.find::<Stock>();
    let find = find
        .filter(Stock::WAREHOUSE_ID.is_in(houses.iter().map(|house| house.id)))
        .filter(Stock::VARIANT_ID.is_in(variants));
    let stocks = find.all().await?;
    let ids = stocks.iter().map(|stock| stock.id);
    let unsellable = unsellable_of(read, ids, today(Timestamp::now())).await?;
    let mut by_house: BTreeMap<(Uuid, Uuid), Stock> = BTreeMap::new();
    for stock in stocks {
        by_house.insert((stock.variant_id, stock.warehouse_id), stock);
    }
    let variants: BTreeSet<Uuid> = by_house.keys().map(|(variant, _)| *variant).collect();
    for variant in variants {
        let shelf = found.entry(variant).or_default();
        for house in houses {
            let stock = by_house.get(&(variant, house.id));
            shelf.backorder |=
                stock.and_then(|stock| stock.allow_backorder).unwrap_or(house.allow_backorder);
            let Some(stock) = stock else { continue };
            let gone = unsellable.get(&stock.id).map_or(0, |one| one.total());
            // Kho đang âm (đã hứa quá số có) không ăn vào hàng của kho khác: đơn lấy ở từng kho.
            let left = available(stock, gone).max(0);
            shelf.plenty |= level_of(left, stock.low_threshold) == level::IN_STOCK;
            shelf.places.push(Place { warehouse_id: house.id, available: left });
        }
    }
    Ok(found)
}
