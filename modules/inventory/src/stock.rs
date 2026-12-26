//! Đọc số tồn, lô, sổ kho; đặt ngưỡng sắp hết và cho đặt trước của một biến thể ở một kho.

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _, TenantLatest, sum};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use modules_common::scope;
use uuid::Uuid;

use crate::availability::expired_of;
use crate::book::{Book, Missing, TOTAL_MAX, Who, today};
use crate::entity::{Entry, Lot, Stock, TransferLine};
use crate::errors::refuse;
use crate::events::{StockSettingsChanged, StockSettingsSnapshot};
use crate::goods::{Goods, GoodsName};
use crate::permissions::{INVENTORY_COSTS_READ, INVENTORY_MANAGE, INVENTORY_READ};
use crate::service::{InventoryService, house_for, next_version, unchanged};

/// Một dòng tồn kèm những số tính lúc đọc.
#[derive(Debug, Clone)]
pub(crate) struct StockView {
    pub stock: Stock,
    /// Nằm ở lô đã hết hạn.
    pub expired: i64,
    /// Đang trên đường tới kho này.
    pub incoming: i64,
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
    pub warehouse_id: Option<Uuid>,
    pub variant_id: Option<Uuid>,
    pub kind: Option<String>,
    pub reference: Option<String>,
    pub source_id: Option<Uuid>,
}

/// Dòng sổ kèm mã lô, tên hàng; đơn giá đã bỏ khi người đọc không được xem.
#[derive(Debug, Clone)]
pub(crate) struct EntryView {
    pub entry: Entry,
    pub lot_code: Option<String>,
    pub goods: Option<GoodsName>,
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
    let what =
        (TransferLine::TO_WAREHOUSE_ID, TransferLine::VARIANT_ID, sum(TransferLine::QUANTITY));
    let rows = find.select(what).group_by(TransferLine::TO_WAREHOUSE_ID);
    let rows = rows.group_by(TransferLine::VARIANT_ID).all().await?;
    Ok(rows.into_iter().map(|(house, variant, total)| ((house, variant), total)).collect())
}

impl InventoryService {
    async fn views(
        &self,
        tenant: &TenantContext,
        stocks: Vec<Stock>,
    ) -> Result<Vec<StockView>, Error> {
        if stocks.is_empty() {
            return Ok(Vec::new());
        }
        let read = tenant.db().read_latest();
        let ids = stocks.iter().map(|stock| stock.id);
        let expired = expired_of(&read, ids, today(Timestamp::now())).await?;
        let incoming = incoming_of(&read, &stocks).await?;
        let variants = stocks.iter().map(|stock| stock.variant_id);
        let goods = Goods::load(self.catalog.as_ref(), tenant, variants).await?;
        let views = stocks.into_iter().map(|stock| StockView {
            expired: expired.get(&stock.id).copied().unwrap_or(0),
            incoming: incoming.get(&(stock.warehouse_id, stock.variant_id)).copied().unwrap_or(0),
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
        let Page { data, pagination } = find.page(Stock::ID, page).await?;
        Ok(Page { data: self.views(tenant, data).await?, pagination })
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
        let mut views = self.views(tenant, vec![row]).await?;
        views.pop().ok_or_else(|| Error::internal("a stock row lost its answer"))
    }

    /// Đặt ngưỡng sắp hết và cho đặt trước. Biến thể chưa từng có ở kho thì lập dòng tồn (số 0), để kho mới khai sẵn được.
    pub(crate) async fn set_stock_settings(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        (warehouse_id, variant_id): (Uuid, Uuid),
        low_threshold: Option<i64>,
        allow_backorder: Option<bool>,
        expected: Option<Timestamp>,
    ) -> Result<StockView, Error> {
        let mut problems = Vec::new();
        if low_threshold.is_some_and(|threshold| !(0..=TOTAL_MAX).contains(&threshold)) {
            problems.push(
                FieldError::new("low_threshold", "range", "must be between 0 and {max}")
                    .with_param("max", TOTAL_MAX),
            );
        }
        refuse(problems)?;
        let goods = self.goods(tenant, [variant_id]).await?;
        let org = self.unit_of_house(tenant, principal, &INVENTORY_MANAGE, warehouse_id).await?;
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
            let after = Stock {
                low_threshold,
                allow_backorder,
                settings_at: next_version(before.settings_at),
                ..before.clone()
            };
            let update = transaction
                .update::<Stock>()
                .set(Stock::LOW_THRESHOLD, low_threshold)
                .set(Stock::ALLOW_BACKORDER, allow_backorder)
                .set(Stock::SETTINGS_AT, after.settings_at);
            update.filter(Stock::ID.eq(before.id)).exec().await?;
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
        let data = data.into_iter().map(|lot| {
            let name = goods.name(lot.variant_id);
            (lot, name)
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
                let priced = entries.iter().filter(|entry| entry.unit_cost_minor.is_some());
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
