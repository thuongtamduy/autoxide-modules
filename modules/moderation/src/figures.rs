//! Số liệu của module trên trang tổng quan (`GET /api/v1/kernel/figures`): số mục đang chờ xem lại.
//!
//! Bằng đúng `pagination.total` của `GET /moderation/items?count=true` cho cùng người gọi: chỉ loại bản ghi người đó đọc được, ở nút của nó, trong các
//! nút đang hỏi. Như số đó, một mục mà bản ghi vừa bị xoá hay đổi nút vẫn được đếm cho tới khi event của nó được xử lý.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::tenancy::CallerScope;

use crate::entity::Item;
use crate::items::{Filter, listed};
use crate::permissions::MODERATION_READ;
use crate::registry::Registry;

pub(crate) struct OpenItems(pub(crate) Arc<Registry>);

#[autoxide_kernel::async_trait]
impl FigureSource for OpenItems {
    fn figure(&self) -> Figure {
        Figure::count(
            "moderation.open_items",
            "Items that need a second look",
            MODERATION_READ.permission(),
        )
        .screen("moderation.items")
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let waiting =
            listed(&self.0, scope.tenant(), scope.principal(), &Filter::default()).await?;
        let read = scope.tenant().db().read();
        let find = read.find::<Item>().filter(waiting).filter(scope.within(Item::ORG_ID));
        Ok(FigureValue::Count(find.count().await?))
    }
}
