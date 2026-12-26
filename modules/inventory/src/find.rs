//! Ô tìm kiếm chung của core (`GET /api/v1/kernel/find`): kho theo mã, tên; lô theo mã lô. Đúng những dòng danh sách của module cho người đó xem.
//!
//! Dòng tồn không khai: thứ người ta gõ là tên hàng hay SKU, và `catalog` đã trả hàng đó.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::search::TextSearch;
use autoxide_kernel::tenancy::CallerScope;
use uuid::Uuid;

use crate::entity::{Lot, Stock, Warehouse, level};
use crate::permissions::INVENTORY_READ;

const WAREHOUSES: TextSearch<Warehouse> = TextSearch::new(Warehouse::SEARCH_TEXT, Warehouse::ID);
const LOTS: TextSearch<Lot> = TextSearch::new(Lot::SEARCH_TEXT, Lot::ID);

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    context.contribute::<dyn FinderSource>(Arc::new(Warehouses))?;
    context.contribute::<dyn FinderSource>(Arc::new(Lots))?;
    context.contribute::<dyn FigureSource>(Arc::new(RunningLow))?;
    context.contribute::<dyn FigureSource>(Arc::new(OutOfStock))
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
        let find = read.find::<Warehouse>().filter(Warehouse::ID.is_in(houses));
        let codes = find.select((Warehouse::ID, Warehouse::CODE)).all().await?;
        let codes: HashMap<Uuid, String> = codes.into_iter().collect();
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
