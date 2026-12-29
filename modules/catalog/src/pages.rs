//! Các trang của module cho link ở module khác (`api::Catalog::public_pages`, `linkable_pages`), như mục menu: đọc theo lô, số truy vấn
//! không theo số trang.
//!
//! "Đang hiện" là ĐÚNG các điều kiện của trang công khai (`View::on_sale`, `paths_to`, `collections::live`), không viết lại ở đây: thứ gì
//! website thôi hiện thì link cũng mất. Sản phẩm lấy luật của danh sách (đang bán), không lấy luật "còn trang" của hàng ngừng bán: menu là
//! lời mời mua.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::access::{Decision, Principal};
use autoxide_kernel::db::{AcceptedBy, Queries, Tenant};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use content::api::SiteChoice;
use uuid::Uuid;

use crate::addresses::Page;
use crate::api::{PageKind, PageRef, PublicPage};
use crate::collections::{self, Collection};
use crate::entity::{Brand, Category, Product, ProductText};
use crate::permissions::CATALOG_READ;
use crate::public::{PublicService, View, paths_to};
use crate::scope;

impl From<PageKind> for Page {
    fn from(kind: PageKind) -> Self {
        match kind {
            PageKind::Product => Page::Product,
            PageKind::Category => Page::Category,
            PageKind::Brand => Page::Brand,
            PageKind::Collection => Page::Collection,
        }
    }
}

/// Lỗi nói website hay ngôn ngữ này không có gì: với link thì chỉ là không hiện.
fn serves_nothing(error: &Error) -> bool {
    matches!(
        error.code(),
        "catalog.site_not_found"
            | "catalog.locale_not_allowed"
            | "catalog.public_locale_not_found"
            | "catalog.public_locale_invalid"
    )
}

/// ID theo loại, mỗi cái một lần.
fn by_kind(pages: impl IntoIterator<Item = PageRef>) -> BTreeMap<PageKind, BTreeSet<Uuid>> {
    let mut kinds: BTreeMap<PageKind, BTreeSet<Uuid>> = BTreeMap::new();
    for page in pages {
        kinds.entry(page.kind).or_default().insert(page.id);
    }
    kinds
}

impl PublicService {
    pub(crate) async fn pages(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        locale: &str,
        pages: &[PageRef],
    ) -> Result<Vec<PublicPage>, Error> {
        if pages.is_empty() {
            return Ok(Vec::new());
        }
        let view = match self.view(tenant, site, locale).await {
            Ok(view) => view,
            Err(error) if serves_nothing(&error) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        shown(&tenant.db().read(), &view, pages.iter().copied()).await
    }

    pub(crate) async fn linkable(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: OrgId,
        locale: &str,
        pages: &[PageRef],
    ) -> Result<Vec<PageRef>, Error> {
        let read = tenant.db().read_latest();
        let units = scope::chain(&read, tenant, org.as_uuid()).await?;
        let mut readable: HashMap<Uuid, bool> = HashMap::new();
        let (mut linkable, mut unread) = (Vec::new(), Vec::new());
        for (kind, ids) in by_kind(pages.iter().copied()) {
            let rows: Vec<(Uuid, Uuid)> = match kind {
                // Hàng trong thùng rác không có ở đây (`soft_delete`).
                PageKind::Product => {
                    let find = read.find::<Product>().filter(Product::ID.is_in(ids));
                    find.select((Product::ID, Product::ORG_ID)).all().await?
                }
                PageKind::Category => {
                    let find = read.find::<Category>().filter(Category::ID.is_in(ids));
                    find.select((Category::ID, Category::ORG_ID)).all().await?
                }
                PageKind::Brand => {
                    let find = read.find::<Brand>().filter(Brand::ID.is_in(ids));
                    find.select((Brand::ID, Brand::ORG_ID)).all().await?
                }
                PageKind::Collection => {
                    let find = read.find::<Collection>().filter(Collection::ID.is_in(ids));
                    find.select((Collection::ID, Collection::ORG_ID)).all().await?
                }
            };
            for (id, unit) in rows.into_iter().filter(|(_, unit)| units.contains(unit)) {
                let allowed = match readable.get(&unit) {
                    Some(known) => *known,
                    None => {
                        let target = scope::target(unit);
                        let decision = principal.check(&read, &CATALOG_READ, target).await?;
                        *readable.entry(unit).or_insert(decision == Decision::Allow)
                    }
                };
                let page = PageRef { kind, id };
                if allowed { linkable.push(page) } else { unread.push(page) }
            }
        }
        if unread.is_empty() {
            return Ok(linkable);
        }
        // Của nút trên, không đọc được ở trang quản trị, nhưng website của nút này đang hiện: ai cũng xem được rồi.
        match self.view(tenant, SiteChoice::Tenant, locale).await {
            Ok(view) => {
                let view = view.in_units(&read, units).await?;
                let shown = shown(&read, &view, unread).await?;
                linkable.extend(shown.into_iter().map(|one| one.page));
            }
            Err(error) if serves_nothing(&error) => {}
            Err(error) => return Err(error),
        }
        Ok(linkable)
    }
}

/// Các trang trong `pages` mà website của `view` đang hiện ở ngôn ngữ của nó.
async fn shown<D: Queries + Sync>(
    read: &D,
    view: &View,
    pages: impl IntoIterator<Item = PageRef>,
) -> Result<Vec<PublicPage>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let mut found = Vec::new();
    for (kind, ids) in by_kind(pages) {
        let mut push = |id: Uuid, name: String, slug: &str, until: Option<Timestamp>| {
            let href = view.place(kind.into(), slug, &view.locale).href;
            found.push(PublicPage { page: PageRef { kind, id }, name, href, until });
        };
        match kind {
            PageKind::Product => {
                let selling = read.sub(Product::ID).filter(view.on_sale(read, None, &[]));
                let find = read
                    .find::<ProductText>()
                    .filter(ProductText::LOCALE.eq(view.locale.clone()))
                    .filter(ProductText::PRODUCT_ID.is_in(ids))
                    .filter(ProductText::PRODUCT_ID.exists_in(selling, Product::ID));
                let columns = (ProductText::PRODUCT_ID, ProductText::NAME, ProductText::SLUG);
                for (id, name, slug) in find.select(columns).all().await? {
                    push(id, name, &slug, None);
                }
            }
            PageKind::Category => {
                for (id, mut path) in paths_to(read, view, ids).await? {
                    if let Some(last) = path.pop() {
                        push(id, last.text.name, &last.text.slug, None);
                    }
                }
            }
            PageKind::Brand => {
                let rows = read.find::<Brand>().filter(Brand::ID.is_in(ids)).all().await?;
                for brand in rows.into_iter().filter(|brand| view.sees(brand.org_id)) {
                    push(brand.id, brand.name, &brand.slug, None);
                }
            }
            PageKind::Collection => {
                for (row, text) in collections::live_among(read, view, ids).await? {
                    push(row.id, text.name, &text.slug, row.ends_at);
                }
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::module::Module as _;

    use crate::api::PUBLIC_PAGE_EVENTS;

    /// Đổi tên một event mà quên danh sách này thì menu giữ bản cũ, không ai báo.
    #[test]
    fn event_trong_danh_sach_deu_co_that() {
        let manifest = crate::module().manifest();
        let known: Vec<&str> =
            manifest.declared_events().iter().map(|event| event.name()).collect();
        for name in PUBLIC_PAGE_EVENTS.iter().filter(|name| name.starts_with("catalog.")) {
            assert!(known.contains(name), "{name}");
        }
    }
}
