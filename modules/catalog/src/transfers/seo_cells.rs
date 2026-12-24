//! Bốn cột SEO (`meta_title`, `meta_description`, `canonical_url`, `noindex`) của một dòng sản phẩm hay danh mục. Ô trống
//! là giữ nguyên; canonical trỏ chính trang được lưu như REST lưu (đi theo slug).

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::imports::ImportRow;
use content::api::{Content, Website};
use uuid::Uuid;

use super::cells;
use super::product_line::cell;
use crate::addresses::{Address, Page};
use crate::config::Shops;
use crate::seo::former::Redirect;
use crate::seo::meta::{self, Seo};
use crate::seo::prefixes;

#[derive(Debug, Clone, Default)]
pub(super) struct SeoCells {
    meta_title: Option<String>,
    meta_description: Option<String>,
    canonical_url: Option<String>,
    noindex: Option<bool>,
    /// Địa chỉ các website, đọc trước transaction; chỉ khi dòng có `canonical_url`.
    websites: Vec<(Website, Address)>,
}

/// Thứ đọc địa chỉ website.
#[derive(Clone)]
pub(super) struct Sites {
    pub shops: Shops,
    pub content: Arc<dyn Content>,
}

impl Sites {
    pub(super) async fn read(
        &self,
        tenant: &TenantContext,
        row: &ImportRow,
        problems: &mut Vec<FieldError>,
    ) -> Result<SeoCells, Error> {
        let canonical_url = cell(row, "canonical_url");
        let mut websites = Vec::new();
        if canonical_url.is_some() {
            let found = prefixes::websites(&self.shops, self.content.as_ref(), tenant).await?;
            websites = found
                .into_iter()
                .map(|(site, settled)| {
                    let default_locale = site.addresses.default_locale.clone();
                    (site, Address { prefixes: settled.prefixes, default_locale })
                })
                .collect();
        }
        Ok(SeoCells {
            meta_title: cell(row, "meta_title"),
            meta_description: cell(row, "meta_description"),
            canonical_url,
            noindex: cells::yes_no("noindex", cell(row, "noindex").as_deref(), problems),
            websites,
        })
    }
}

impl SeoCells {
    /// SEO mới của trang đang có `shown` (canonical đã điền slug) và `stored` (dạng lưu); `None` khi không đổi gì.
    #[allow(clippy::too_many_arguments)] // Đủ chỗ để dựng canonical như REST: trang, ngôn ngữ, slug.
    pub(super) async fn changed(
        &self,
        transaction: &TenantTx,
        page: Page,
        id: Uuid,
        locale: &str,
        slug: &str,
        shown: Seo,
        stored: &str,
    ) -> Result<Option<Seo>, Error> {
        let mut wanted = shown.clone();
        if let Some(value) = &self.meta_title {
            wanted.meta_title.clone_from(value);
        }
        if let Some(value) = &self.meta_description {
            wanted.meta_description.clone_from(value);
        }
        if let Some(value) = &self.canonical_url {
            wanted.canonical_url.clone_from(value);
        }
        wanted.noindex = self.noindex.unwrap_or(wanted.noindex);
        if wanted == shown {
            return Ok(None);
        }
        let mut seo = meta::check(wanted)?;
        if seo.canonical_url == shown.canonical_url {
            stored.clone_into(&mut seo.canonical_url);
        } else if !seo.canonical_url.is_empty() {
            let former = transaction
                .find::<Redirect>()
                .filter(Redirect::TARGET_ID.eq(id))
                .filter(Redirect::LOCALE.eq(locale.to_owned()));
            let former = former.select((Redirect::SLUG,)).all().await?;
            let mut slugs = vec![slug.to_owned()];
            slugs.extend(former.into_iter().map(|(slug,)| slug));
            seo.canonical_url =
                meta::stored(&seo.canonical_url, &self.websites, page, locale, &slugs);
        }
        Ok(Some(seo))
    }
}
