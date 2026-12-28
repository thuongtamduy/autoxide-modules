//! Ô tìm kiếm chung và số liệu tổng quan của core. Kiện tìm bằng mã vận đơn hay số đơn, gõ đủ: hai thứ người ta chép từ tin nhắn hay nhãn dán. Cách giao, vùng: vài chục dòng, có danh
//! sách riêng.

use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::db::{Col, Cond, Expr, Queries as _, count, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::{CallerScope, TenantContext};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::ParcelStatus as Status;
use crate::entity::{Cash, Parcel, Update};
use crate::parcels::{coded, unsettled};
use crate::permissions::SHIPPING_READ;
use crate::service::ShippingService;
use crate::updates::long_undecided;

const SCREEN: &str = "shipping.parcels";
const CASH_SCREEN: &str = "shipping.collections";
const UPDATES_SCREEN: &str = "shipping.updates";
const NO_OWNER: Option<Col<Parcel, Uuid>> = None;

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    context.contribute::<dyn FinderSource>(Arc::new(Parcels))?;
    for figure in [&TO_SEND, &FAILED, &BACK, &VEXED] {
        context.contribute::<dyn FigureSource>(Arc::new(Counted(figure)))?;
    }
    context.contribute::<dyn FigureSource>(Arc::new(OddCash))?;
    context.contribute::<dyn FigureSource>(Arc::new(Undecided))
}

struct Parcels;

#[autoxide_kernel::async_trait]
impl FinderSource for Parcels {
    fn kind(&self) -> &'static str {
        "shipping.parcel"
    }

    fn permission(&self) -> Permission {
        SHIPPING_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        if query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let read = scope.tenant().db().read();
        let find = read.find::<Parcel>().filter(scope.filter(Parcel::ORG_ID, NO_OWNER)?);
        let find = find.filter(coded(&query.text)).order_desc(Parcel::ID);
        let rows = find.limit(u64::from(query.limit)).all().await?;
        let found = rows.into_iter().map(|row| {
            let more = row.tracking_code.unwrap_or_default();
            Found::new(row.id, row.number).subtitle(more).screen(SCREEN)
        });
        Ok(found.collect())
    }
}

/// Một số đếm kiện.
struct Tally {
    figure: fn() -> Figure,
    which: fn() -> Cond<Parcel>,
}

fn at(status: Status) -> Cond<Parcel> {
    Parcel::STATUS.eq(status.as_str().to_owned())
}

static TO_SEND: Tally = Tally {
    figure: || Figure::count("shipping.to_send", "Parcels to send", SHIPPING_READ.permission()),
    which: || at(Status::Waiting),
};
static FAILED: Tally = Tally {
    figure: || {
        Figure::count("shipping.failed", "Deliveries that failed", SHIPPING_READ.permission())
    },
    which: || at(Status::Failed),
};
static BACK: Tally = Tally {
    figure: || {
        Figure::count("shipping.returned", "Parcels that came back", SHIPPING_READ.permission())
    },
    which: unsettled,
};
static VEXED: Tally = Tally {
    figure: || {
        Figure::count("shipping.problems", "Parcels with a problem", SHIPPING_READ.permission())
    },
    which: || Parcel::PROBLEM.is_not_null(),
};

struct Counted(&'static Tally);

#[autoxide_kernel::async_trait]
impl FigureSource for Counted {
    fn figure(&self) -> Figure {
        (self.0.figure)().screen(SCREEN)
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let read = scope.tenant().db().read();
        let find = read.find::<Parcel>().filter(scope.filter(Parcel::ORG_ID, NO_OWNER)?);
        Ok(FigureValue::Count(find.filter((self.0.which)()).count().await?))
    }
}

/// Khoản thu hộ lệch, chờ người đối soát: hãng báo hai số khác nhau, số khác số phải thu, hay đơn từ chối.
struct OddCash;

#[autoxide_kernel::async_trait]
impl FigureSource for OddCash {
    fn figure(&self) -> Figure {
        let read = SHIPPING_READ.permission();
        Figure::count("shipping.cash_odd", "Collected cash that does not match", read)
            .screen(CASH_SCREEN)
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let read = scope.tenant().db().read();
        let no_owner: Option<Col<Cash, Uuid>> = None;
        let find = read.find::<Cash>().filter(scope.filter(Cash::ORG_ID, no_owner)?);
        Ok(FigureValue::Count(find.filter(Cash::ODD.eq(true)).count().await?))
    }
}

/// Tin của hãng chưa biết của kiện nào (có tiền, nếu là mã không ai có), đã chờ quá một ngày.
struct Undecided;

#[autoxide_kernel::async_trait]
impl FigureSource for Undecided {
    fn figure(&self) -> Figure {
        let read = SHIPPING_READ.permission();
        Figure::count("shipping.updates_undecided", "Carrier updates waiting for you", read)
            .screen(UPDATES_SCREEN)
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let read = scope.tenant().db().read();
        let no_owner: Option<Col<Update, Uuid>> = None;
        let find = read.find::<Update>().filter(scope.filter(Update::ORG_ID, no_owner)?);
        Ok(FigureValue::Count(find.filter(long_undecided()).count().await?))
    }
}

/// Số liệu giao hàng của một khoảng thời gian.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Stats {
    /// (trạng thái, số kiện) của các kiện LẬP trong khoảng.
    pub by_status: Vec<(String, i64)>,
    /// Kiện tới nơi, và kiện về hay mất, trong số đó.
    pub delivered: i64,
    pub undelivered: i64,
    /// Số lần giao hụt cộng lại.
    pub failed_attempts: i64,
    /// Phút, từ lúc hàng đi tới lúc giao; `None`: chưa kiện nào.
    pub average_minutes: Option<i64>,
}

impl Stats {
    /// Phần vạn số kiện không tới tay người mua trong số kiện đã có kết cục. Số nguyên: 125 là 1,25%.
    pub(crate) fn undelivered_basis_points(&self) -> Option<i64> {
        let ended = self.delivered + self.undelivered;
        (ended > 0).then(|| (self.undelivered * 10_000 + ended / 2) / ended)
    }
}

impl ShippingService {
    pub(crate) async fn stats(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Stats, Error> {
        let range = || {
            let mut all = Cond::all();
            all = all.with(Parcel::CREATED_AT.gte(from)).with(Parcel::CREATED_AT.lt(to));
            if let Some(org) = org {
                all = all.with(Parcel::ORG_ID.eq(org));
            }
            all
        };
        let read = tenant.db().read();
        let find = read.find::<Parcel>();
        let find = find.filter(principal.scope(&SHIPPING_READ, Parcel::ORG_ID, NO_OWNER)?);
        let rows: Vec<(String, i64, i64)> = find
            .filter(range())
            .select((Parcel::STATUS, count::<Parcel>(), sum(Parcel::ATTEMPTS)))
            .group_by(Parcel::STATUS)
            .order_asc(Parcel::STATUS)
            .all()
            .await?;
        let find = read.find::<Parcel>();
        let find = find.filter(principal.scope(&SHIPPING_READ, Parcel::ORG_ID, NO_OWNER)?);
        let minutes: Expr<Parcel, i64> = Expr::coalesce(Parcel::DELIVERY_MINUTES, Expr::value(0));
        let sent: Vec<(i64, i64)> = find
            .filter(range())
            .filter(Parcel::DELIVERY_MINUTES.is_not_null())
            .select((count::<Parcel>(), sum(minutes)))
            .all()
            .await?;
        let of = |status: Status| {
            let row = rows.iter().find(|(name, ..)| name == status.as_str());
            row.map_or(0, |(_, count, _)| *count)
        };
        let (timed, total) = sent.first().copied().unwrap_or_default();
        Ok(Stats {
            delivered: of(Status::Delivered),
            undelivered: of(Status::Returned) + of(Status::Lost),
            failed_attempts: rows.iter().map(|(_, _, attempts)| attempts).sum(),
            average_minutes: (timed > 0).then(|| total / timed),
            by_status: rows.into_iter().map(|(status, count, _)| (status, count)).collect(),
        })
    }
}
