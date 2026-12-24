//! Endpoint công khai cho website: `GET /api/v1/menus/public/{location}?locale=vi`. Không cần đăng nhập, nên chỉ
//! trả thứ ai cũng được thấy: tên, nhãn, địa chỉ đã kiểm, id bài viết — không id menu, không thời gian sửa, không
//! người tạo — và chỉ những mục còn hợp lệ.
//!
//! Cache: `Cache-Control: public, no-cache` + `ETag`. Lớp cache của kernel đổi nó thành chính sách CDN đã cấu hình
//! (`AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS`) cho request ẩn danh, thêm `Vary: Accept-Language, Accept-Encoding` và ETag
//! từ nội dung thân nếu thiếu; request có đăng nhập / cookie thì không bao giờ `public`. Menu đổi (hay bài viết bị
//! xoá) thì thân đổi, ETag đổi, người đọc lấy bản mới sau tối đa một thời hạn cache. Badge có hạn: cache không giữ qua
//! lúc badge bật / tắt kế tiếp (`PublicCache::revalidate_for`).

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Params, Path, PublicCache, Query, Schema, State, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use autoxide_kernel::time::Timestamp;
use content::api::{PublicImage, SiteChoice};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::catalog_pages::CatalogTargetBody;
use crate::service::{MenuService, PublicMenu, PublicNode};

/// A menu ready to show.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicMenuResponse {
    #[schema(example = "header")]
    location: String,
    /// The language of the menu actually returned: the one asked for, or the default language when there is no menu
    /// in the one asked for.
    #[schema(example = "vi")]
    locale: String,
    /// Top-level items in order. Items that point to a post or page that is not published now (draft, archived,
    /// deleted) or is in another language than the menu are left out, with their sub-items; so are items that point to
    /// a category or tag that is deleted or has no name in the language of the menu; so are items that point to something of the
    /// `catalog` module this website does not show now; so is a heading (an item with no `href`) with nothing left under it.
    items: Vec<PublicItemResponse>,
}

/// An item of a public menu.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicItemResponse {
    /// Text to show (plain text: escape it when you put it in HTML). For an item that points to a post, page,
    /// category or tag with no text of its own, its title or name.
    label: String,
    /// The address: `http`/`https`, `mailto:`, `tel:` or a path starting with `/`, ready for a link. For an item that
    /// points to a post, page, category or tag, its address on this website: under the website's prefix for it
    /// (`/bai-viet/…`, `/chuyen-muc/…`, `/the/…`), after the language prefix (`/en/…`; none for the default language). A
    /// path typed by an editor is as typed. `null` for a heading (it has no target at all: show it as a title that groups
    /// `children`).
    href: Option<String>,
    /// The published post or page the item points to.
    entry_id: Option<Uuid>,
    /// The category or tag the item points to (also set on the sub-categories listed by `auto_children`).
    term_id: Option<Uuid>,
    /// The product, category, brand or collection of the `catalog` module the item points to: `href` is its address on this
    /// website, and its name is the `label` when the item has no text of its own.
    catalog: Option<CatalogTargetBody>,
    /// Icon name from a fixed set, or `null`.
    icon: Option<String>,
    /// How the item stands out (`accent`, `brand`, `sale`, `muted`), or `null`.
    highlight: Option<String>,
    /// The small label, only while it is inside its dates (UTC, decided when this answer was made); else `null`.
    badge: Option<PublicBadgeResponse>,
    /// The featured box for the drop-down panel of this item, or `null`.
    feature: Option<PublicFeatureResponse>,
    /// Sub-items in order: the ones set by hand, then (for a category item with `auto_children`) its sub-categories,
    /// oldest first.
    #[schema(no_recursion)]
    children: Vec<PublicItemResponse>,
}

/// The featured box of an item's drop-down panel.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicFeatureResponse {
    /// Plain text: escape it when you put it in HTML.
    title: String,
    /// Plain text under the title, or `null`: escape it when you put it in HTML.
    summary: Option<String>,
    /// Where the box links to (`http`/`https`, `mailto:`, `tel:` or a path starting with `/`), or `null`.
    href: Option<String>,
    /// Id of the picture: a file of the core file service, or `null`.
    image_file_id: Option<Uuid>,
    /// Address of the picture, open to everyone; relative to this API when the server has no public address configured.
    /// `null`: no picture, or its file is not public.
    image_url: Option<String>,
    /// The picture with its sizes, for a `srcset`; `null` like `image_url`.
    image: Option<PublicImage>,
}

/// A small label on an item.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicBadgeResponse {
    /// Plain text: escape it when you put it in HTML.
    #[schema(example = "-50%")]
    text: String,
    /// Colour role: `sale`, `brand`, `new` or `neutral`.
    #[schema(example = "sale")]
    tone: String,
}

fn item(node: PublicNode) -> PublicItemResponse {
    PublicItemResponse {
        label: node.label,
        href: node.href,
        entry_id: node.entry_id,
        term_id: node.term_id,
        catalog: node.catalog.map(Into::into),
        icon: node.icon,
        highlight: node.highlight,
        badge: node.badge.map(|badge| PublicBadgeResponse { text: badge.text, tone: badge.tone }),
        feature: node.feature.map(|feature| PublicFeatureResponse {
            image_url: node.feature_image.as_ref().map(|image| image.url.clone()),
            image: node.feature_image,
            title: feature.title,
            summary: feature.summary,
            href: feature.url,
            image_file_id: feature.image_file_id,
        }),
        children: node.children.into_iter().map(item).collect(),
    }
}

impl From<PublicMenu> for PublicMenuResponse {
    fn from(menu: PublicMenu) -> Self {
        PublicMenuResponse {
            location: menu.location,
            locale: menu.locale,
            items: menu.items.into_iter().map(item).collect(),
        }
    }
}

/// Which language to read.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicMenuQuery {
    /// Language of the menu (BCP 47), e.g. `vi` or `en-US` (letter case does not matter). When the website has no
    /// menu in this language, the menu in its default language is returned, and `locale` in the answer says which.
    /// Omit it to get the default language.
    locale: Option<String>,
    /// Key of the website (tenant setting `content.sites`): the menu of its unit of the organization tree, or else of
    /// the nearest unit above it, with only the items that website may show. Omitted: the website of the domain the
    /// request came through, when that domain is attached to a unit; else the menu shared by the whole tenant (its root
    /// unit).
    site: Option<String>,
}

/// Số giây cache được cho tới mốc `at`: làm tròn XUỐNG rồi trừ một giây (CDN đếm từ lúc nhận câu trả lời, trễ hơn `now`
/// một chút), ít nhất 0.
fn seconds_until(now: Timestamp, at: Timestamp) -> u32 {
    let micros = at.as_unix_micros().saturating_sub(now.as_unix_micros());
    let seconds = micros.div_euclid(1_000_000).saturating_sub(1).max(0);
    u32::try_from(seconds).unwrap_or(u32::MAX)
}

/// Read a menu for the website.
///
/// No sign-in needed. Answers with an `ETag` (send it back in `If-None-Match` to get `304`) and `Cache-Control`
/// for shared caches.
#[endpoint(
    get,
    path = "/public/{location}",
    public,
    params(("location" = String, Path, description = "Where the website shows the menu, e.g. `header`."), PublicMenuQuery),
    responses(
        (status = 200, description = "The menu with only its valid items.", body = Data<PublicMenuResponse>),
        (status = 404, description = "No menu for this location in the language asked for or in the default language (code `menus.public_menu_not_found`), or there is no website with the key `site` (code `menus.site_not_found`).", body = Problem),
    )
)]
pub(crate) async fn public_menu(
    State(service): State<Arc<MenuService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Path(location): Path<String>,
    Query(query): Query<PublicMenuQuery>,
) -> Result<PublicCache<Data<PublicMenuResponse>>, Error> {
    let menu = service
        .public_menu(
            &tenant,
            SiteChoice::of(query.site.as_deref(), &domain),
            &location,
            query.locale.as_deref(),
        )
        .await?;
    let changes_at = menu.changes_at;
    let body = Data { data: menu.into() };
    Ok(match changes_at {
        // Badge sắp bật / tắt: CDN không giữ menu qua lúc đó.
        Some(at) => PublicCache::revalidate_for(body, seconds_until(Timestamp::now(), at)),
        None => PublicCache::revalidate(body),
    })
}
