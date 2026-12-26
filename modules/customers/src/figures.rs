//! Số liệu của module trên trang tổng quan (`GET /api/v1/kernel/figures`): hồ sơ nghi trùng chờ người xem, khách mới trong 7 ngày. Mỗi số một câu đếm trên
//! index, đúng những dòng danh sách cho cùng người gọi xem. Đếm không đưa ra dữ liệu của ai nên không ghi nhật ký đọc.

use std::sync::Arc;

use autoxide_kernel::db::{Col, Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::CallerScope;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::entity::Customer;
use crate::permissions::CUSTOMERS_READ;

const SCREEN: &str = "customers.customers";
const WEEK: Duration = Duration::from_hours(7 * 24);

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    context.contribute::<dyn FigureSource>(Arc::new(Duplicates))?;
    context.contribute::<dyn FigureSource>(Arc::new(NewCustomers))
}

async fn count(scope: &CallerScope<'_>, which: Cond<Customer>) -> Result<FigureValue, Error> {
    let no_owner: Option<Col<Customer, Uuid>> = None;
    let read = scope.tenant().db().read();
    let seen = read.find::<Customer>().filter(scope.filter(Customer::ORG_ID, no_owner)?);
    Ok(FigureValue::Count(seen.filter(which).count().await?))
}

struct Duplicates;

#[autoxide_kernel::async_trait]
impl FigureSource for Duplicates {
    fn figure(&self) -> Figure {
        Figure::count(
            "customers.duplicates",
            "Customers that may be recorded twice",
            CUSTOMERS_READ.permission(),
        )
        .screen(SCREEN)
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        count(scope, Customer::DUPLICATE_SINCE.is_not_null()).await
    }
}

struct NewCustomers;

#[autoxide_kernel::async_trait]
impl FigureSource for NewCustomers {
    fn figure(&self) -> Figure {
        Figure::count(
            "customers.new",
            "New customers in the last 7 days",
            CUSTOMERS_READ.permission(),
        )
        .screen(SCREEN)
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        count(scope, Customer::CREATED_AT.gte(Timestamp::now() - WEEK)).await
    }
}
