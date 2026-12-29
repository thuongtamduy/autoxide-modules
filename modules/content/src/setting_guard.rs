//! Kiểm ngôn ngữ và địa chỉ của các website lúc lưu cài đặt (`SettingGuard` của core): core kiểm từng giá trị, còn ở đây thấy cả bộ và dữ
//! liệu của khách. Từ chối (không lưu gì) khi lệnh làm hai tiền tố trùng nhau, trùng một ngôn ngữ, trùng tiền tố của module khác, trùng một
//! trang đang đăng, để thứ khác hiện ra ở địa chỉ của mục đang bị ẩn vì lý do pháp lý (`restrictions_hold.rs`), website dùng ngôn ngữ khách chưa bật, hay ngôn ngữ mặc định ra ngoài danh sách.
//!
//! - Chỉ từ chối điều lệnh này làm hỏng (`modules_common::settings::introduced`).
//! - **Vẫn phải chịu được bộ sai lúc chạy** (`addresses.rs`): cấu hình của chương trình đổi, khách được tách / gộp, hay một trang được đăng đúng
//!   lúc cài đặt đang lưu thì không đi qua đây.
//! - Bản nháp nằm ở tiền tố thì không cản: lệnh đăng từ chối nó (`publish.rs`). Người đổi cài đặt có thể không đọc được nó, nên cũng không nói;
//!   `POST /addresses/check` nói với người đọc được.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{ProposedSetting, SettingGuard, TenantContext, TenantSetting};
use uuid::Uuid;

use crate::addresses::{self, AddressBook, Prefixes};
use crate::addresses_view::{all_of, not_enabled, page_there, problem_error};
use crate::config::{self, Config, LocaleResolver};
use crate::neighbours::{self, Taken, WeakNeighbours};
use crate::public::PublishedListing;
use crate::restrictions_hold;
use crate::scope;
use crate::service::EntryKind;
use crate::sites::TENANT_SITES;

pub(crate) struct Guard {
    pub config: Config,
    pub prefixes: Prefixes,
    pub neighbours: WeakNeighbours,
}

/// Mọi cài đặt quyết định ngôn ngữ và địa chỉ của website.
fn own() -> Vec<TenantSetting> {
    let mut own = config::tenant_settings().to_vec();
    own.extend(addresses::tenant_settings());
    own.push(TENANT_SITES);
    own
}

#[autoxide_kernel::async_trait]
impl SettingGuard for Guard {
    fn settings(&self) -> Vec<&'static str> {
        own().iter().map(TenantSetting::name).collect()
    }

    async fn check(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        proposed: &ProposedSetting<'_>,
    ) -> Result<(), Error> {
        let (before, after) = modules_common::settings::around(proposed, &own());
        let old = LocaleResolver::new(self.config.clone(), Some(before.clone()));
        let new = LocaleResolver::new(self.config.clone(), Some(after.clone()));
        if let Some(locale) = new.unlisted_default(tenant).await?
            && old.unlisted_default(tenant).await?.as_ref() != Some(&locale)
        {
            return Err(default_not_listed(&locale));
        }
        let old = AddressBook::new(old, self.prefixes.clone(), Some(before));
        let new = AddressBook::new(new, self.prefixes.clone(), Some(after));
        restrictions_hold::ensure_mounts(transaction, tenant, &old, &new).await?;
        // Tắt một ngôn ngữ của cả khách mà website còn khai nó thì được: website thôi phục vụ ngôn ngữ đó.
        let sites = proposed.name() == TENANT_SITES.name();
        let taken = self.neighbours.get()?.taken(tenant).await?;
        let after = problems(transaction, tenant, &new, &taken, sites).await?;
        if after.is_empty() {
            return Ok(());
        }
        let before = problems(transaction, tenant, &old, &taken, sites).await?;
        modules_common::settings::introduced(&before, after).map_or(Ok(()), Err)
    }
}

/// Mọi chỗ sai của bộ cài đặt mà `book` đọc, ở cả khách và ở từng website.
async fn problems(
    transaction: &TenantTx,
    tenant: &TenantContext,
    book: &AddressBook,
    taken: &[Taken],
    languages: bool,
) -> Result<Vec<Error>, Error> {
    let locales = book.locales().for_tenant(tenant).await?;
    let settled = book.tenant_prefixes(tenant, &locales).await?;
    let mut problems: Vec<Error> = settled.problem.iter().map(problem_error).collect();
    let base = addresses::Address { prefixes: settled.prefixes, locales };
    let mut websites = vec![(None, addresses::tenant_unit(tenant), all_of(&base.prefixes))];
    for site in book.declared(tenant, &base).await? {
        problems.extend(site.problem.iter().map(problem_error));
        if languages {
            problems.extend(not_enabled(&site.entry.locales(), &base.locales));
        }
        websites.push((Some(site.key), site.entry.org_id, all_of(&site.address.prefixes)));
    }
    let mut paths: Vec<String> = websites
        .iter()
        .flat_map(|(.., own)| own)
        .filter(|path| !path.is_empty())
        .cloned()
        .collect();
    paths.sort_unstable();
    paths.dedup();
    let pages: Vec<(String, Uuid, Uuid)> = transaction
        .find::<PublishedListing>()
        .filter(PublishedListing::KIND.eq(EntryKind::Page.as_str().to_owned()))
        .filter(PublishedListing::PATH.is_in(paths))
        .select((PublishedListing::PATH, PublishedListing::ENTRY_ID, PublishedListing::ORG_ID))
        .all()
        .await?;
    for (site, org, own) in &websites {
        // Website chưa có trong sổ của module kia (đang khai lần đầu) thì theo tiền tố chung của khách.
        let known = taken.iter().any(|one| one.site == *site);
        let at = site.as_deref().filter(|_| known);
        problems.extend(neighbours::check_prefixes(taken, at, own).err());
        if !pages.iter().any(|(path, ..)| own.contains(path)) {
            continue;
        }
        let units = scope::chain(transaction, tenant, *org).await?;
        let here = pages.iter().filter(|(path, _, unit)| {
            own.contains(path) && (site.is_none() || units.contains(unit))
        });
        problems.extend(here.map(|(path, id, _)| page_there(path, Some(*id))));
    }
    Ok(problems)
}

fn default_not_listed(locale: &str) -> Error {
    Error::validation(vec![
        FieldError::new(
            "value",
            "one_of",
            "the default language `{locale}` must be one of the languages: change the other of the settings \
             `content.locales` and `content.default_locale` first",
        )
        .with_param("locale", locale),
    ])
}
