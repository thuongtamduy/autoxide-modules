//! Bộ sưu tập: một trang gồm sản phẩm chọn tay có thứ tự, hay sản phẩm đạt các điều kiện (danh mục kể cả con, thương hiệu, giá, hàng
//! mới), hiện trong một khung giờ.
//!
//! - Bộ sưu tập là một khối, một phiên bản: chữ, điều kiện, sản phẩm chọn tay. Không có bản nháp: chuẩn bị trước thì `visible = false`
//!   hay hẹn giờ hiện.
//! - Khung giờ TÍNH lúc hỏi, không nhờ job; CDN không giữ câu trả lời quá lúc nó đổi.
//! - Điều kiện cũng tính lúc hỏi (`rules.rs`), nên hàng mới mở bán hay vừa đổi giá vào, ra ngay. Điều kiện giá là giá NGƯỜI MUA TRẢ tại
//!   website đó (`price_spans.rs`), không phải giá niêm yết.
//! - Website chỉ thấy bộ của nút mình và nút trên, và trong đó chỉ hàng website đang bán.

pub(crate) mod entity;
mod events;
mod http;
mod public;
pub(crate) mod public_http;
mod rules;
mod service;
#[cfg(test)]
mod tests;
mod tools;

use std::sync::Arc;

use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Event as _;
use autoxide_kernel::module::{Manifest, StartContext};

pub(crate) use entity::{Collection, CollectionText};
pub(crate) use public::{PublicCollection, live, live_among, named, shown};
pub(crate) use service::{CollectionFull, erase_products, texts_of};

use crate::Core;
use crate::public::PublicService;

/// Event mà sổ tiền tố địa chỉ phải nghe: một trang mới có thể vừa hiện ra.
pub(crate) const SHOWN: [&str; 2] =
    [events::CollectionCreated::NAME, events::CollectionUpdated::NAME];

/// Khai thêm vào manifest: record, event.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest
        .records([
            RecordInfo::of::<Collection>(),
            RecordInfo::of::<CollectionText>(),
            RecordInfo::of::<entity::CollectionProduct>(),
        ])
        .events(events::all())
}

/// Đăng ký route, tool MCP.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    let service = Arc::new(service::CollectionService::new(context.kernel()?, core.shops.clone()));
    context.tools(tools::all(&service))?;
    context.routes(http::routes(service))?;
    let public = PublicService::new(core.shops.clone(), core.content.clone(), core.images.clone());
    context.routes(public_http::routes(Arc::new(public)))
}
