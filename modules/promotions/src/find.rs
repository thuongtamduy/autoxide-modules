//! Ô tìm kiếm chung của core: chương trình theo tên. Số liệu tổng quan: bảy ngày qua có mấy đơn dùng khuyến mại, đã giảm bao nhiêu, doanh thu của các đơn đó.
//!
//! Mã giảm giá KHÔNG có ở ô tìm kiếm chung: chữ gõ vào đó đi trong địa chỉ request, nên một mã chưa dùng sẽ nằm trong nhật ký truy cập. Tra mã ở `POST /promotions/codes/search`.

use std::sync::Arc;

use autoxide_kernel::access::Permission;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Col, Cond, Queries as _, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::CallerScope;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::entity::{Program, UsedOrder, use_status};
use crate::permissions::PROMOTIONS_READ;
use crate::programs::service::SEARCH;

const WEEK: Duration = Duration::from_days(7);
const SCREEN: &str = "promotions.programs";

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    context.contribute::<dyn FinderSource>(Arc::new(Programs))?;
    context.contribute::<dyn FigureSource>(Arc::new(OrdersWithPromotions))?;
    context.contribute::<dyn FigureSource>(Arc::new(GivenAway))?;
    context.contribute::<dyn FigureSource>(Arc::new(Revenue))
}

struct Programs;

#[autoxide_kernel::async_trait]
impl FinderSource for Programs {
    fn kind(&self) -> &'static str {
        "promotions.program"
    }

    fn permission(&self) -> Permission {
        PROMOTIONS_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        if query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let no_owner: Option<Col<Program, Uuid>> = None;
        let read = scope.tenant().db().read();
        let find = read.find::<Program>().filter(scope.filter(Program::ORG_ID, no_owner)?);
        let page = PageRequest::first(u32::from(query.limit), Order::Desc);
        let rows = SEARCH.page(find, Some(&query.text), &page).await?.data;
        let found = rows
            .into_iter()
            .map(|row| Found::new(row.id, row.name).subtitle(row.title).screen(SCREEN));
        Ok(found.collect())
    }
}

/// Đơn bảy ngày qua còn giữ khuyến mại, bán ở các nút người đó xem được. Tính theo nút BÁN: cửa hàng thấy phần của mình, dù chương trình của nút trên.
fn recent(scope: &CallerScope<'_>) -> Result<Cond<UsedOrder>, Error> {
    let no_owner: Option<Col<UsedOrder, Uuid>> = None;
    Ok(Cond::all()
        .with(scope.filter(UsedOrder::ORG_ID, no_owner)?)
        .with(UsedOrder::TAKEN_AT.gte(Some(Timestamp::now() - WEEK)))
        .with(UsedOrder::STATUS.ne(use_status::RELEASED.to_owned())))
}

/// Tổng cột `amount` theo từng tiền tệ.
async fn total(scope: &CallerScope<'_>, amount: Col<UsedOrder, i64>) -> Result<FigureValue, Error> {
    let read = scope.tenant().db().read();
    let rows = read.find::<UsedOrder>().filter(recent(scope)?);
    let rows = rows.select((UsedOrder::CURRENCY, sum::<UsedOrder>(amount)));
    let rows = rows.group_by(UsedOrder::CURRENCY).all().await?;
    let totals = rows
        .into_iter()
        .map(|(code, total)| Ok((Currency::parse(&code).map_err(Error::internal)?, total)));
    Ok(FigureValue::Money(totals.collect::<Result<_, Error>>()?))
}

struct OrdersWithPromotions;

#[autoxide_kernel::async_trait]
impl FigureSource for OrdersWithPromotions {
    fn figure(&self) -> Figure {
        Figure::count(
            "promotions.orders_7_days",
            "Orders with a promotion, last 7 days",
            PROMOTIONS_READ.permission(),
        )
        .screen(SCREEN)
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let read = scope.tenant().db().read();
        let find = read.find::<UsedOrder>().filter(recent(scope)?);
        Ok(FigureValue::Count(find.count().await?))
    }
}

struct GivenAway;

#[autoxide_kernel::async_trait]
impl FigureSource for GivenAway {
    fn figure(&self) -> Figure {
        Figure::money(
            "promotions.discounts_7_days",
            "Taken off by promotions, last 7 days",
            PROMOTIONS_READ.permission(),
        )
        .screen(SCREEN)
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        total(scope, UsedOrder::DISCOUNT_MINOR).await
    }
}

struct Revenue;

#[autoxide_kernel::async_trait]
impl FigureSource for Revenue {
    fn figure(&self) -> Figure {
        Figure::money(
            "promotions.revenue_7_days",
            "Total of orders with a promotion, last 7 days",
            PROMOTIONS_READ.permission(),
        )
        .screen(SCREEN)
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        total(scope, UsedOrder::TOTAL_MINOR).await
    }
}
