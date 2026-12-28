//! Lúc TÁCH, danh mục của các nút trên được chép sang nút gốc của khách mới, kèm lệnh ẩn của nó. Lệnh đặt ở một nút GIỮA (dưới nút của danh mục, trên nhánh
//! tách đi) đang ẩn danh mục ở website của nhánh, mà khách mới không có nút đó và cũng không còn biết nó từng nằm trên mình. Chỉ lúc chép mới còn cây
//! của khách cũ để hỏi, nên đổi nơi áp dụng ngay tại đây, cùng transaction chép dòng: không lúc nào thứ bị ẩn vì lý do pháp lý hiện lại.

use std::collections::BTreeSet;

use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::OrgTree;
// Bản ổn định của core không cho module sửa dòng trong transaction chép: `docs/DECISIONS.md`, "Cách làm".
use autoxide_kernel::unstable::tenancy::RelocationContext;
use uuid::Uuid;

use crate::restrictions::entity::{Restriction, TargetKind};

/// Lệnh đặt ở một nút trên nhánh nay đặt ở nút gốc của khách mới, tức mọi website của nó. [`rehome`](super::rehome) sửa nốt cờ `whole` và ID. Lệnh đã gỡ
/// cũng đi theo: sổ của khách mới phải nói được trang của nó từng bị ẩn, như với lệnh "mọi website".
pub(super) async fn bring_orders_above(
    context: &RelocationContext,
    created: &TenantTx,
) -> Result<(), Error> {
    // Module đang tắt ở chương trình này thì database nhận có thể chưa có bảng của nó: khi đó không dòng nào sang.
    if !context.target_has_module("catalog").await? {
        return Ok(());
    }
    let source = context.source_latest();
    let branch = context.org();
    let above = OrgTree::ancestors_of(&source, context.source_tenant(), &[branch]).await?;
    let above: BTreeSet<Uuid> = above
        .into_iter()
        .map(|(_, unit)| unit.as_uuid())
        .filter(|unit| *unit != branch.as_uuid())
        .collect();
    if above.is_empty() {
        return Ok(());
    }
    // Chỉ danh mục được chép từ nút trên; sản phẩm đi trọn khối cùng nút của nó, mà lệnh của sản phẩm chỉ đặt ở nút đó hay dưới nữa.
    created
        .update::<Restriction>()
        .set(Restriction::ORG_ID, branch.as_uuid())
        .filter(Restriction::TARGET_KIND.eq(TargetKind::Category.as_str().to_owned()))
        .filter(Restriction::WHOLE.eq(false))
        .filter(Restriction::ORG_ID.is_in(above))
        .exec()
        .await?;
    Ok(())
}
