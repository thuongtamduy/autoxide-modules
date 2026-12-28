//! Việc của module trong chính transaction chép dòng của core. Mỗi module góp được một [`RelocationCheck`]: phần gộp ở `merging.rs`, phần tách ở
//! `splitting.rs`.

use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::tenancy::{
    Narrowed, RelocationCheck, RelocationContext, RelocationKind,
};

use super::{merging, splitting};

pub(crate) struct WhileCopying;

#[autoxide_kernel::async_trait]
impl RelocationCheck for WhileCopying {
    // Chỉ quyết việc hỏi `refusals`, `narrow`; hai hàm `complete_…` được gọi dù câu trả lời ở đây là gì.
    fn applies(&self, kind: RelocationKind) -> bool {
        kind == RelocationKind::Merge
    }

    async fn refusals(&self, _context: &RelocationContext) -> Result<Vec<Error>, Error> {
        Ok(Vec::new())
    }

    async fn narrow(&self, context: &RelocationContext) -> Result<Narrowed, Error> {
        merging::warnings(context).await
    }

    async fn complete_merge(
        &self,
        context: &RelocationContext,
        receiving: &TenantTx,
    ) -> Result<(), Error> {
        merging::keep_conditions(context, receiving).await?;
        merging::keep_orders(context, receiving).await
    }

    async fn complete_split(
        &self,
        context: &RelocationContext,
        created: &TenantTx,
    ) -> Result<(), Error> {
        splitting::bring_orders_above(context, created).await
    }
}
