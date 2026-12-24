//! Tra một địa chỉ của website (`GET /public/resolve`), cùng thứ tự với `content` (`public_resolve.rs`): trang ĐANG HIỆN dưới tiền tố
//! hiện tại (sản phẩm, danh mục, thương hiệu); rồi địa chỉ cũ (`former.rs`), 301 tới địa chỉ hiện tại; rồi, dưới một tiền tố website từng
//! dùng (`prefixes.rs`), 301. Trang đã bỏ hẳn: 410 `catalog.public_gone`; còn lại 404 `catalog.public_not_found`. Thứ đang bị ẩn vì lý do pháp
//! lý: 451 ở mọi địa chỉ nó đang có hay từng có.
//!
//! Địa chỉ cũ chỉ dẫn đi khi trang đích đang hiện trên CHÍNH website đang hỏi. Sản phẩm nháp, danh mục ẩn, hàng của nhánh khác báo như
//! không có gì ở đó.

use autoxide_kernel::db::{Queries as _, TenantRead};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::tenancy::{TenantContext, root_of};
use content::api::{SiteChoice, prefixes_clash};
use uuid::Uuid;

use super::former::{NO_LOCALE, Redirect};
use super::prefixes;
use crate::addresses::{self, Page, Place};
use crate::collections::{self, PublicCollection};
use crate::entity::{Brand, CategoryText, Product, ProductText};
use crate::public::{PublicCategory, PublicProduct, PublicService, View, path_to, restricted_at};
use crate::restrictions::public_restricted;

/// Số byte tối đa của địa chỉ được hỏi.
const PATH_MAX_BYTES: usize = 2048;

/// Kết quả tra một địa chỉ (404 / 410 là lỗi).
pub(crate) enum Resolved {
    Product(Box<PublicProduct>),
    /// Từ danh mục gốc xuống danh mục của trang.
    Category(Vec<PublicCategory>),
    Brand(Brand),
    Collection(Box<PublicCollection>),
    /// 301 tới địa chỉ hiện tại.
    Moved(Place),
}

struct Lookup<'a> {
    read: &'a TenantRead<'a>,
    view: &'a View,
}

impl PublicService {
    /// Tra `path` ở website `site`. Có `locale` thì `path` không có tiền tố ngôn ngữ; không có thì `path` là đúng địa chỉ người đọc
    /// gõ, ngôn ngữ lấy từ tiền tố của nó. Trả kèm view ở ngôn ngữ của địa chỉ.
    pub(crate) async fn resolve(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        locale: Option<&str>,
        path: &str,
    ) -> Result<(View, Resolved), Error> {
        let path = clean(path)?;
        let view = self.view_at(tenant, site, locale).await?;
        let (view, path) = match locale {
            Some(_) => (view, path.as_str()),
            None => {
                let (locale, rest) = view.address.split(&path, &view.locales);
                // Ngôn ngữ mặc định của website có thể không còn là ngôn ngữ của hàng hoá: khi đó không trang nào ở đây.
                if !view.locales.iter().any(|known| known == locale) {
                    return Err(not_found(&path));
                }
                (view.in_locale(locale), rest)
            }
        };
        let resolved = self.look_up(tenant, &view, path).await?;
        Ok((view, resolved))
    }

    async fn look_up(
        &self,
        tenant: &TenantContext,
        view: &View,
        path: &str,
    ) -> Result<Resolved, Error> {
        let read = tenant.db().read();
        let lookup = Lookup { read: &read, view };
        let mut gone = false;
        for page in Page::ALL {
            let Some(slug) = addresses::slug_under(view.address.prefixes.of(page), path) else {
                continue;
            };
            if let Some(id) = lookup.at(page, slug).await? {
                return self.show(tenant, view, page, slug, id).await;
            }
            // Trước địa chỉ cũ: không dẫn người đọc đi vòng qua thứ đang bị ẩn.
            if restricted_at(&read, view, page, slug).await? {
                return Err(public_restricted());
            }
            // Các tiền tố khác nhau nên địa chỉ chỉ thuộc một loại.
            match lookup.moved(page, slug).await? {
                Former::To(place) => return Ok(Resolved::Moved(place)),
                Former::Gone => gone = true,
                Former::Nothing => {}
            }
        }
        // Tiền tố cũ xét sau cùng.
        let units = match &view.units {
            Some(units) => units.clone(),
            None => vec![root_of(tenant.id()).as_uuid()],
        };
        for old in prefixes::of_units(&read, units).await? {
            let Some(page) = Page::parse(&old.kind) else { continue };
            if view.address.prefixes.of(page) == old.prefix {
                continue;
            }
            let Some(slug) = addresses::slug_under(&old.prefix, path) else { continue };
            if self.is_theirs(tenant, view, &old.prefix, path).await? {
                return Err(not_found(path));
            }
            if lookup.at(page, slug).await?.is_some() {
                return Ok(Resolved::Moved(view.place(page, slug, &view.locale)));
            }
            if restricted_at(&read, view, page, slug).await? {
                return Err(public_restricted());
            }
            match lookup.moved(page, slug).await? {
                Former::To(place) => return Ok(Resolved::Moved(place)),
                Former::Gone => gone = true,
                Former::Nothing => {}
            }
        }
        Err(if gone { gone_error(path) } else { not_found(path) })
    }

    /// Địa chỉ `path` dưới tiền tố CŨ `prefix` nay thuộc về `content`: tiền tố của nó ở đó, hay một trang đang đăng ở đúng địa chỉ. Địa chỉ cũ không
    /// bao giờ che thứ đang hiện.
    async fn is_theirs(
        &self,
        tenant: &TenantContext,
        view: &View,
        prefix: &str,
        path: &str,
    ) -> Result<bool, Error> {
        let theirs = &view.neighbour;
        let own = [&theirs.post_prefix, &theirs.category_prefix, &theirs.tag_prefix];
        if own.into_iter().any(|own| prefixes_clash(own, prefix)) {
            return Ok(true);
        }
        let pages = self.content.pages_at(tenant, &[path.to_owned()], None).await?;
        Ok(pages.iter().any(|page| view.sees(page.org_id)))
    }

    async fn show(
        &self,
        tenant: &TenantContext,
        view: &View,
        page: Page,
        slug: &str,
        id: Uuid,
    ) -> Result<Resolved, Error> {
        Ok(match page {
            Page::Product => Resolved::Product(Box::new(self.product(tenant, view, slug).await?)),
            Page::Category => {
                let read = tenant.db().read();
                let path = path_to(&read, view, id).await?;
                Resolved::Category(path.ok_or_else(|| not_found(slug))?)
            }
            Page::Brand => Resolved::Brand(self.brand(tenant, view, slug).await?),
            Page::Collection => {
                Resolved::Collection(Box::new(self.collection(tenant, view, slug).await?))
            }
        })
    }
}

/// Địa chỉ cũ dẫn tới đâu.
enum Former {
    To(Place),
    Gone,
    Nothing,
}

impl Lookup<'_> {
    /// ID của trang loại `page` đang hiện ở `slug`.
    async fn at(&self, page: Page, slug: &str) -> Result<Option<Uuid>, Error> {
        let (read, locale, slug) = (self.read, self.view.locale.clone(), slug.to_owned());
        match page {
            Page::Product => {
                let named = read
                    .sub(ProductText::PRODUCT_ID)
                    .filter(ProductText::LOCALE.eq(locale))
                    .filter(ProductText::SLUG.eq(slug));
                let find = read.find::<Product>().filter(self.view.has_page(read));
                let found = find.filter(Product::ID.in_sub(named)).select((Product::ID,));
                Ok(found.all().await?.into_iter().next().map(|(id,)| id))
            }
            Page::Category => {
                let find = read.find::<CategoryText>().filter(CategoryText::LOCALE.eq(locale));
                let text = find.filter(CategoryText::SLUG.eq(slug)).one().await?;
                let Some(text) = text else { return Ok(None) };
                let shown = path_to(read, self.view, text.category_id).await?;
                Ok(shown.map(|_| text.category_id))
            }
            Page::Brand => {
                let found = read.find::<Brand>().filter(Brand::SLUG.eq(slug)).one().await?;
                Ok(found.filter(|brand| self.view.sees(brand.org_id)).map(|brand| brand.id))
            }
            Page::Collection => {
                let Some(id) = collections::named(read, self.view, &slug).await? else {
                    return Ok(None);
                };
                Ok(collections::shown(read, self.view, id).await?.map(|_| id))
            }
        }
    }

    /// Các dòng địa chỉ cũ website này thấy ở `slug`: dòng của nút gần website nhất có trang đích đang hiện thì theo.
    async fn moved(&self, page: Page, slug: &str) -> Result<Former, Error> {
        let locale = if page == Page::Brand { NO_LOCALE } else { &self.view.locale };
        let mut find = self
            .read
            .find::<Redirect>()
            .filter(Redirect::KIND.eq(page.as_str().to_owned()))
            .filter(Redirect::LOCALE.eq(locale.to_owned()))
            .filter(Redirect::SLUG.eq(slug.to_owned()));
        if let Some(units) = &self.view.units {
            find = find.filter(Redirect::ORG_ID.is_in(units.clone()));
        }
        let mut rows = find.order_desc(Redirect::CREATED_AT).all().await?;
        if let Some(units) = &self.view.units {
            // `units`: nút của website trước, nút gốc sau cùng.
            rows.sort_by_key(|row| units.iter().position(|unit| *unit == row.org_id));
        }
        for row in &rows {
            if let Some(slug) = self.current(page, row.target_id).await? {
                return Ok(Former::To(self.view.place(page, &slug, &self.view.locale)));
            }
        }
        Ok(if rows.iter().any(|row| row.gone) { Former::Gone } else { Former::Nothing })
    }

    /// Slug hiện tại của trang `id`, khi website này đang hiện nó ở ngôn ngữ này.
    async fn current(&self, page: Page, id: Uuid) -> Result<Option<String>, Error> {
        let read = self.read;
        match page {
            Page::Product => {
                let find = read.find::<Product>().filter(self.view.has_page(read));
                if !find.filter(Product::ID.eq(id)).exists().await? {
                    return Ok(None);
                }
                let find = read.find::<ProductText>().filter(ProductText::PRODUCT_ID.eq(id));
                let find = find.filter(ProductText::LOCALE.eq(self.view.locale.clone()));
                Ok(find.select((ProductText::SLUG,)).all().await?.pop().map(|(slug,)| slug))
            }
            Page::Category => {
                let path = path_to(read, self.view, id).await?;
                Ok(path.and_then(|mut path| path.pop()).map(|last| last.text.slug))
            }
            Page::Brand => {
                let found = read.find::<Brand>().filter(Brand::ID.eq(id)).one().await?;
                Ok(found.filter(|brand| self.view.sees(brand.org_id)).map(|brand| brand.slug))
            }
            Page::Collection => {
                let shown = collections::shown(read, self.view, id).await?;
                Ok(shown.map(|found| found.text.slug))
            }
        }
    }
}

/// Địa chỉ hỏi: bỏ query và mảnh, gộp `//`, bỏ `/` cuối. Slug và tiền tố chỉ gồm ASCII thường nên không phải giải `%XX`: địa chỉ có nó
/// không phải của module này (404).
fn clean(raw: &str) -> Result<String, Error> {
    let path = raw.trim().split(['?', '#']).next().unwrap_or_default();
    let mut parts = path.split('/').filter(|part| !part.is_empty());
    let bad = raw.len() > PATH_MAX_BYTES
        || !path.starts_with('/')
        || path.chars().any(|one| one.is_control() || one == '\\')
        || parts.clone().any(|part| part == "." || part == "..");
    if bad {
        return Err(Error::bad_request(
            "catalog.public_path_invalid",
            "The address must be a path of this website starting with `/`, at most 2048 bytes, without control characters, \
             `\\` or `.` / `..` segments.",
        ));
    }
    let first = parts.next().unwrap_or_default().to_owned();
    Ok(parts.fold(format!("/{first}"), |path, part| format!("{path}/{part}")))
}

fn not_found(path: &str) -> Error {
    Error::not_found(
        "catalog.public_not_found",
        "No product, category, brand or collection is at `{path}` in this language.",
    )
    .with_param("path", path)
}

fn gone_error(path: &str) -> Error {
    Error::new(
        ErrorKind::Gone,
        "catalog.public_gone",
        "The page at `{path}` was removed and will not come back.",
    )
    .with_param("path", path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn don_dia_chi() {
        for (raw, path) in [
            ("/", "/"),
            (" /san-pham//a/?x=1#y ", "/san-pham/a"),
            ("/en/san-pham/a", "/en/san-pham/a"),
        ] {
            assert_eq!(clean(raw).unwrap(), path);
        }
        for bad in
            ["", "a", "https://example.com/a", "/a/../b", "/a\\b", "/a\nb", &"/a".repeat(1025)]
        {
            assert!(clean(bad).is_err(), "{bad}");
        }
    }
}
