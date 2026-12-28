//! Ô tìm kiếm chung của core (`GET /api/v1/kernel/find`): kho theo mã, tên; lô theo mã lô; nhà cung cấp
//! theo mã, tên; đơn mua và phiếu chuyển theo số chứng từ; chiếc hàng theo đúng số sê-ri. Đúng những dòng danh sách của module cho người đó xem.
//!
//! Dòng tồn không khai: thứ người ta gõ là tên hàng hay SKU, và `catalog` đã trả hàng đó.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::{Col, Cond, Queries as _, TenantRead};
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::search::TextSearch;
use autoxide_kernel::tenancy::CallerScope;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::{
    Lot, Purchase, Serial, Stock, Supplier, Transfer, Warehouse, level, purchase_status,
};
use crate::permissions::INVENTORY_READ;
use crate::sellable::today;
use crate::serials::serial_code;

const WAREHOUSES: TextSearch<Warehouse> = TextSearch::new(Warehouse::SEARCH_TEXT, Warehouse::ID);
const LOTS: TextSearch<Lot> = TextSearch::new(Lot::SEARCH_TEXT, Lot::ID);
const SUPPLIERS: TextSearch<Supplier> = TextSearch::new(Supplier::SEARCH_TEXT, Supplier::ID);

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    context.contribute::<dyn FinderSource>(Arc::new(Warehouses))?;
    context.contribute::<dyn FinderSource>(Arc::new(Lots))?;
    context.contribute::<dyn FinderSource>(Arc::new(Suppliers))?;
    context.contribute::<dyn FinderSource>(Arc::new(Purchases))?;
    context.contribute::<dyn FinderSource>(Arc::new(Transfers))?;
    context.contribute::<dyn FinderSource>(Arc::new(Serials))?;
    context.contribute::<dyn FigureSource>(Arc::new(RunningLow))?;
    context.contribute::<dyn FigureSource>(Arc::new(OutOfStock))?;
    context.contribute::<dyn FigureSource>(Arc::new(OddTransfers))?;
    context.contribute::<dyn FigureSource>(Arc::new(LatePurchases))
}

/// Mã của các kho `ids`.
async fn codes(
    read: &TenantRead<'_>,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, String>, Error> {
    let find = read.find::<Warehouse>().filter(Warehouse::ID.is_in(ids));
    Ok(find.select((Warehouse::ID, Warehouse::CODE)).all().await?.into_iter().collect())
}

struct Warehouses;

#[autoxide_kernel::async_trait]
impl FinderSource for Warehouses {
    fn kind(&self) -> &'static str {
        "inventory.warehouse"
    }

    fn permission(&self) -> Permission {
        INVENTORY_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        if query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let no_owner: Option<Col<Warehouse, Uuid>> = None;
        let read = scope.tenant().db().read();
        let find = read.find::<Warehouse>().filter(scope.filter(Warehouse::ORG_ID, no_owner)?);
        let page = PageRequest::first(u32::from(query.limit), Order::Desc);
        let rows = WAREHOUSES.page(find, Some(&query.text), &page).await?.data;
        let found = rows.into_iter().map(|row| {
            Found::new(row.id, row.name).subtitle(row.code).screen("inventory.warehouses")
        });
        Ok(found.collect())
    }
}

struct Lots;

#[autoxide_kernel::async_trait]
impl FinderSource for Lots {
    fn kind(&self) -> &'static str {
        "inventory.lot"
    }

    fn permission(&self) -> Permission {
        INVENTORY_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        if query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let no_owner: Option<Col<Lot, Uuid>> = None;
        let read = scope.tenant().db().read();
        let find = read.find::<Lot>().filter(scope.filter(Lot::ORG_ID, no_owner)?);
        let page = PageRequest::first(u32::from(query.limit), Order::Desc);
        let rows = LOTS.page(find, Some(&query.text), &page).await?.data;
        let houses = rows.iter().map(|row| row.warehouse_id);
        let codes = codes(&read, houses).await?;
        let found = rows.into_iter().map(|row| {
            let house = codes.get(&row.warehouse_id).cloned().unwrap_or_default();
            let more = match row.expires_on {
                Some(day) => format!("{house} · {day}"),
                None => house,
            };
            Found::new(row.id, row.code).subtitle(more).screen("inventory.lots")
        });
        Ok(found.collect())
    }
}

struct Suppliers;

#[autoxide_kernel::async_trait]
impl FinderSource for Suppliers {
    fn kind(&self) -> &'static str {
        "inventory.supplier"
    }

    fn permission(&self) -> Permission {
        INVENTORY_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        if query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let no_owner: Option<Col<Supplier, Uuid>> = None;
        let read = scope.tenant().db().read();
        let find = read.find::<Supplier>().filter(scope.filter(Supplier::ORG_ID, no_owner)?);
        let page = PageRequest::first(u32::from(query.limit), Order::Desc);
        let rows = SUPPLIERS.page(find, Some(&query.text), &page).await?.data;
        let found = rows.into_iter().map(|row| {
            Found::new(row.id, row.name).subtitle(row.code).screen("inventory.suppliers")
        });
        Ok(found.collect())
    }
}

/// Số chứng từ tìm đúng cả số: người ta chép nó từ giấy.
struct Purchases;

#[autoxide_kernel::async_trait]
impl FinderSource for Purchases {
    fn kind(&self) -> &'static str {
        "inventory.purchase"
    }

    fn permission(&self) -> Permission {
        INVENTORY_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let number = query.text.trim();
        if number.is_empty() {
            return Ok(Vec::new());
        }
        let no_owner: Option<Col<Purchase, Uuid>> = None;
        let read = scope.tenant().db().read();
        let find = read.find::<Purchase>().filter(scope.filter(Purchase::ORG_ID, no_owner)?);
        let find = find.filter(Purchase::REFERENCE.eq(Some(number.to_owned())));
        let rows = find.order_desc(Purchase::ID).limit(u64::from(query.limit)).all().await?;
        let houses = rows.iter().map(|row| row.warehouse_id);
        let codes = codes(&read, houses).await?;
        let found = rows.into_iter().map(|row| {
            let house = codes.get(&row.warehouse_id).cloned().unwrap_or_default();
            Found::new(row.id, row.reference.unwrap_or_default())
                .subtitle(house)
                .screen("inventory.purchases")
        });
        Ok(found.collect())
    }
}

struct Transfers;

#[autoxide_kernel::async_trait]
impl FinderSource for Transfers {
    fn kind(&self) -> &'static str {
        "inventory.transfer"
    }

    fn permission(&self) -> Permission {
        INVENTORY_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let number = query.text.trim();
        if number.is_empty() {
            return Ok(Vec::new());
        }
        let no_owner: Option<Col<Transfer, Uuid>> = None;
        let seen = Cond::any()
            .with(scope.filter(Transfer::ORG_ID, no_owner)?)
            .with(scope.filter(Transfer::TO_ORG_ID, no_owner)?);
        let read = scope.tenant().db().read();
        let find = read.find::<Transfer>().filter(seen);
        let find = find.filter(Transfer::REFERENCE.eq(Some(number.to_owned())));
        let rows = find.order_desc(Transfer::ID).limit(u64::from(query.limit)).all().await?;
        let houses = rows.iter().flat_map(|row| [row.from_warehouse_id, row.to_warehouse_id]);
        let codes = codes(&read, houses).await?;
        let found = rows.into_iter().map(|row| {
            let code = |id: &Uuid| codes.get(id).cloned().unwrap_or_default();
            let way = format!("{} → {}", code(&row.from_warehouse_id), code(&row.to_warehouse_id));
            Found::new(row.id, row.reference.unwrap_or_default())
                .subtitle(way)
                .screen("inventory.transfers")
        });
        Ok(found.collect())
    }
}

struct Serials;

#[autoxide_kernel::async_trait]
impl FinderSource for Serials {
    fn kind(&self) -> &'static str {
        "inventory.serial"
    }

    fn permission(&self) -> Permission {
        INVENTORY_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let code = serial_code(&query.text);
        if code.is_empty() {
            return Ok(Vec::new());
        }
        let no_owner: Option<Col<Serial, Uuid>> = None;
        let read = scope.tenant().db().read();
        let find = read.find::<Serial>().filter(scope.filter(Serial::ORG_ID, no_owner)?);
        let find = find.filter(Serial::CODE.eq(code)).order_desc(Serial::ID);
        let rows = find.limit(u64::from(query.limit)).all().await?;
        let codes = codes(&read, rows.iter().map(|row| row.warehouse_id)).await?;
        let found = rows.into_iter().map(|row| {
            let house = codes.get(&row.warehouse_id).cloned().unwrap_or_default();
            Found::new(row.id, row.code).subtitle(house).screen("inventory.serials")
        });
        Ok(found.collect())
    }
}

/// Số dòng tồn (hàng × kho) ở mức `level`, trong các kho đang bật. Bằng số dòng `GET /inventory/stock?level=…`, trừ kho đã tắt và dòng chưa có gì
/// ra vào: thứ kho đó chưa từng có thì không phải là "hết hàng".
async fn at_level(scope: &CallerScope<'_>, level: &str) -> Result<FigureValue, Error> {
    let no_owner: Option<Col<Stock, Uuid>> = None;
    let read = scope.tenant().db().read();
    let open = read.sub(Warehouse::ID).filter(Warehouse::ACTIVE.eq(true));
    let find = read.find::<Stock>().filter(scope.filter(Stock::ORG_ID, no_owner)?);
    let find = find.filter(Stock::LEVEL.eq(level.to_owned())).filter(Stock::SEQUENCE.gt(0));
    Ok(FigureValue::Count(find.filter(Stock::WAREHOUSE_ID.in_sub(open)).count().await?))
}

struct RunningLow;

#[autoxide_kernel::async_trait]
impl FigureSource for RunningLow {
    fn figure(&self) -> Figure {
        Figure::count("inventory.low_stock", "Goods running low", INVENTORY_READ.permission())
            .screen("inventory.stock")
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        at_level(scope, level::LOW).await
    }
}

struct OutOfStock;

#[autoxide_kernel::async_trait]
impl FigureSource for OutOfStock {
    fn figure(&self) -> Figure {
        Figure::count("inventory.out_of_stock", "Goods out of stock", INVENTORY_READ.permission())
            .screen("inventory.stock")
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        at_level(scope, level::OUT).await
    }
}

/// Phiếu chuyển tới nơi mà lệch số, chờ người của kho đi nói phần lệch đi đâu. Bằng số dòng `GET /inventory/transfers?direction=outgoing&discrepancy=true`.
struct OddTransfers;

#[autoxide_kernel::async_trait]
impl FigureSource for OddTransfers {
    fn figure(&self) -> Figure {
        Figure::count(
            "inventory.transfers_to_settle",
            "Transfers with a difference to settle",
            INVENTORY_READ.permission(),
        )
        .screen("inventory.transfers")
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let no_owner: Option<Col<Transfer, Uuid>> = None;
        let read = scope.tenant().db().read();
        let find = read.find::<Transfer>().filter(scope.filter(Transfer::ORG_ID, no_owner)?);
        Ok(FigureValue::Count(find.filter(Transfer::DISCREPANCY.eq(true)).count().await?))
    }
}

/// Đơn mua quá ngày hẹn mà chưa về đủ. Bằng số dòng `GET /inventory/purchases?expected_before=<hôm nay>`.
struct LatePurchases;

#[autoxide_kernel::async_trait]
impl FigureSource for LatePurchases {
    fn figure(&self) -> Figure {
        Figure::count(
            "inventory.purchases_late",
            "Purchases that are late",
            INVENTORY_READ.permission(),
        )
        .screen("inventory.purchases")
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let no_owner: Option<Col<Purchase, Uuid>> = None;
        let read = scope.tenant().db().read();
        let find = read.find::<Purchase>().filter(scope.filter(Purchase::ORG_ID, no_owner)?);
        let find = find.filter(Purchase::STATUS.eq(purchase_status::OPEN.to_owned()));
        let late = Purchase::EXPECTED_ON.lt(Some(today(Timestamp::now())));
        Ok(FigureValue::Count(find.filter(late).count().await?))
    }
}
