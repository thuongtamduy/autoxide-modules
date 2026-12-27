//! Địa chỉ và SEO: chuyển hướng địa chỉ cũ (`seo/former.rs`), tiền tố từng dùng (`seo/prefixes.rs`), `resolve`, thẻ SEO, chữ mô tả
//! ảnh, ảnh danh mục, logo thương hiệu, sitemap. Quy ước địa chỉ ở `addresses.rs`. Sửa sản phẩm vẫn đi qua `ProductService::edit`.

mod addresses_http;
pub(crate) mod edit;
pub(crate) mod former;
mod http;
pub(crate) mod meta;
pub(crate) mod prefixes;
mod public_http;
mod resolve;
pub(crate) mod service;
mod setting_guard;
mod sitemap;
#[cfg(test)]
mod tests;
mod tools;

use std::sync::Arc;

use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::tenancy::SettingGuard;

use crate::Core;
use crate::addresses;
use crate::public::PublicService;

/// Hàng ngừng bán: giữ trang, ghi "ngừng bán" (`sale_status`), bỏ khỏi danh sách, tìm kiếm và sitemap. `false`: trang cũng 404 như
/// chưa bán. ĐÂY là chỗ duy nhất quyết (`docs/DECISIONS.md`, mục `catalog`, "Địa chỉ và ảnh").
pub(crate) const KEEP_STOPPED_PAGES: bool = true;

/// Khai thêm vào manifest: record, event, permission, cài đặt theo khách, lịch job.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest
        .records([RecordInfo::of::<former::Redirect>(), RecordInfo::of::<prefixes::UsedPrefix>()])
        .tenant_settings(addresses::tenant_settings())
}

/// Đăng ký route, tool MCP, job, event nghe.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    let history = Arc::new(prefixes::PrefixHistory {
        shops: core.shops.clone(),
        content: core.content.clone(),
    });
    core.content.keep_addresses(Arc::new(prefixes::Kept {
        shops: core.shops.clone(),
        content: Arc::downgrade(&core.content),
    }));
    context.contribute::<dyn SettingGuard>(Arc::new(setting_guard::Guard {
        server: core.shops.server().clone(),
        content: Arc::downgrade(&core.content),
    }))?;
    for event in prefixes::WATCHED {
        // Cả khi gói của khách đang chỉ đọc: event bị bỏ qua thì không giao lại, địa chỉ cũ mất chuyển hướng.
        context.subscribe(Subscription::new(event, history.clone()).allowed_while_read_only())?;
    }
    let service = Arc::new(service::SeoService {
        products: core.products.clone(),
        categories: core.categories.clone(),
        brands: core.brands.clone(),
        shops: core.shops.clone(),
        content: core.content.clone(),
        images: core.images.clone(),
    });
    for event in service::WATCHED {
        context.subscribe(Subscription::new(event, service.clone()))?;
    }
    context.tools(tools::all(&service, &history))?;
    context.tools(tools::images(&service))?;
    context.routes(http::routes(service))?;
    context.routes(addresses_http::routes(history))?;
    let (shops, content) = (core.shops.clone(), core.content.clone());
    let public = PublicService::new(shops, content, core.images.clone());
    context.routes(public_http::routes(Arc::new(public)))
}
