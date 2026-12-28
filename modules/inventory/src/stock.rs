//! Đọc số tồn, lô, sổ kho; đặt ngưỡng sắp hết và cho đặt trước của một biến thể ở một kho.

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Expr, Queries as _, TenantLatest, sum};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use modules_common::scope;
use uuid::Uuid;

use crate::availability::{Unsellable, unsellable_of};
use crate::book::{Book, Missing, TOTAL_MAX, Who};
use crate::entity::{Entry, Lot, PurchaseLine, Stock, TransferLine, level};
use crate::errors::refuse;
use crate::events::{StockSettingsChanged, StockSettingsSnapshot};
use crate::goods::{Goods, GoodsName};
use crate::permissions::{INVENTORY_COSTS_READ, INVENTORY_MANAGE, INVENTORY_READ};
use crate::sellable::{sell_until, today};
use crate::service::{InventoryService, house_for, next_version, unchanged};
use crate::worth::Worth;

/// Một dòng tồn kèm những số tính lúc đọc.
#[derive(Debug, Clone)]
pub(crate) struct StockView {
    pub stock: Stock,
    /// Nằm ở lô đã hết hạn, hay còn quá ít ngày để bán.
    pub unsellable: Unsellable,
    /// Đang trên đường tới kho này từ kho khác.
    pub incoming: i64,
    /// Đã đặt mua cho kho này mà chưa về.
    pub ordered: i64,
    /// Bao nhiêu chiếc đang nằm đây có ghi số sê-ri.
    pub serials: i64,
    /// Giá vốn của hàng đang nằm đây; `None`: người đọc không được xem giá, chưa biết giá cái nào, hay các lô tính bằng hai thứ tiền.
    pub worth: Option<Worth>,
    /// `None`: hàng không còn trong `catalog`.
    pub goods: Option<GoodsName>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct StockFilter {
    /// Chỉ kho của đúng nút này, không của nút dưới.
    pub org_id: Option<Uuid>,
    pub warehouse_id: Option<Uuid>,
    pub variant_id: Option<Uuid>,
    pub level: Option<String>,
    /// Để ở chỗ bắt đầu bằng chữ này.
    pub location: Option<String>,
}

/// Thứ người ta đặt cho một biến thể ở một kho; đặt là thay hết.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StockSettings {
    pub low_threshold: Option<i64>,
    pub allow_backorder: Option<bool>,
    pub reorder_to: Option<i64>,
    pub min_days_left: Option<i32>,
    pub location: Option<String>,
}

const LOCATION_MAX: usize = 64;
const MIN_DAYS_MAX: i32 = 3650;

/// Chỗ để hàng: viết hoa, không khoảng trắng thừa.
pub(crate) fn location_code(
    field: &str,
    raw: Option<String>,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let code = raw.map(|raw| raw.trim().to_uppercase()).filter(|code| !code.is_empty())?;
    let allowed = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ' ');
    if code.chars().count() > LOCATION_MAX || !code.chars().all(allowed) {
        problems.push(
            FieldError::new(
                field,
                "characters",
                "must be at most {max} letters, digits, spaces, `-`, `_`, `.` or `/`",
            )
            .with_param("max", LOCATION_MAX),
        );
    }
    Some(code)
}

/// Dòng tồn để ở khu `location`: chỗ của nó bắt đầu bằng chữ đó.
pub(crate) fn at_location(location: &str) -> Cond<Stock> {
    Stock::LOCATION.starts_with_verbatim(location)
}

fn check_settings(input: StockSettings) -> Result<StockSettings, Error> {
    let mut problems = Vec::new();
    for (field, number) in
        [("low_threshold", input.low_threshold), ("reorder_to", input.reorder_to)]
    {
        if number.is_some_and(|number| !(0..=TOTAL_MAX).contains(&number)) {
            problems.push(
                FieldError::new(field, "range", "must be between 0 and {max}")
                    .with_param("max", TOTAL_MAX),
            );
        }
    }
    if let (Some(low), Some(to)) = (input.low_threshold, input.reorder_to)
        && to <= low
    {
        problems.push(FieldError::new(
            "reorder_to",
            "range",
            "must be more than `low_threshold`: an order up to it has to end the shortage",
        ));
    }
    if input.reorder_to.is_some() && input.low_threshold.is_none() {
        problems.push(FieldError::new(
            "low_threshold",
            "required",
            "must be given with `reorder_to`: it says when to order",
        ));
    }
    if input.min_days_left.is_some_and(|days| !(0..=MIN_DAYS_MAX).contains(&days)) {
        problems.push(
            FieldError::new("min_days_left", "range", "must be between 0 and {max}")
                .with_param("max", MIN_DAYS_MAX),
        );
    }
    let location = location_code("location", input.location, &mut problems);
    refuse(problems)?;
    // 0 ngày là như không đặt.
    let min_days_left = input.min_days_left.filter(|days| *days > 0);
    Ok(StockSettings { location, min_days_left, ..input })
}

#[derive(Debug, Clone, Default)]
pub(crate) struct LotFilter {
    pub org_id: Option<Uuid>,
    pub warehouse_id: Option<Uuid>,
    pub variant_id: Option<Uuid>,
    pub expires_before: Option<Date>,
    /// Chỉ lô còn hàng.
    pub in_stock: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct EntryFilter {
    /// Đúng nút này.
    pub org_id: Option<Uuid>,
    pub warehouse_id: Option<Uuid>,
    pub variant_id: Option<Uuid>,
    pub kind: Option<String>,
    pub reference: Option<String>,
    pub source_id: Option<Uuid>,
    /// Từ lúc này, và trước lúc này.
    pub from: Option<Timestamp>,
    pub to: Option<Timestamp>,
}

/// Dòng sổ kèm mã lô, tên hàng; đơn giá đã bỏ khi người đọc không được xem.
#[derive(Debug, Clone)]
pub(crate) struct EntryView {
    pub entry: Entry,
    pub lot_code: Option<String>,
    pub goods: Option<GoodsName>,
}

/// Lô cho người không được xem giá vốn.
pub(crate) fn without_cost(lot: Lot) -> Lot {
    Lot { costed: 0, cost_minor: 0, cost_currency: None, ..lot }
}

fn nobody<R: autoxide_kernel::db::Record>() -> Option<Col<R, Uuid>> {
    None
}

/// Tổng đang đi đường tới từng (kho, biến thể) của `stocks`.
async fn incoming_of(
    read: &TenantLatest<'_>,
    stocks: &[Stock],
) -> Result<HashMap<(Uuid, Uuid), i64>, Error> {
    let find = read.find::<TransferLine>().filter(TransferLine::OPEN.eq(true));
    let houses: BTreeSet<Uuid> = stocks.iter().map(|stock| stock.warehouse_id).collect();
    let variants: BTreeSet<Uuid> = stocks.iter().map(|stock| stock.variant_id).collect();
    let find = find
        .filter(TransferLine::TO_WAREHOUSE_ID.is_in(houses))
        .filter(TransferLine::VARIANT_ID.is_in(variants));
    // Dòng còn mở thì chưa có phần nào về kho đi hay coi là mất: còn thiếu = gửi - đã nhận.
    let what = (
        TransferLine::TO_WAREHOUSE_ID,
        TransferLine::VARIANT_ID,
        sum(TransferLine::QUANTITY),
        sum(Expr::coalesce(TransferLine::RECEIVED, Expr::value(0))),
    );
    let rows = find.select(what).group_by(TransferLine::TO_WAREHOUSE_ID);
    let rows = rows.group_by(TransferLine::VARIANT_ID).all().await?;
    let left = rows.into_iter();
    Ok(left.map(|(house, variant, all, came)| ((house, variant), all - came)).collect())
}

/// Giá vốn của từng dòng trong `stocks`.
async fn worth_of(
    read: &TenantLatest<'_>,
    stocks: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, Option<Worth>>, Error> {
    let find = read.find::<Lot>().filter(Lot::STOCK_ID.is_in(stocks)).filter(Lot::COSTED.gt(0));
    let what = (Lot::STOCK_ID, Lot::COST_CURRENCY, sum(Lot::COSTED), sum(Lot::COST_MINOR));
    let rows = find.select(what).group_by(Lot::STOCK_ID).group_by(Lot::COST_CURRENCY);
    let mut known: HashMap<Uuid, Option<Worth>> = HashMap::new();
    for (id, code, costed, minor) in rows.all().await? {
        let worth = Worth::read(costed, minor, code.as_deref())?;
        known.entry(id).and_modify(|known| *known = None).or_insert(Some(worth));
    }
    Ok(known)
}

/// Tổng đã đặt mua của từng (kho, biến thể) của `stocks`.
async fn ordered_of(
    read: &TenantLatest<'_>,
    stocks: &[Stock],
) -> Result<HashMap<(Uuid, Uuid), i64>, Error> {
    let houses: BTreeSet<Uuid> = stocks.iter().map(|stock| stock.warehouse_id).collect();
    let variants: BTreeSet<Uuid> = stocks.iter().map(|stock| stock.variant_id).collect();
    let find = read.find::<PurchaseLine>().filter(PurchaseLine::OPEN.eq(true));
    let find = find
        .filter(PurchaseLine::WAREHOUSE_ID.is_in(houses))
        .filter(PurchaseLine::VARIANT_ID.is_in(variants));
    let what = (
        PurchaseLine::WAREHOUSE_ID,
        PurchaseLine::VARIANT_ID,
        sum(PurchaseLine::QUANTITY),
        sum(PurchaseLine::RECEIVED),
    );
    let rows = find.select(what).group_by(PurchaseLine::WAREHOUSE_ID);
    let rows = rows.group_by(PurchaseLine::VARIANT_ID).all().await?;
    let left = rows.into_iter();
    Ok(left.map(|(house, variant, all, came)| ((house, variant), all - came)).collect())
}

impl InventoryService {
    async fn views(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        stocks: Vec<Stock>,
    ) -> Result<Vec<StockView>, Error> {
        if stocks.is_empty() {
            return Ok(Vec::new());
        }
        let read = tenant.db().read_latest();
        let ids = stocks.iter().map(|stock| stock.id);
        let unsellable = unsellable_of(&read, ids.clone(), today(Timestamp::now())).await?;
        let find = read.find::<Lot>().filter(Lot::STOCK_ID.is_in(ids));
        let find = find.filter(Lot::SERIALS.gt(0));
        let serials = find.select((Lot::STOCK_ID, sum(Lot::SERIALS))).group_by(Lot::STOCK_ID);
        let serials: HashMap<Uuid, i64> = serials.all().await?.into_iter().collect();
        let units = stocks.iter().map(|stock| stock.org_id);
        let costs = self.units_with_costs(tenant, principal, units).await?;
        let priced = stocks.iter().filter(|stock| costs.contains(&stock.org_id));
        let worth = worth_of(&read, priced.map(|stock| stock.id)).await?;
        let incoming = incoming_of(&read, &stocks).await?;
        let ordered = ordered_of(&read, &stocks).await?;
        let variants = stocks.iter().map(|stock| stock.variant_id);
        let goods = Goods::load(self.catalog.as_ref(), tenant, variants).await?;
        let views = stocks.into_iter().map(|stock| StockView {
            unsellable: unsellable.get(&stock.id).copied().unwrap_or_default(),
            incoming: incoming.get(&(stock.warehouse_id, stock.variant_id)).copied().unwrap_or(0),
            ordered: ordered.get(&(stock.warehouse_id, stock.variant_id)).copied().unwrap_or(0),
            serials: serials.get(&stock.id).copied().unwrap_or(0),
            worth: worth.get(&stock.id).copied().flatten(),
            goods: goods.name(stock.variant_id),
            stock,
        });
        Ok(views.collect())
    }

    pub(crate) async fn list_stock(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &StockFilter,
        page: &PageRequest,
    ) -> Result<Page<StockView>, Error> {
        let allowed = principal.scope(&INVENTORY_READ, Stock::ORG_ID, nobody())?;
        let read = tenant.db().read_latest();
        let mut find = read.find::<Stock>().filter(allowed);
        if let Some(id) = filter.org_id {
            find = find.filter(Stock::ORG_ID.eq(id));
        }
        if let Some(id) = filter.warehouse_id {
            find = find.filter(Stock::WAREHOUSE_ID.eq(id));
        }
        if let Some(id) = filter.variant_id {
            find = find.filter(Stock::VARIANT_ID.eq(id));
        }
        if let Some(level) = &filter.level {
            find = find.filter(Stock::LEVEL.eq(level.clone()));
        }
        if let Some(location) = &filter.location {
            find = find.filter(at_location(&location.trim().to_uppercase()));
        }
        let Page { data, pagination } = find.page(Stock::ID, page).await?;
        Ok(Page { data: self.views(tenant, principal, data).await?, pagination })
    }

    /// Một dòng tồn; chưa có dòng nào thì 404 `inventory.stock_not_found`.
    pub(crate) async fn get_stock(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        warehouse_id: Uuid,
        variant_id: Uuid,
    ) -> Result<StockView, Error> {
        self.house_to_read(tenant, principal, warehouse_id).await?;
        let read = tenant.db().read_latest();
        let find = read.find::<Stock>().filter(Stock::WAREHOUSE_ID.eq(warehouse_id));
        let row = find.filter(Stock::VARIANT_ID.eq(variant_id)).one().await?;
        let row = row.ok_or_else(|| {
            Error::not_found(
                "inventory.stock_not_found",
                "This warehouse never had the variant `{id}`.",
            )
            .with_param("id", variant_id)
        })?;
        let mut views = self.views(tenant, principal, vec![row]).await?;
        views.pop().ok_or_else(|| Error::internal("a stock row lost its answer"))
    }

    /// Các dòng đang sắp hết hay đã hết, trong những dòng có đặt ngưỡng: thứ cần nhập thêm (`reorder.rs`).
    pub(crate) async fn list_reorder(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org_id: Option<Uuid>,
        warehouse_id: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<StockView>, Error> {
        let allowed = principal.scope(&INVENTORY_READ, Stock::ORG_ID, nobody())?;
        let read = tenant.db().read_latest();
        let low = [level::LOW, level::OUT].map(str::to_owned);
        let find = read.find::<Stock>().filter(allowed).filter(Stock::LEVEL.is_in(low));
        let mut find = find.filter(Stock::LOW_THRESHOLD.is_not_null());
        if let Some(id) = org_id {
            find = find.filter(Stock::ORG_ID.eq(id));
        }
        if let Some(id) = warehouse_id {
            find = find.filter(Stock::WAREHOUSE_ID.eq(id));
        }
        let Page { data, pagination } = find.page(Stock::ID, page).await?;
        Ok(Page { data: self.views(tenant, principal, data).await?, pagination })
    }

    /// Đặt ngưỡng sắp hết, cho đặt trước, mức nhập thêm, số ngày hạn tối thiểu, chỗ để. Biến thể chưa từng có ở kho thì lập dòng tồn (số 0), để kho mới khai sẵn được.
    pub(crate) async fn set_stock_settings(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        (warehouse_id, variant_id): (Uuid, Uuid),
        input: StockSettings,
        expected: Option<Timestamp>,
    ) -> Result<StockView, Error> {
        let input = &check_settings(input)?;
        let org = self.unit_of_house(tenant, principal, &INVENTORY_MANAGE, warehouse_id).await?;
        let goods = self.goods_here(tenant, warehouse_id, [variant_id]).await?;
        goods.ensure_seen_at(self.catalog.as_ref(), tenant, principal, org).await?;
        let who = &Who::of(principal);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let house = house_for(&transaction, principal, &INVENTORY_MANAGE, warehouse_id).await?;
            let variants = BTreeSet::from([variant_id]);
            let houses = std::slice::from_ref(&house);
            // Chỉ để lập và khoá dòng; đóng ngay, rồi mở lại sau khi đổi để mức tồn tính theo ngưỡng mới.
            let book = Book::open(
                &transaction,
                tenant,
                &self.outbox,
                who,
                houses,
                &variants,
                Missing::Create,
            )
            .await?;
            book.close().await?;
            let find = transaction.find::<Stock>().filter(Stock::WAREHOUSE_ID.eq(house.id));
            let before = find.filter(Stock::VARIANT_ID.eq(variant_id)).for_update().one().await?;
            let before = before.ok_or_else(|| Error::internal("a stock row vanished"))?;
            // Dòng vừa lập ở trên thì bên gọi chưa từng đọc được phiên bản nào: chỉ `*` mới qua.
            unchanged(expected, before.settings_at)?;
            let StockSettings {
                low_threshold,
                allow_backorder,
                reorder_to,
                min_days_left,
                location,
            } = input.clone();
            let after = Stock {
                low_threshold,
                allow_backorder,
                reorder_to,
                min_days_left,
                location: location.clone(),
                settings_at: next_version(before.settings_at),
                ..before.clone()
            };
            let update = transaction
                .update::<Stock>()
                .set(Stock::LOW_THRESHOLD, low_threshold)
                .set(Stock::ALLOW_BACKORDER, allow_backorder)
                .set(Stock::REORDER_TO, reorder_to)
                .set(Stock::MIN_DAYS_LEFT, min_days_left)
                .set(Stock::LOCATION, location)
                .set(Stock::SETTINGS_AT, after.settings_at);
            update.filter(Stock::ID.eq(before.id)).exec().await?;
            if min_days_left != before.min_days_left {
                let find = transaction.find::<Lot>().filter(Lot::STOCK_ID.eq(before.id));
                for lot in find.filter(Lot::EXPIRES_ON.is_not_null()).all().await? {
                    let day = sell_until(lot.expires_on, min_days_left);
                    let update = transaction.update::<Lot>().set(Lot::SELL_UNTIL, day);
                    update.filter(Lot::ID.eq(lot.id)).exec().await?;
                }
            }
            let (was, is) = (StockSettingsSnapshot::of(&before), StockSettingsSnapshot::of(&after));
            let event = StockSettingsChanged(Change::updated(was, is));
            let subject = Some(format!("inventory.stock:{}", before.id));
            let actor = Actor::from(principal);
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            let book =
                Book::open_rows(&transaction, tenant, &self.outbox, who, [before.id]).await?;
            book.close().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        self.get_stock(tenant, principal, warehouse_id, variant_id).await
    }

    pub(crate) async fn list_lots(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &LotFilter,
        page: &PageRequest,
    ) -> Result<Page<(Lot, Option<GoodsName>)>, Error> {
        let allowed = principal.scope(&INVENTORY_READ, Lot::ORG_ID, nobody())?;
        let read = tenant.db().read_latest();
        // Lô mã rỗng là chỗ của hàng không theo lô, không phải một lô.
        let mut find = read.find::<Lot>().filter(allowed).filter(Lot::CODE.ne(String::new()));
        if let Some(id) = filter.org_id {
            find = find.filter(Lot::ORG_ID.eq(id));
        }
        if let Some(id) = filter.warehouse_id {
            find = find.filter(Lot::WAREHOUSE_ID.eq(id));
        }
        if let Some(id) = filter.variant_id {
            find = find.filter(Lot::VARIANT_ID.eq(id));
        }
        if let Some(day) = filter.expires_before {
            find = find.filter(Lot::EXPIRES_ON.lt(Some(day)));
        }
        if filter.in_stock {
            find = find.filter(Lot::ON_HAND.gt(0));
        }
        let Page { data, pagination } = find.page(Lot::ID, page).await?;
        let variants = data.iter().map(|lot| lot.variant_id);
        let goods = Goods::load(self.catalog.as_ref(), tenant, variants).await?;
        let units = data.iter().filter(|lot| lot.costed > 0).map(|lot| lot.org_id);
        let costs = self.units_with_costs(tenant, principal, units).await?;
        let data = data.into_iter().map(|lot| {
            let name = goods.name(lot.variant_id);
            (if costs.contains(&lot.org_id) { lot } else { without_cost(lot) }, name)
        });
        Ok(Page { data: data.collect(), pagination })
    }

    pub(crate) async fn list_entries(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &EntryFilter,
        page: &PageRequest,
    ) -> Result<Page<EntryView>, Error> {
        let allowed = principal.scope(&INVENTORY_READ, Entry::ORG_ID, nobody())?;
        let read = tenant.db().read_latest();
        let mut find = read.find::<Entry>().filter(allowed);
        if let Some(id) = filter.org_id {
            find = find.filter(Entry::ORG_ID.eq(id));
        }
        if let Some(id) = filter.warehouse_id {
            find = find.filter(Entry::WAREHOUSE_ID.eq(id));
        }
        if let Some(id) = filter.variant_id {
            find = find.filter(Entry::VARIANT_ID.eq(id));
        }
        if let Some(kind) = &filter.kind {
            find = find.filter(Entry::KIND.eq(kind.clone()));
        }
        if let Some(reference) = &filter.reference {
            find = find.filter(Entry::REFERENCE.eq(Some(reference.clone())));
        }
        if let Some(id) = filter.source_id {
            find = find.filter(Entry::SOURCE_ID.eq(id));
        }
        if let Some(from) = filter.from {
            find = find.filter(Entry::CREATED_AT.gte(from));
        }
        if let Some(to) = filter.to {
            find = find.filter(Entry::CREATED_AT.lt(to));
        }
        let Page { data, pagination } = find.page(Entry::ID, page).await?;
        Ok(Page { data: self.entry_views(tenant, principal, data).await?, pagination })
    }

    async fn entry_views(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entries: Vec<Entry>,
    ) -> Result<Vec<EntryView>, Error> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let read = tenant.db().read_latest();
        let find = read.find::<Lot>();
        let find = find.filter(Lot::ID.is_in(entries.iter().map(|entry| entry.lot_id)));
        let codes: HashMap<Uuid, String> =
            find.select((Lot::ID, Lot::CODE)).all().await?.into_iter().collect();
        let variants = entries.iter().map(|entry| entry.variant_id);
        let goods = Goods::load(self.catalog.as_ref(), tenant, variants).await?;
        // Dòng có đơn giá mà người đọc được xem giá: một câu cho cả trang. Không có quyền đó ở đâu cả thì không dòng nào.
        let costs = match principal.scope(&INVENTORY_COSTS_READ, Entry::ORG_ID, nobody()) {
            Ok(allowed) => {
                let priced = entries
                    .iter()
                    .filter(|entry| entry.unit_cost_minor.is_some() || entry.costed_delta != 0);
                let ids = Entry::ID.is_in(priced.map(|entry| entry.id));
                let find = read.find::<Entry>().filter(ids).filter(allowed);
                find.select((Entry::ID,)).all().await?.into_iter().map(|(id,)| id).collect()
            }
            Err(error) if scope::is_scope_error(&error) => HashSet::new(),
            Err(error) => return Err(error),
        };
        let views = entries.into_iter().map(|mut entry| {
            if !costs.contains(&entry.id) {
                entry.unit_cost_minor = None;
                entry.unit_cost_currency = None;
                (entry.costed_delta, entry.cost_delta_minor) = (0, 0);
                entry.cost_currency = None;
            }
            EntryView {
                lot_code: codes.get(&entry.lot_id).filter(|code| !code.is_empty()).cloned(),
                goods: goods.name(entry.variant_id),
                entry,
            }
        });
        Ok(views.collect())
    }
}
