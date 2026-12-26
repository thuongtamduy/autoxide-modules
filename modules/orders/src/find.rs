//! Ô tìm kiếm chung và số liệu tổng quan của core.
//!
//! Đơn tìm theo số đơn (gõ đủ), hay theo ĐÚNG một email hoặc số điện thoại gõ trọn: ô chung hỏi mọi module mỗi lần gõ, nên tìm theo tên thì gõ tên để tìm bài viết cũng thành
//! đọc dữ liệu của người mang tên đó. Mỗi lần ra kết quả ghi nhật ký đọc.

use std::sync::Arc;

use autoxide_kernel::access::Permission;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Col, Queries as _, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::CallerScope;
use autoxide_kernel::time::{Duration, Timestamp};
use modules_common::contact;
use uuid::Uuid;

use crate::entity::{Order, status};
use crate::law;
use crate::permissions::ORDERS_READ;
use crate::read::placed;
use crate::service::OrderService;

const SCREEN: &str = "orders.orders";

pub(crate) fn start(
    context: &mut StartContext<'_>,
    service: &Arc<OrderService>,
) -> Result<(), Error> {
    context.contribute::<dyn FinderSource>(Arc::new(Orders(service.clone())))?;
    context.contribute::<dyn FigureSource>(Arc::new(Waiting))?;
    context.contribute::<dyn FigureSource>(Arc::new(Sales::Today))?;
    context.contribute::<dyn FigureSource>(Arc::new(Sales::Week))
}

struct Orders(Arc<OrderService>);

#[autoxide_kernel::async_trait]
impl FinderSource for Orders {
    fn kind(&self) -> &'static str {
        "orders.order"
    }

    fn permission(&self) -> Permission {
        ORDERS_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let typed = query.text.trim();
        let same = if typed.contains('@') {
            match contact::normalized(typed) {
                Some(email) => Order::BUYER_EMAIL.eq(Some(email)),
                None => return Ok(Vec::new()),
            }
        } else if let Some(phone) = contact::normalized_phone(typed) {
            Order::BUYER_PHONE.eq(Some(phone))
        } else if typed.len() >= 6 {
            Order::NUMBER.eq(Some(typed.to_uppercase()))
        } else {
            return Ok(Vec::new());
        };
        let no_owner: Option<Col<Order, Uuid>> = None;
        let read = scope.tenant().db().read();
        let find = read.find::<Order>().filter(scope.filter(Order::ORG_ID, no_owner)?);
        let find = find.filter(placed()).filter(same).order_desc(Order::ID);
        let rows = find.limit(u64::from(query.limit)).all().await?;
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        self.0.note_read(scope.tenant(), scope.principal(), &ids).await?;
        let found = rows.into_iter().map(|row| {
            Found::new(row.id, row.number.unwrap_or_default())
                .subtitle(format!("{} · {}", row.buyer_name, row.status))
                .screen(SCREEN)
        });
        Ok(found.collect())
    }
}

/// Đơn chờ cửa hàng trả lời.
struct Waiting;

#[autoxide_kernel::async_trait]
impl FigureSource for Waiting {
    fn figure(&self) -> Figure {
        Figure::count("orders.waiting", "Orders waiting for an answer", ORDERS_READ.permission())
            .screen(SCREEN)
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let no_owner: Option<Col<Order, Uuid>> = None;
        let read = scope.tenant().db().read();
        let find = read.find::<Order>().filter(scope.filter(Order::ORG_ID, no_owner)?);
        let find = find.filter(Order::STATUS.eq(status::PENDING.to_owned()));
        Ok(FigureValue::Count(find.count().await?))
    }
}

/// Doanh số: tổng tiền các đơn đặt trong khoảng, đã gồm thuế, trừ đơn đã huỷ. Hàng trả lại không trừ: sổ sách thật là việc của `finance`.
enum Sales {
    Today,
    Week,
}

#[autoxide_kernel::async_trait]
impl FigureSource for Sales {
    fn figure(&self) -> Figure {
        let read = ORDERS_READ.permission();
        let figure = match self {
            Sales::Today => Figure::money("orders.sales_today", "Sales today", read),
            Sales::Week => Figure::money("orders.sales_week", "Sales in the last 7 days", read),
        };
        figure.screen(SCREEN)
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let today = law::today(Timestamp::now());
        let start = law::zone().and_then(|zone| today.start_of_day_in(&zone));
        // Từ đầu ngày ở Việt Nam: hôm nay, hay hôm nay và sáu ngày trước.
        let before = match self {
            Sales::Today => 0,
            Sales::Week => 6,
        };
        let from = start.unwrap_or_else(|| today.start_of_day_utc()) - Duration::from_days(before);
        let no_owner: Option<Col<Order, Uuid>> = None;
        let read = scope.tenant().db().read();
        let find = read.find::<Order>().filter(scope.filter(Order::ORG_ID, no_owner)?);
        let find = find
            .filter(Order::PLACED_AT.gte(Some(from)))
            .filter(Order::STATUS.ne(status::CANCELLED.to_owned()));
        let rows = find.select((Order::CURRENCY, sum(Order::TOTAL_MINOR)));
        let mut totals = Vec::new();
        for (currency, total) in rows.group_by(Order::CURRENCY).all().await? {
            totals.push((Currency::parse(&currency).map_err(Error::internal)?, total));
        }
        Ok(FigureValue::Money(totals))
    }
}
