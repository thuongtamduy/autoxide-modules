//! Địa chỉ của module khác trên cùng website (`content::api::AddressOwner`): `catalog` đặt sản phẩm ở `/san-pham/…`, nên trang của
//! `content` không được ở `/san-pham`, và tiền tố của `content` không được là nó.
//!
//! Module kia tự đăng ký lúc khởi động (`Content::keep_addresses`) nên `content` không phụ thuộc nó. Không lưu gì: mỗi lần chọn địa chỉ
//! thì hỏi tiền tố ĐANG dùng; lưu cài đặt cũng hỏi (`setting_guard.rs`). Đăng trang không khoá chung được với lệnh lưu cài đặt, nên hai lệnh
//! cùng lúc vẫn có thể cùng qua. Khi đó trang đang đăng thắng: module kia hỏi `Content::pages_at` mỗi lần
//! dựng địa chỉ và không dùng tiền tố đã có trang. Không lúc nào hai thứ cùng hiện ở một địa chỉ.

use std::sync::{Arc, PoisonError, RwLock, Weak};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AcceptedBy, Queries, Tenant};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::api::{AddressOwner, PageAt, prefixes_clash};
use crate::entity::EntryListing;
use crate::permissions::CONTENT_READ;
use crate::public::PublishedListing;
use crate::scope;
use crate::service::EntryKind;

/// Sổ các module có địa chỉ riêng; bản sao nào cũng là cùng một sổ.
#[derive(Clone, Default)]
pub(crate) struct Neighbours(Arc<RwLock<Vec<Arc<dyn AddressOwner>>>>);

/// Sổ đó, cho bên không được giữ nó sống ([`Neighbours::weak`]).
#[derive(Clone)]
pub(crate) struct WeakNeighbours(Weak<RwLock<Vec<Arc<dyn AddressOwner>>>>);

impl WeakNeighbours {
    /// Sổ, khi `content` còn chạy.
    pub(crate) fn get(&self) -> Result<Neighbours, Error> {
        let known = self.0.upgrade().map(Neighbours);
        known.ok_or_else(|| Error::internal("`content` has stopped"))
    }
}

/// Tiền tố một module khác đang dùng ở một website (`None`: chung của khách).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Taken {
    pub module: &'static str,
    pub site: Option<String>,
    pub prefix: String,
}

impl Neighbours {
    /// Dịch vụ cài đặt của core giữ `SettingGuard` của module này, còn các module trong sổ giữ dịch vụ cài đặt: guard mà giữ sổ bằng `Arc` thì cả vòng, và mọi kết nối database của nó, không bao giờ được giải phóng.
    pub(crate) fn weak(&self) -> WeakNeighbours {
        WeakNeighbours(Arc::downgrade(&self.0))
    }

    pub(crate) fn add(&self, owner: Arc<dyn AddressOwner>) {
        self.0.write().unwrap_or_else(PoisonError::into_inner).push(owner);
    }

    /// Mã ngôn ngữ của các module khác. Đọc cài đặt: gọi ngoài transaction.
    pub(crate) async fn locales(&self, tenant: &TenantContext) -> Result<Vec<String>, Error> {
        let owners = self.0.read().unwrap_or_else(PoisonError::into_inner).clone();
        let mut locales = Vec::new();
        for owner in owners {
            locales.extend(owner.locales(tenant).await?);
        }
        Ok(locales)
    }

    /// Mọi tiền tố của các module khác. Đọc cài đặt: gọi ngoài transaction.
    pub(crate) async fn taken(&self, tenant: &TenantContext) -> Result<Vec<Taken>, Error> {
        // Chép ra khỏi khoá trước khi `await`: không giữ khoá đồng bộ qua một lần chờ.
        let owners = self.0.read().unwrap_or_else(PoisonError::into_inner).clone();
        let mut taken = Vec::new();
        for owner in owners {
            let module = owner.module();
            let own = owner.prefixes(tenant).await?.into_iter();
            taken.extend(own.map(|one| Taken { module, site: one.site, prefix: one.prefix }));
        }
        Ok(taken)
    }
}

/// `path` ở đúng một tiền tố của module khác, hay dưới nó: 422 `content.path_in_module`. Xét mọi website của khách, như tiền tố của chính
/// `content`.
pub(crate) fn check_path(taken: &[Taken], path: &str) -> Result<(), Error> {
    let inside = |prefix: &str| {
        path.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    match taken.iter().find(|one| inside(&one.prefix)) {
        Some(one) => Err(path_in_module(path, one)),
        None => Ok(()),
    }
}

/// Tiền tố muốn đặt ở website `site` đụng tiền tố của module khác ở đó: 422 `content.prefix_in_module`.
pub(crate) fn check_prefixes(
    taken: &[Taken],
    site: Option<&str>,
    prefixes: &[String],
) -> Result<(), Error> {
    let here = taken.iter().filter(|one| one.site.as_deref() == site);
    for one in here {
        if let Some(prefix) = prefixes.iter().find(|own| prefixes_clash(own, &one.prefix)) {
            return Err(Error::new(
                ErrorKind::Validation,
                "content.prefix_in_module",
                "The module `{module}` puts its pages at `{taken}` on this website, so `{prefix}` cannot be used here: choose \
                 another prefix, or change the one of `{module}` first.",
            )
            .with_param("module", one.module)
            .with_param("taken", &one.prefix)
            .with_param("prefix", prefix));
        }
    }
    Ok(())
}

fn path_in_module(path: &str, taken: &Taken) -> Error {
    Error::new(
        ErrorKind::Validation,
        "content.path_in_module",
        "The address `{path}` belongs to `{prefix}`, where the module `{module}` puts its pages on a website of this tenant: \
         choose another slug, or change that prefix in the settings of `{module}` first.",
    )
    .with_param("path", path)
    .with_param("prefix", &taken.prefix)
    .with_param("module", taken.module)
    .with_field(FieldError::new(
        "slug",
        "prefix",
        "must not be an address prefix of the website",
    ))
}

/// Trang ở đúng một địa chỉ trong `paths`: bản đang đăng ở các ngôn ngữ `locales` khách đang bật (một câu, theo index địa chỉ), và bản
/// nháp ở mọi ngôn ngữ mà `drafts_of` đọc được (thêm một câu). Trang đang bị ẩn vì pháp lý vẫn tính: địa chỉ của nó trả 451.
pub(crate) async fn pages_at(
    tenant: &TenantContext,
    locales: &[String],
    paths: &[String],
    drafts_of: Option<&Principal>,
) -> Result<Vec<PageAt>, Error> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut found;
    if let Some(principal) = drafts_of {
        let read = tenant.db().read_latest();
        found = published_at(&read, locales, paths).await?;
        // Lọc thêm theo slug để dùng index slug: cột `path` của bản nháp không có index.
        let slugs = paths.iter().filter_map(|path| path.rsplit('/').next().map(str::to_owned));
        let rows: Vec<(String, Uuid)> = read
            .find::<EntryListing>()
            .filter(EntryListing::KIND.eq(EntryKind::Page.as_str().to_owned()))
            .filter(EntryListing::SLUG.is_in(slugs))
            .filter(EntryListing::PATH.is_in(paths.to_vec()))
            .select((EntryListing::PATH, EntryListing::ORG_ID))
            .all()
            .await?;
        for (path, unit) in rows {
            if scope::allows(principal, &read, &CONTENT_READ, unit).await? {
                found.push((path, unit));
            }
        }
    } else {
        found = published_at(&tenant.db().read(), locales, paths).await?;
    }
    found.sort_unstable();
    found.dedup();
    Ok(found.into_iter().map(|(path, org_id)| PageAt { path, org_id }).collect())
}

// Chung cho bản sao (đọc công khai) và database chính (dữ liệu dẫn tới ghi): hai loại handle là hai kiểu khác nhau.
async fn published_at<D: Queries + Sync>(
    db: &D,
    locales: &[String],
    paths: &[String],
) -> Result<Vec<(String, Uuid)>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    db.find::<PublishedListing>()
        .filter(PublishedListing::KIND.eq(EntryKind::Page.as_str().to_owned()))
        .filter(PublishedListing::LOCALE.is_in(locales.to_vec()))
        .filter(PublishedListing::PATH.is_in(paths.to_vec()))
        .select((PublishedListing::PATH, PublishedListing::ORG_ID))
        .all()
        .await
}
