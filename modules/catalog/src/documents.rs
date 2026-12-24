//! Giấy tờ của hàng hoá (số công bố, giấy chứng nhận) và của cơ sở kinh doanh (giấy phép), có hạn, kèm file riêng tư.
//!
//! - Chỉ giấy tờ một NGƯỜI đã xác nhận mới tính là có. Agent nhập được bản nháp, không xác nhận, không sửa được tờ đã xác nhận.
//! - Tờ đã xác nhận không xoá được, chỉ thôi dùng: phải giữ để đối chiếu (NĐ 37/2026/NĐ-CP Điều 41 khoản 6 điểm c: 5 năm).
//! - Người mua chỉ thấy loại, số, nơi cấp, ngày của loại giấy mà quy tắc buộc công khai (`rules::shown`). File và ghi chú không bao giờ
//!   ra khỏi các endpoint quản trị ở đây, và cần quyền riêng `catalog.documents.read`.

pub(crate) mod entity;
mod events;
pub(crate) mod files;
mod http;
mod service;
#[cfg(test)]
mod tests;
mod tools;

pub(crate) use service::{erase_products, not_found};

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use autoxide_kernel::db::{AcceptedBy, Queries, RecordInfo, Tenant};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, StartContext};
use uuid::Uuid;

use crate::Core;
use crate::rules::applied::{Chains, Conditions, Subject};
use crate::rules::pack::Require;
use entity::{Document, DocumentProduct};

/// Khai thêm vào manifest: record, event.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest
        .records([RecordInfo::of::<Document>(), RecordInfo::of::<DocumentProduct>()])
        .events(events::all())
}

/// Đăng ký route, tool MCP.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    let (outbox, jobs) = (context.kernel()?, context.kernel()?);
    let service = Arc::new(service::DocumentService::new(outbox, jobs, core.images.clone()));
    context.job(files::job(&core.images))?;
    context.tools(tools::all(&service))?;
    context.routes(http::routes(service))
}

/// Đọc giấy tờ của các sản phẩm `subjects` vào `conditions`: tờ gắn với sản phẩm, và tờ chung của nút nó hay nút trên. Không truy vấn khi
/// không quy tắc nào đòi giấy tờ.
pub(crate) async fn attach<D: Queries + Sync>(
    db: &D,
    chains: &Chains,
    subjects: &[Subject<'_>],
    conditions: &mut HashMap<Uuid, Conditions>,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let kinds_of = |conditions: &Conditions| -> BTreeSet<String> {
        let kinds = conditions.duties.iter().filter_map(|duty| match &duty.require {
            Require::Document { kind, .. } => Some(kind.clone()),
            _ => None,
        });
        kinds.collect()
    };
    let wanted: HashMap<Uuid, BTreeSet<String>> = conditions
        .iter()
        .map(|(id, one)| (*id, kinds_of(one)))
        .filter(|(_, kinds)| !kinds.is_empty())
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    let kinds: BTreeSet<String> = wanted.values().flatten().cloned().collect();
    let links = db.find::<DocumentProduct>();
    let links = links.filter(DocumentProduct::PRODUCT_ID.is_in(wanted.keys().copied()));
    let links = links.all().await?;
    let of_products = db.find::<Document>().filter(Document::KIND.is_in(kinds.clone()));
    let linked: BTreeSet<Uuid> = links.iter().map(|link| link.document_id).collect();
    let mut found = of_products.filter(Document::ID.is_in(linked)).all().await?;
    let units: BTreeSet<Uuid> = chains.values().flatten().copied().collect();
    let of_units = db.find::<Document>().filter(Document::KIND.is_in(kinds));
    let of_units = of_units.filter(Document::WHOLE_UNIT.eq(true));
    found.extend(of_units.filter(Document::ORG_ID.is_in(units)).all().await?);
    found.sort_by_key(|one| one.id);
    found.dedup_by_key(|one| one.id);
    for subject in subjects {
        let (Some(kinds), Some(conditions)) =
            (wanted.get(&subject.id), conditions.get_mut(&subject.id))
        else {
            continue;
        };
        let chain = chains.get(&subject.org).map(Vec::as_slice).unwrap_or_default();
        let mine = found.iter().filter(|one| {
            let linked = || {
                links.iter().any(|link| link.document_id == one.id && link.product_id == subject.id)
            };
            // Cả tờ gắn riêng cũng phải của nút mình hay nút trên: giấy của nhánh khác không dùng cho hàng này.
            kinds.contains(&one.kind) && chain.contains(&one.org_id) && (one.whole_unit || linked())
        });
        conditions.documents = mine.cloned().collect();
    }
    Ok(())
}
