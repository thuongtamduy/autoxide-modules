//! Banner (`content_banner`): nội dung hiện ở một vị trí hiển thị (`placements.rs`) — tiêu đề, chữ phụ, link, ảnh, theo
//! ngôn ngữ, thứ tự, khung giờ (`starts_at` / `ends_at`, UTC) và bật / tắt. Website đọc banner đang hiện qua
//! `GET /public/placements/{key}` (`banners_public.rs`).
//!
//! - Mọi lần ghi khoá dòng vị trí trước (`placements::lock`), rồi mới tới dòng banner: tạo, sửa, xoá, sắp lại của một
//!   vị trí chạy lần lượt, không kẹt nhau trên PostgreSQL (cùng một thứ tự khoá).
//! - Thứ tự: `position` tăng dần (rồi id) trong một (vị trí, ngôn ngữ). Banner mới (hay đổi ngôn ngữ) xếp cuối.
//!   Sắp lại một ngôn ngữ một lần (`reorder`), gửi đủ danh sách banner của ngôn ngữ đó, kèm phiên bản của VỊ TRÍ
//!   (`If-Match`): hai người sắp lại cùng lúc từ một phiên bản thì người sau nhận 412.
//! - Chữ là văn bản thường, chặn ký tự điều khiển / vô hình (`placements::check_text`); link kiểm bằng bộ kiểm đích
//!   chuyển hướng (`redirects_check::check_target`), như `canonical_url` của SEO.
//! - Ảnh riêng cho màn nhỏ (`mobile_image_file_id`) tuỳ chọn, chỉ đi kèm ảnh chính; bỏ trống thì website dùng ảnh chính.
//! - Ảnh là file của module `files` (core), chỉ giữ ID; đặt ảnh MỚI thì kiểm như ảnh SEO (có, cùng khách, người gọi
//!   xem được, ảnh raster) và gắn file vào banner (`Attachments`, khoá `content.banner:<id>`) TRƯỚC khi ghi, gắn lại
//!   sau khi ghi, rồi đối chiếu gỡ file banner không còn dùng. Xoá banner gỡ mọi liên kết của nó.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Change, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{TimeUnit, Timestamp};
use autoxide_kernel::version;
use uuid::Uuid;

use crate::ai_label::{self, AiLabel, LiveEdit};
use crate::banners_events::{
    BannerCreated, BannerDeleted, BannerUpdated, BannersReordered, snapshot, subject,
};
use crate::config::{self, LocaleResolver};
use crate::permissions::{CONTENT_PLACEMENTS_MANAGE, CONTENT_READ};
use crate::placements::{self, Placement, PlacementRef, check_text};
use crate::record_images::{FieldImage, RecordImages};
use crate::redirects_check::{self, TargetProblem, URL_MAX_BYTES};
use crate::scope;

pub(crate) const TITLE_MAX_LENGTH: usize = 200;
pub(crate) const SUBTITLE_MAX_LENGTH: usize = 500;
/// Số banner tối đa của một vị trí (mọi ngôn ngữ): giữ endpoint công khai và lần sắp lại nhỏ.
pub(crate) const MAX_PER_PLACEMENT: i64 = 100;

/// Một banner. Riêng của module.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_banner", scope = tenant)]
pub(crate) struct Banner {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Id vị trí (`content_placement.id`); chỉ giữ ID.
    pub placement_id: Uuid,
    pub locale: String,
    pub title: String,
    pub subtitle: String,
    /// Đã kiểm (chỉ ASCII nhìn thấy được); rỗng: không có link.
    pub link_url: String,
    pub image_file_id: Option<Uuid>,
    pub position: i32,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    pub enabled: bool,
    pub created_at: Timestamp,
    /// Đổi mỗi lần sửa nội dung (không đổi khi sắp lại); cũng là phiên bản (`ETag`).
    pub updated_at: Timestamp,
    /// Nhãn AI (`none`, `ai_assisted`, `ai_generated`; `ai_label.rs`): banner hiện ngay, không có bản nháp.
    pub ai_label: String,
    /// Ảnh cho màn nhỏ; `None`: dùng ảnh chính.
    pub mobile_image_file_id: Option<Uuid>,
}

impl Banner {
    /// File ảnh banner đang trỏ tới.
    pub(crate) fn images(&self) -> impl Iterator<Item = Uuid> + use<> {
        self.image_file_id.into_iter().chain(self.mobile_image_file_id)
    }

    /// Đang hiện lúc `now`: đã bật, đã tới giờ bắt đầu, chưa tới giờ kết thúc.
    pub(crate) fn shows_at(&self, now: Timestamp) -> bool {
        self.enabled
            && self.starts_at.is_none_or(|starts| starts <= now)
            && self.ends_at.is_none_or(|ends| ends > now)
    }
}

/// Banner gửi lên, chưa kiểm: lúc tạo, và lúc sửa (thay CẢ nội dung; thứ tự và vị trí không đổi qua đây).
#[derive(Debug, Clone)]
pub(crate) struct BannerInput {
    /// `None`: ngôn ngữ mặc định của khách.
    pub locale: Option<String>,
    pub title: String,
    pub subtitle: String,
    /// Rỗng: không có link.
    pub link_url: String,
    pub image_file_id: Option<Uuid>,
    pub mobile_image_file_id: Option<Uuid>,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    pub enabled: bool,
    /// Nhãn AI người gọi đặt (chưa kiểm); `None`: giữ nhãn cũ, hay `ai_generated` khi bên gọi không phải người.
    pub ai_label: Option<String>,
}

/// Nội dung banner đã kiểm.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fields {
    locale: String,
    title: String,
    subtitle: String,
    link_url: String,
    image_file_id: Option<Uuid>,
    mobile_image_file_id: Option<Uuid>,
    starts_at: Option<Timestamp>,
    ends_at: Option<Timestamp>,
    enabled: bool,
}

impl Fields {
    /// Phần người đọc thấy khác `other` (không tính khung giờ, bật / tắt).
    fn shows_other_content(&self, other: &Self) -> bool {
        (&self.locale, &self.title, &self.subtitle, &self.link_url)
            != (&other.locale, &other.title, &other.subtitle, &other.link_url)
            || (self.image_file_id, self.mobile_image_file_id)
                != (other.image_file_id, other.mobile_image_file_id)
    }

    /// Ảnh chưa có trong `held` (ảnh banner đang trỏ tới, ở trường nào cũng được): phải kiểm và gắn. `held` không kiểm lại,
    /// để người không xem được ảnh vẫn sửa được chữ.
    fn fresh_images(&self, held: &[Uuid]) -> Vec<FieldImage> {
        [("image_file_id", self.image_file_id), ("mobile_image_file_id", self.mobile_image_file_id)]
            .into_iter()
            .filter_map(|(field, file)| Some((field, file.filter(|file| !held.contains(file))?)))
            .collect()
    }

    fn of(banner: &Banner) -> Self {
        Fields {
            locale: banner.locale.clone(),
            title: banner.title.clone(),
            subtitle: banner.subtitle.clone(),
            link_url: banner.link_url.clone(),
            image_file_id: banner.image_file_id,
            mobile_image_file_id: banner.mobile_image_file_id,
            starts_at: banner.starts_at,
            ends_at: banner.ends_at,
            enabled: banner.enabled,
        }
    }
}

pub(crate) struct BannerService {
    outbox: Outbox,
    locales: LocaleResolver,
    pub(crate) images: RecordImages,
}

impl BannerService {
    pub(crate) fn new(outbox: Outbox, locales: LocaleResolver, images: RecordImages) -> Self {
        BannerService { outbox, locales, images }
    }

    /// Một trang banner của vị trí `key` (mọi ngôn ngữ, hay chỉ `locale`), keyset theo id.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        key: &str,
        locale: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<Banner>, Error> {
        let read = tenant.db().read();
        let placement = read
            .find::<Placement>()
            .filter(Placement::ORG_ID.eq(placements::at(tenant, org)))
            .filter(Placement::KEY.eq(key.trim().to_owned()))
            .one()
            .await?
            .ok_or_else(|| placements::not_found(key))?;
        scope::read(principal, &read, &CONTENT_READ, placement.org_id, || {
            placements::not_found(key)
        })
        .await?;
        let mut find = read.find::<Banner>().filter(Banner::PLACEMENT_ID.eq(placement.id));
        if let Some(locale) = locale {
            find = find.filter(Banner::LOCALE.eq(locale.trim().to_owned()));
        }
        find.page(Banner::ID, page).await
    }

    /// Banner ngoài phạm vi `content.read` (theo nút của vị trí): như không có.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Banner, Error> {
        let read = tenant.db().read();
        let banner = read
            .find::<Banner>()
            .filter(Banner::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        let org = placement_org(&read, &banner).await?;
        scope::read(principal, &read, &CONTENT_READ, org, || not_found(id)).await?;
        Ok(banner)
    }

    /// Tạo banner ở vị trí `key`, xếp cuối ngôn ngữ của nó.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        key: &str,
        input: BannerInput,
    ) -> Result<Banner, Error> {
        let (fields, asked) = self.check(tenant, input).await?;
        // Quyền ở nút của vị trí trước khi gắn ảnh; lệnh ghi kiểm lại trong transaction.
        placements::check_manage(tenant, principal, org, key).await?;
        let id = Uuid::now_v7();
        // Ảnh mới: kiểm rồi gắn ngoài transaction (một lần gọi module khác, không giữ khoá của module này khi chờ).
        let fresh = fields.fresh_images(&[]);
        self.images.check(tenant, principal, &fresh).await?;
        let written = match self.images.attach(tenant, principal, id, &fresh).await {
            Ok(()) => {
                let placement = PlacementRef { org, key };
                self.insert(tenant, principal, placement, id, &fields, asked).await
            }
            // Gắn được ảnh đầu mà ảnh sau hỏng: gỡ ảnh đầu ở dưới.
            Err(error) => Err(error),
        };
        if !fresh.is_empty() {
            self.settle_images(tenant, principal, id, &fresh, written.is_ok()).await;
        }
        written
    }

    async fn insert(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        placement: PlacementRef<'_>,
        id: Uuid,
        fields: &Fields,
        asked: Option<AiLabel>,
    ) -> Result<Banner, Error> {
        let transaction = tenant.db().begin_write().await?;
        let placement = placements::lock_for_write(
            &transaction,
            tenant,
            principal,
            placement.org,
            placement.key,
        )
        .await?;
        let count = transaction
            .find::<Banner>()
            .filter(Banner::PLACEMENT_ID.eq(placement.id))
            .count()
            .await?;
        if count >= MAX_PER_PLACEMENT {
            return Err(Error::conflict(
                "content.placement_full",
                "The placement `{key}` already has {max} banners; delete some first.",
            )
            .with_param("key", placement.key.clone())
            .with_param("max", MAX_PER_PLACEMENT));
        }
        let edit = LiveEdit {
            id,
            org: placement.org_id,
            before: AiLabel::None,
            asked,
            writes_content: true,
        };
        let label = ai_label::live_label(&transaction, principal, edit).await?;
        let now = Timestamp::now();
        let banner = Banner {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            placement_id: placement.id,
            locale: fields.locale.clone(),
            title: fields.title.clone(),
            subtitle: fields.subtitle.clone(),
            link_url: fields.link_url.clone(),
            image_file_id: fields.image_file_id,
            mobile_image_file_id: fields.mobile_image_file_id,
            position: next_position(&transaction, placement.id).await?,
            starts_at: fields.starts_at,
            ends_at: fields.ends_at,
            enabled: fields.enabled,
            created_at: now,
            updated_at: now,
            ai_label: label.as_str().to_owned(),
        };
        transaction.insert(banner.clone()).exec().await?;
        let event = BannerCreated(Change::created(snapshot(&placement, &banner)));
        self.outbox
            .record(
                &transaction,
                tenant,
                modules_common::caller::actor(principal),
                subject(id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(banner_id = %id, placement_id = %placement.id, "content banner created");
        Ok(banner)
    }

    /// Thay CẢ nội dung banner `id` (thứ tự và vị trí giữ nguyên; đổi ngôn ngữ thì xếp cuối ngôn ngữ mới).
    /// `expected`: phiên bản đã đọc (`If-Match`).
    pub(crate) async fn replace(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: BannerInput,
        expected: Option<Timestamp>,
    ) -> Result<Banner, Error> {
        let (fields, asked) = self.check(tenant, input).await?;
        // Đọc trước (không khoá) để biết ảnh có MỚI không; lệnh ghi kiểm lại phiên bản trong transaction.
        let current = tenant
            .db()
            .read_latest()
            .find::<Banner>()
            .filter(Banner::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        // Quyền ở nút của vị trí trước khi gắn ảnh (ngoài phạm vi đọc: 404); lệnh ghi kiểm lại trong transaction.
        let org = placement_org(&tenant.db().read_latest(), &current).await?;
        scope::early(
            principal,
            &tenant.db().read_latest(),
            &CONTENT_PLACEMENTS_MANAGE,
            org,
            || not_found(id),
        )
        .await?;
        if expected.is_some_and(|expected| expected != current.updated_at) {
            return Err(version::changed());
        }
        let held: Vec<Uuid> = current.images().collect();
        let fresh = fields.fresh_images(&held);
        self.images.check(tenant, principal, &fresh).await?;
        let written = match self.images.attach(tenant, principal, id, &fresh).await {
            Ok(()) => self.update(tenant, principal, (&fields, asked), &current, expected).await,
            Err(error) => Err(error),
        };
        let kept = |banner: &Banner| held.iter().all(|file| banner.images().any(|id| id == *file));
        if !fresh.is_empty() || !written.as_ref().is_ok_and(kept) {
            self.settle_images(tenant, principal, id, &fresh, written.is_ok()).await;
        }
        written
    }

    async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        (fields, asked): (&Fields, Option<AiLabel>),
        read_before: &Banner,
        expected: Option<Timestamp>,
    ) -> Result<Banner, Error> {
        let id = read_before.id;
        let transaction = tenant.db().begin_write().await?;
        // Thứ tự khoá: vị trí → banner (như tạo, xoá, sắp lại).
        let placement = lock_placement_of(&transaction, read_before).await?;
        scope::write(principal, &transaction, &CONTENT_PLACEMENTS_MANAGE, placement.org_id, || {
            not_found(id)
        })
        .await?;
        let before = transaction
            .find::<Banner>()
            .filter(Banner::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(version::changed());
        }
        // Banner đổi giữa lần đọc trước và lúc khoá (lệnh khác gửi `*`): ảnh coi là "đang có" có thể đã khác, nên
        // không ghi trên giả định cũ — 412 để người gọi đọc lại. So phiên bản, không so cả dòng: sắp lại chỉ đổi
        // `position`, không đổi nội dung.
        if before.updated_at != read_before.updated_at {
            return Err(version::changed());
        }
        let held = Fields::of(&before);
        let edit = LiveEdit {
            id,
            org: placement.org_id,
            before: AiLabel::stored(&before.ai_label),
            asked,
            writes_content: held.shows_other_content(fields),
        };
        let label = ai_label::live_label(&transaction, principal, edit).await?;
        if held == *fields && label.as_str() == before.ai_label {
            // Như cũ: không đổi phiên bản, không event.
            transaction.rollback().await?;
            return Ok(before);
        }
        let position = if fields.locale == before.locale {
            before.position
        } else {
            next_position(&transaction, placement.id).await?
        };
        let after = Banner {
            locale: fields.locale.clone(),
            title: fields.title.clone(),
            subtitle: fields.subtitle.clone(),
            link_url: fields.link_url.clone(),
            image_file_id: fields.image_file_id,
            mobile_image_file_id: fields.mobile_image_file_id,
            position,
            starts_at: fields.starts_at,
            ends_at: fields.ends_at,
            enabled: fields.enabled,
            updated_at: Timestamp::now(),
            ai_label: label.as_str().to_owned(),
            ..before.clone()
        };
        transaction
            .update::<Banner>()
            .set(Banner::LOCALE, after.locale.clone())
            .set(Banner::TITLE, after.title.clone())
            .set(Banner::SUBTITLE, after.subtitle.clone())
            .set(Banner::LINK_URL, after.link_url.clone())
            .set(Banner::IMAGE_FILE_ID, after.image_file_id)
            .set(Banner::MOBILE_IMAGE_FILE_ID, after.mobile_image_file_id)
            .set(Banner::POSITION, after.position)
            .set(Banner::STARTS_AT, after.starts_at)
            .set(Banner::ENDS_AT, after.ends_at)
            .set(Banner::ENABLED, after.enabled)
            .set(Banner::UPDATED_AT, after.updated_at)
            .set(Banner::AI_LABEL, after.ai_label.clone())
            .filter(Banner::ID.eq(id))
            .exec()
            .await?;
        let event = BannerUpdated(Change::updated(
            snapshot(&placement, &before),
            snapshot(&placement, &after),
        ));
        self.outbox
            .record(
                &transaction,
                tenant,
                modules_common::caller::actor(principal),
                subject(id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá banner; ảnh của nó được gỡ khỏi banner (file vẫn ở thư viện của người tải lên).
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        // `read_latest`: dữ liệu dẫn tới một lần ghi (xoá ngay sau khi tạo không được 404 vì bản sao đọc chậm).
        let current = tenant
            .db()
            .read_latest()
            .find::<Banner>()
            .filter(Banner::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        let transaction = tenant.db().begin_write().await?;
        let placement = lock_placement_of(&transaction, &current).await?;
        scope::write(principal, &transaction, &CONTENT_PLACEMENTS_MANAGE, placement.org_id, || {
            not_found(id)
        })
        .await?;
        let before = transaction
            .find::<Banner>()
            .filter(Banner::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(version::changed());
        }
        transaction.delete::<Banner>().filter(Banner::ID.eq(id)).exec().await?;
        let event = BannerDeleted(Change::deleted(snapshot(&placement, &before)));
        self.outbox
            .record(
                &transaction,
                tenant,
                modules_common::caller::actor(principal),
                subject(id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(banner_id = %id, "content banner deleted");
        // Gỡ ngay; hỏng thì event `content.banner_deleted` (gửi lại khi handler lỗi) đối chiếu lại.
        if let Err(error) = self.reconcile(tenant, principal, id).await {
            tracing::warn!(banner_id = %id, error = %error, "content banner: detaching files failed");
        }
        Ok(())
    }

    /// Sắp lại banner của vị trí `key` trong ngôn ngữ `locale` theo `ids` (đủ mọi banner của ngôn ngữ đó, mỗi banner
    /// một lần). `expected`: phiên bản của VỊ TRÍ. Trả vị trí (phiên bản mới) và banner theo thứ tự mới.
    pub(crate) async fn reorder(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        placement: placements::PlacementRef<'_>,
        locale: &str,
        ids: &[Uuid],
        expected: Option<Timestamp>,
    ) -> Result<(Placement, Vec<Banner>), Error> {
        let locale = locale.trim().to_owned();
        let mut problems = Vec::new();
        if !config::is_locale(&locale) {
            problems.push(locale_format());
        }
        let mut unique = ids.to_vec();
        unique.sort();
        unique.dedup();
        if ids.len() > usize::try_from(MAX_PER_PLACEMENT).unwrap_or(usize::MAX) {
            problems.push(
                FieldError::new("banner_ids", "length", "must list at most {max} banners")
                    .with_param("max", MAX_PER_PLACEMENT),
            );
        } else if unique.len() != ids.len() {
            problems.push(FieldError::new("banner_ids", "duplicate", "must list each banner once"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = tenant.db().begin_write().await?;
        let placement = placements::lock_for_write(
            &transaction,
            tenant,
            principal,
            placement.org,
            placement.key,
        )
        .await?;
        if expected.is_some_and(|expected| expected != placement.updated_at) {
            return Err(version::changed());
        }
        let before = sorted(&placement, &transaction, &locale).await?;
        let mut held: Vec<Uuid> = before.iter().map(|banner| banner.id).collect();
        held.sort();
        if held != unique {
            return Err(Error::conflict(
                "content.banner_order_mismatch",
                "The list must name every banner of the placement `{key}` in this language, and only them; read the banners again.",
            )
            .with_param("key", placement.key.clone()));
        }
        if before.iter().map(|banner| banner.id).eq(ids.iter().copied()) {
            // Đã đúng thứ tự: không ghi, phiên bản giữ nguyên.
            transaction.rollback().await?;
            return Ok((placement, before));
        }
        let mut banners = before.clone();
        banners
            .sort_by_key(|banner| ids.iter().position(|id| *id == banner.id).unwrap_or(usize::MAX));
        for (index, banner) in banners.iter_mut().enumerate() {
            let position = i32::try_from(index).unwrap_or(i32::MAX);
            if banner.position != position {
                transaction
                    .update::<Banner>()
                    .set(Banner::POSITION, position)
                    .filter(Banner::ID.eq(banner.id))
                    .exec()
                    .await?;
                banner.position = position;
            }
        }
        let now = Timestamp::now();
        transaction
            .update::<Placement>()
            .set(Placement::UPDATED_AT, now)
            .filter(Placement::ID.eq(placement.id))
            .exec()
            .await?;
        let event = BannersReordered {
            org_id: placement.org_id,
            key: placement.key.clone(),
            locale,
            before: before.iter().map(|banner| banner.id).collect(),
            after: ids.to_vec(),
        };
        self.outbox
            .record(
                &transaction,
                tenant,
                modules_common::caller::actor(principal),
                placements::subject(placement.id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok((Placement { updated_at: now, ..placement }, banners))
    }

    // ---- kiểm ---------------------------------------------------------------------------------------------------

    async fn check(
        &self,
        tenant: &TenantContext,
        input: BannerInput,
    ) -> Result<(Fields, Option<AiLabel>), Error> {
        let mut problems = Vec::new();
        let locales = self.locales.for_tenant(tenant).await?;
        let locale = input.locale.as_deref().map_or(locales.default_locale(), str::trim).to_owned();
        let locale_ok = config::is_locale(&locale);
        if !locale_ok {
            problems.push(locale_format());
        }
        let title = check_text("title", &input.title, 1, TITLE_MAX_LENGTH, &mut problems);
        let subtitle =
            check_text("subtitle", &input.subtitle, 0, SUBTITLE_MAX_LENGTH, &mut problems);
        let link_url = check_link(&input.link_url, &mut problems);
        // Mốc giờ tới giây: so sánh và lưu như nhau trên SQLite và PostgreSQL.
        let starts_at = input.starts_at.map(|at| at.truncate_to(TimeUnit::Second));
        let ends_at = input.ends_at.map(|at| at.truncate_to(TimeUnit::Second));
        if let (Some(starts), Some(ends)) = (starts_at, ends_at)
            && ends <= starts
        {
            problems.push(FieldError::new("ends_at", "after_start", "must be after `starts_at`"));
        }
        if input.mobile_image_file_id.is_some() && input.image_file_id.is_none() {
            problems.push(FieldError::new(
                "mobile_image_file_id",
                "needs_image",
                "needs a main image (`image_file_id`)",
            ));
        }
        let asked = AiLabel::check(input.ai_label.as_deref(), "ai_label", &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        if locale_ok && !locales.allows(&locale) {
            return Err(locales.not_allowed(&locale));
        }
        let fields = Fields {
            locale,
            title,
            subtitle,
            link_url,
            image_file_id: input.image_file_id,
            mobile_image_file_id: input.mobile_image_file_id,
            starts_at,
            ends_at,
            enabled: input.enabled,
        };
        Ok((fields, asked))
    }
}

/// Nút của vị trí chứa `banner` (banner thuộc website của vị trí). Vị trí không có: banner cũng không còn.
async fn placement_org(
    handle: &impl autoxide_kernel::db::Handle<Access = autoxide_kernel::db::InTenant>,
    banner: &Banner,
) -> Result<Uuid, Error> {
    let placement = handle
        .find::<Placement>()
        .filter(Placement::ID.eq(banner.placement_id))
        .one()
        .await?
        .ok_or_else(|| not_found(banner.id))?;
    Ok(placement.org_id)
}

/// Khoá dòng vị trí của `banner` (theo id; thứ tự khoá vị trí → banner). Vị trí không có: banner cũng không còn.
async fn lock_placement_of(transaction: &TenantTx, banner: &Banner) -> Result<Placement, Error> {
    transaction
        .find::<Placement>()
        .filter(Placement::ID.eq(banner.placement_id))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| not_found(banner.id))
}

/// Thứ tự cho banner xếp cuối vị trí: lớn hơn mọi `position` của vị trí (mọi ngôn ngữ).
async fn next_position(transaction: &TenantTx, placement_id: Uuid) -> Result<i32, Error> {
    let last = transaction
        .find::<Banner>()
        .filter(Banner::PLACEMENT_ID.eq(placement_id))
        .order_desc(Banner::POSITION)
        .limit(1)
        .one()
        .await?;
    Ok(last.map_or(0, |banner| banner.position.saturating_add(1)))
}

/// Banner của (vị trí, ngôn ngữ) theo thứ tự hiển thị.
async fn sorted(
    placement: &Placement,
    transaction: &TenantTx,
    locale: &str,
) -> Result<Vec<Banner>, Error> {
    transaction
        .find::<Banner>()
        .filter(Banner::PLACEMENT_ID.eq(placement.id))
        .filter(Banner::LOCALE.eq(locale.to_owned()))
        .order_asc(Banner::POSITION)
        .order_asc(Banner::ID)
        .all()
        .await
}

/// Link: rỗng (không có link), hay đúng luật đích chuyển hướng (`/…` trong site, `http(s)://…`); lưu dạng đã chuẩn hoá.
fn check_link(raw: &str, problems: &mut Vec<FieldError>) -> String {
    if raw.trim().is_empty() {
        return String::new();
    }
    match redirects_check::check_target(raw) {
        Ok(target) => target.url,
        Err(TargetProblem::Invalid) => {
            problems.push(FieldError::new(
                "link_url",
                "format",
                "must be a path starting with a single `/` or an `http://` / `https://` address, without spaces, `\\` or control characters",
            ));
            String::new()
        }
        Err(TargetProblem::TooLong) => {
            problems.push(
                FieldError::new("link_url", "length", "must be at most {max_bytes} bytes")
                    .with_param("max_bytes", URL_MAX_BYTES),
            );
            String::new()
        }
    }
}

fn locale_format() -> FieldError {
    FieldError::new("locale", "format", "must be a language code such as `vi` or `en-US`")
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("content.banner_not_found", "There is no banner `{id}`.").with_param("id", id)
}
