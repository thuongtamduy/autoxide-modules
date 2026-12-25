//! Số liệu tổng quan của core (`GET /api/v1/kernel/figures`): số hàng đã bị ngừng bán, và sắp bị ngừng, vì thiếu điều kiện. Đếm đúng những dòng
//! `GET /sale-issues?state=…` trả cho cùng người gọi, bằng một câu trên index `catalog_sale_issue_state_idx`.

use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::tenancy::CallerScope;
use uuid::Uuid;

use super::entity::{STOPPED, SaleIssue, WARNED};
use crate::permissions::CATALOG_READ;

pub(super) struct Stopped;
pub(super) struct AtRisk;

async fn count(scope: &CallerScope<'_>, state: &str) -> Result<FigureValue, Error> {
    let allowed = scope.filter(SaleIssue::ORG_ID, None::<Col<SaleIssue, Uuid>>)?;
    let read = scope.tenant().db().read();
    let rows = read.find::<SaleIssue>().filter(allowed);
    let rows = rows.filter(SaleIssue::STATE.eq(state.to_owned()));
    Ok(FigureValue::Count(rows.count().await?))
}

// `#[async_trait]`: core gọi nguồn qua `dyn FigureSource`.
#[autoxide_kernel::async_trait]
impl FigureSource for Stopped {
    fn figure(&self) -> Figure {
        Figure::count(
            "catalog.sale_stopped",
            "Products taken off sale for missing requirements",
            CATALOG_READ.permission(),
        )
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        count(scope, STOPPED).await
    }
}

#[autoxide_kernel::async_trait]
impl FigureSource for AtRisk {
    fn figure(&self) -> Figure {
        Figure::count(
            "catalog.sale_at_risk",
            "Products about to be taken off sale",
            CATALOG_READ.permission(),
        )
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        count(scope, WARNED).await
    }
}
