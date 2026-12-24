//! Endpoint công khai của vị trí hiển thị: `GET /api/v1/content/public/placements/{key}?locale=` — banner đang hiện
//! ở vị trí đó cho website. Không cần đăng nhập; khách xác định như mọi route công khai của core (tên miền đã xác minh
//! hay header `Autoxide-Tenant`).
//!
//! - Chỉ banner đã bật, đang trong khung giờ (`starts_at` ≤ bây giờ < `ends_at`, mốc trống là không giới hạn), ĐÚNG
//!   ngôn ngữ hỏi (không rơi về ngôn ngữ khác), theo thứ tự. Chỉ trường công khai: không khung giờ, không bật / tắt,
//!   không phiên bản. Ảnh trả ID và địa chỉ công khai (`null` khi file không công khai; `images.rs`).
//! - Hai câu SQL dù vị trí có bao nhiêu banner (thêm một câu tra cây tổ chức khi có `site`): vị trí theo khoá, rồi mọi banner còn hạn của (vị trí, ngôn ngữ) — tối
//!   đa `banners::MAX_PER_PLACEMENT` dòng, lọc khung giờ và tìm mốc đổi kế tiếp trong bộ nhớ.
//! - Cache phải tính tới khung giờ: CDN không được giữ danh sách qua lúc một banner bắt đầu hay hết giờ. Có mốc đổi kế
//!   tiếp thì `PublicCache::revalidate_for` với số giây tới mốc đó: core lấy số nhỏ hơn giữa nó và thời hạn cache người
//!   vận hành đặt. Không có mốc thì `PublicCache::revalidate` như C12a. 404 cache ngắn như C12a; 400 / 422 không cache.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::http::{Params, Path, PublicCache, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::addresses::AddressBook;
use crate::api::PublicImage;
use crate::api::SiteChoice;
use crate::banners::Banner;
use crate::images::{self, FilesApi, Images};
use crate::placements::{self, Placement};
use crate::public::checked_locale;
use crate::public_http::{PublicAiResponse, cached_problem};
use crate::sites::SiteDirectory;

pub(crate) struct PublicBanners {
    book: AddressBook,
    /// Website theo `site=<khoá>` (C16).
    sites: Arc<SiteDirectory>,
    files: FilesApi,
}

/// Banner đang hiện của một vị trí, và số giây tới lần danh sách đổi theo khung giờ (`None`: không banner nào sắp
/// bắt đầu / hết giờ).
pub(crate) struct Showing {
    pub placement: Placement,
    pub locale: String,
    pub banners: Vec<Banner>,
    /// Địa chỉ công khai của ảnh các banner.
    pub images: Images,
    pub changes_in: Option<u32>,
}

impl PublicBanners {
    pub(crate) fn new(book: AddressBook, sites: Arc<SiteDirectory>, files: FilesApi) -> Self {
        PublicBanners { book, sites, files }
    }

    /// Banner đang hiện ở vị trí `key`, ngôn ngữ `locale`, lúc `now`. Không có `site`: vị trí của nút gốc (dùng chung cả
    /// khách, như trước C16). Có `site`: vị trí khoá đó của nút website, không có thì của nút trên gần nhất (gốc cuối
    /// cùng); vị trí của nhánh khác không bao giờ được dùng.
    pub(crate) async fn showing(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        key: &str,
        locale: &str,
        now: Timestamp,
    ) -> Result<Showing, Error> {
        let site = self.sites.resolve(tenant, site).await?;
        let locale = checked_locale(&self.book.site(tenant, site.as_ref()).await?, locale)?;
        // Chuỗi nút gần trước: nút website, các nút trên, gốc. Không `site`: chỉ gốc.
        let chain = match &site {
            Some(site) => site.chain.clone(),
            None => vec![crate::scope::root(tenant)],
        };
        let read = tenant.db().read();
        let key = key.trim();
        // Khoá sai dạng thì không có vị trí nào như vậy: 404 như khoá không có, không hỏi database.
        let candidates = match placements::is_key(key) {
            true => {
                read.find::<Placement>()
                    .filter(Placement::KEY.eq(key.to_owned()))
                    .filter(Placement::ORG_ID.is_in(chain.clone()))
                    .all()
                    .await?
            }
            false => Vec::new(),
        };
        // Một câu cho mọi nút của chuỗi (unique `(tenant_id, org_id, key)`); chọn vị trí của nút gần nhất.
        let placement = candidates
            .into_iter()
            .filter_map(|placement| {
                let rank = chain.iter().position(|org| *org == placement.org_id)?;
                Some((rank, placement))
            })
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, placement)| placement)
            .ok_or_else(|| not_found(key))?;
        // Mọi banner đã bật của (vị trí, ngôn ngữ) — cả banner chưa tới giờ, để biết mốc đổi kế tiếp; banner đã hết
        // giờ không bao giờ hiện lại nên lọc luôn trong SQL. Index `content_banner_show_idx` đủ cho lọc và sắp.
        let rows = read
            .find::<Banner>()
            .filter(Banner::PLACEMENT_ID.eq(placement.id))
            .filter(Banner::LOCALE.eq(locale.clone()))
            .filter(Banner::ENABLED.eq(true))
            .order_asc(Banner::POSITION)
            .order_asc(Banner::ID)
            .all()
            .await?;
        let rows: Vec<Banner> = rows
            .into_iter()
            .filter(|banner| banner.ends_at.is_none_or(|ends| ends > now))
            .collect();
        let changes_in = next_change(&rows, now).map(|at| seconds_until(now, at));
        let banners: Vec<Banner> = rows.into_iter().filter(|banner| banner.shows_at(now)).collect();
        let files = banners.iter().flat_map(Banner::images);
        let images = images::public_images(&self.files, tenant, files).await?;
        Ok(Showing { placement, locale, banners, images, changes_in })
    }
}

/// Mốc gần nhất sau `now` mà danh sách đang hiện đổi: banner chưa tới giờ bắt đầu, hay banner đang hiện hết giờ.
/// `rows`: banner đã bật, chưa hết giờ.
pub(crate) fn next_change(rows: &[Banner], now: Timestamp) -> Option<Timestamp> {
    rows.iter()
        .filter_map(|banner| match banner.starts_at {
            Some(starts) if starts > now => Some(starts),
            _ => banner.ends_at.filter(|ends| *ends > now),
        })
        .min()
}

/// Số giây cache được cho tới mốc `at`: số giây nguyên từ `now` tới `at` làm tròn XUỐNG, trừ thêm một giây (CDN đếm từ
/// lúc nhận câu trả lời, trễ hơn `now` một chút), ít nhất 0.
fn seconds_until(now: Timestamp, at: Timestamp) -> u32 {
    let micros = at.as_unix_micros().saturating_sub(now.as_unix_micros());
    let seconds = micros.div_euclid(1_000_000).saturating_sub(1).max(0);
    u32::try_from(seconds).unwrap_or(u32::MAX)
}

fn not_found(key: &str) -> Error {
    Error::not_found(
        "content.public_placement_not_found",
        "There is no placement `{key}` on this website.",
    )
    .with_param("key", key)
}

// ---- HTTP -----------------------------------------------------------------------------------------------------------

pub(crate) fn routes(service: Arc<PublicBanners>) -> Routes {
    routes![public_placement].with_state(service)
}

/// The banners showing now at a placement of the website.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicPlacementResponse {
    /// Key of the placement.
    #[schema(example = "home.hero")]
    key: String,
    /// Language of the banners (BCP 47).
    #[schema(example = "vi")]
    locale: String,
    /// The banners to show, in order. Empty: show nothing at this placement.
    banners: Vec<PublicBannerResponse>,
}

/// A banner, as readers see it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicBannerResponse {
    id: Uuid,
    /// Plain text: escape it when you put it in HTML. Also the alternative text of the image.
    #[schema(example = "Giảm giá mùa hè")]
    title: String,
    /// Plain text, empty when not set.
    #[schema(example = "Đến hết tháng 7")]
    subtitle: String,
    /// Where the banner leads: a path of this website (add the language prefix your website uses) or an `http(s)`
    /// address; visible ASCII only. Empty: no link. Escape it when you put it in HTML.
    #[schema(example = "/khuyen-mai")]
    link_url: String,
    /// Id of the image (a file of the core file service), or `null` for a text banner.
    image_file_id: Option<Uuid>,
    /// Address of the image, open to everyone; relative to this API when the server has no public address configured.
    /// `null`: no image, or its file is not public.
    image_url: Option<String>,
    /// The image with its sizes, for a `srcset`; `null` like `image_url`.
    image: Option<PublicImage>,
    /// Id of the image made for small screens, or `null` when the banner has none.
    mobile_image_file_id: Option<Uuid>,
    /// Address of the image to show on small screens, as `image_url`: the one made for them, or else the main image (none
    /// was set, or its file is not public). `null` only when neither can be shown.
    mobile_image_url: Option<String>,
    /// The image at `mobile_image_url` with its sizes; `null` together with it.
    mobile_image: Option<PublicImage>,
    /// AI disclosure of the banner's text and image; `reviewed` is always `false` (a banner has no review step).
    ai: PublicAiResponse,
}

fn response(showing: &Showing) -> PublicPlacementResponse {
    PublicPlacementResponse {
        key: showing.placement.key.clone(),
        locale: showing.locale.clone(),
        banners: showing
            .banners
            .iter()
            .map(|banner| PublicBannerResponse {
                id: banner.id,
                title: banner.title.clone(),
                subtitle: banner.subtitle.clone(),
                link_url: banner.link_url.clone(),
                image_file_id: banner.image_file_id,
                image_url: images::url_of(&showing.images, banner.image_file_id),
                image: images::image_of(&showing.images, banner.image_file_id),
                mobile_image_file_id: banner.mobile_image_file_id,
                mobile_image_url: images::url_of(&showing.images, banner.mobile_image_file_id)
                    .or_else(|| images::url_of(&showing.images, banner.image_file_id)),
                mobile_image: images::image_of(&showing.images, banner.mobile_image_file_id)
                    .or_else(|| images::image_of(&showing.images, banner.image_file_id)),
                ai: PublicAiResponse::of(&banner.ai_label, false),
            })
            .collect(),
    }
}

/// Language of the banners.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicPlacementQuery {
    /// Language of the website the reader is on (BCP 47), e.g. `vi` or `en-US`; must be enabled on the website. There
    /// is no fallback: banners made only for another language are not shown.
    locale: String,
    /// Key of the website (tenant setting `content.sites`): the placement of its unit, or else of the nearest unit
    /// above it. Omitted: the website of the domain the request came
    /// through, when that domain is attached to a unit; else the placement shared by the whole tenant (its root unit).
    site: Option<String>,
}

/// Kết quả: nhánh `Ok` mang header cache công khai (thành công, và 404); nhánh `Err` là lỗi không cache (400, 422,
/// 500). Bọc `Result` bên trong `PublicCache` (như `public_http.rs`) để nhánh `Err` giữ đúng kiểu `Error` nhỏ gọn.
type Public<T> = Result<PublicCache<Result<T, Error>>, Error>;

/// Get the banners showing now at a placement.
///
/// No sign-in needed. The banners of the placement that are enabled, within their time window now, and in the asked
/// language (no fallback to another one), in order. Answers carry `Cache-Control` for shared caches — never past the
/// moment a banner starts or ends — and an `ETag` (send it back in `If-None-Match` to get `304`).
#[endpoint(
    get,
    path = "/public/placements/{key}",
    public,
    params(("key" = String, Path, description = "Key of the placement, e.g. `home.hero`."), PublicPlacementQuery),
    responses(
        (status = 200, description = "The banners showing now (maybe none).", body = Data<PublicPlacementResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (code `content.public_locale_invalid`) or not enabled (code `content.locale_not_allowed`).", body = Problem),
        (status = 404, description = "The website has no placement with this key (code `content.public_placement_not_found`), or there is no website with the key `site` (code `content.site_not_found`), or it does not have this language (code `content.public_locale_not_found`). Cached briefly by shared caches.", body = Problem, etag),
        (status = 422, description = "A parameter is missing or invalid; see `errors`.", body = Problem),
    )
)]
pub(crate) async fn public_placement(
    State(service): State<Arc<PublicBanners>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Path(key): Path<String>,
    Query(query): Query<PublicPlacementQuery>,
) -> Public<Data<PublicPlacementResponse>> {
    let showing = match service
        .showing(
            &tenant,
            SiteChoice::of(query.site.as_deref(), &domain),
            &key,
            &query.locale,
            Timestamp::now(),
        )
        .await
    {
        Ok(showing) => showing,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound) => {
            return Ok(cached_problem(error));
        }
        Err(error) => return Err(error),
    };
    let body = response(&showing);
    // ETag do core tính từ thân ở cả hai nhánh.
    let body = Ok(Data { data: body });
    Ok(match showing.changes_in {
        None => PublicCache::revalidate(body),
        Some(seconds) => PublicCache::revalidate_for(body, seconds),
    })
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn so_giay_cache_khong_vuot_moc() {
        let now = Timestamp::from_unix_seconds(1_000).unwrap();
        let at = |micros: i64| Timestamp::from_unix_micros(1_000_000_000 + micros).unwrap();
        assert_eq!(seconds_until(now, at(1)), 0);
        assert_eq!(seconds_until(now, at(1_999_999)), 0);
        assert_eq!(seconds_until(now, at(2_000_000)), 1);
        assert_eq!(seconds_until(now, at(30_500_000)), 29);
        assert_eq!(seconds_until(now, at(0)), 0);
    }

    fn banner(starts: Option<i64>, ends: Option<i64>, enabled: bool) -> Banner {
        let at = |seconds: i64| Timestamp::from_unix_seconds(seconds).unwrap();
        Banner {
            id: Uuid::now_v7(),
            tenant_id: autoxide_kernel::db::TenantKey::new(
                autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::nil()),
            ),
            placement_id: Uuid::nil(),
            locale: "vi".to_owned(),
            title: "A".to_owned(),
            subtitle: String::new(),
            link_url: String::new(),
            image_file_id: None,
            mobile_image_file_id: None,
            position: 0,
            starts_at: starts.map(at),
            ends_at: ends.map(at),
            enabled,
            created_at: at(0),
            updated_at: at(0),
            ai_label: "none".to_owned(),
        }
    }

    /// Mốc biên: `starts_at == now` là đang hiện, `ends_at == now` là đã hết; mốc đổi kế tiếp là mốc bắt đầu chưa tới
    /// hay mốc kết thúc của banner đang hiện, gần nhất.
    #[test]
    fn khung_gio_va_moc_doi_ke_tiep() {
        let now = Timestamp::from_unix_seconds(1_000).unwrap();
        assert!(banner(Some(1_000), None, true).shows_at(now));
        assert!(!banner(None, Some(1_000), true).shows_at(now));
        assert!(banner(Some(999), Some(1_001), true).shows_at(now));
        assert!(!banner(Some(1_001), None, true).shows_at(now));
        assert!(!banner(None, None, false).shows_at(now));
        let rows = [
            banner(None, None, true),
            banner(Some(1_500), Some(1_600), true),
            banner(Some(900), Some(1_200), true),
        ];
        assert_eq!(next_change(&rows, now), Timestamp::from_unix_seconds(1_200));
        assert_eq!(next_change(&rows[..2], now), Timestamp::from_unix_seconds(1_500));
        assert_eq!(next_change(&rows[..1], now), None);
    }
}
