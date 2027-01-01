//! Các loại bản ghi của `content` mà core biết (`StartContext::resource_type`).
//!
//! - Khoá gắn file: nhờ chúng `GET /files/{id}/usages` nêu được banner, tác giả, bài, chuyên mục nào đang dùng file, và
//!   `GET /files?attached_to=…` trả file của chúng.
//! - `content.entry`, `content.term`: trang hoạt động của bài, của chuyên mục / thẻ
//!   (`GET /kernel/records/{kind}/{id}/activity`). Event của chúng ghi dưới đúng hai khoá này, nên trang của ba khoá gắn file `content.entry_body`,
//!   `content.entry_seo`, `content.term_seo` luôn rỗng.
//!
//! Core cho người xem được bản ghi thấy tên, giờ, người làm của MỌI event dưới khoá của nó, không lọc theo quyền. Vì vậy event mà chỉ người có
//! quyền hẹp hơn `content.read` được biết phải mang khoá khác, không khai ở đây (`restrictions_events.rs`).
//!
//! Core không kiểm lại sau câu trả lời ở đây, nên mỗi loại lọc đúng như danh sách của nó: phạm vi `content.read` của người gọi, kể
//! cả đơn vị mà API key bị gắn. Bản nháp và bài đang bị ẩn vì lý do pháp lý vẫn có tên, vì `GET /entries` cũng kể chúng.
//! Không được xem, không có, đã xoá, ID sai dạng: vắng như nhau, không bao giờ là lỗi.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::module::StartContext;
use autoxide_kernel::resource::{Resource, ResourceResolver};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::authors::Author;
use crate::banners::Banner;
use crate::config::LocaleResolver;
use crate::entity::EntryListing;
use crate::permissions::CONTENT_READ;
use crate::placements::Placement;
use crate::service::NO_OWNER;
use crate::terms_model::{Term, TermName};
use crate::{banners_images, held_files, seo, terms_seo};

/// Khoá mà event của bài / trang (`events::subject`) và của chuyên mục / thẻ (`terms::term_subject`) ghi vào.
const ENTRY_KIND: &str = "content.entry";
const TERM_KIND: &str = "content.term";

pub(crate) fn start(context: &mut StartContext<'_>, locales: &LocaleResolver) -> Result<(), Error> {
    context.resource_type(banners_images::RECORD_KIND, Arc::new(Banners))?;
    context.resource_type(held_files::AUTHOR_KIND, Arc::new(Authors))?;
    // Ảnh thân bài và ảnh SEO gắn dưới hai khoá, nhưng cùng là một bài.
    context.resource_type(held_files::BODY_KIND, Arc::new(Entries))?;
    context.resource_type(seo::RECORD_KIND, Arc::new(Entries))?;
    context.resource_type(terms_seo::RECORD_KIND, Arc::new(Terms(locales.clone())))?;
    context.resource_type(ENTRY_KIND, Arc::new(Entries))?;
    context.resource_type(TERM_KIND, Arc::new(Terms(locales.clone())))
}

/// ID do người gọi gõ: sai dạng thì bỏ qua như bản ghi không có.
fn parsed(ids: &[String]) -> Vec<Uuid> {
    ids.iter().filter_map(|id| id.parse().ok()).collect()
}

fn named(rows: Vec<(Uuid, String)>) -> HashMap<String, Resource> {
    rows.into_iter().map(|(id, title)| (id.to_string(), Resource::new(title))).collect()
}

struct Banners;

#[autoxide_kernel::async_trait]
impl ResourceResolver for Banners {
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        _language: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        // Banner không mang nút: nút là của vị trí chứa nó.
        let no_owner: Option<Col<Placement, Uuid>> = None;
        let Ok(allowed) = caller.scope(&CONTENT_READ, Placement::ORG_ID, no_owner) else {
            return Ok(HashMap::new());
        };
        let read = tenant.db().read_latest();
        let places = read.sub(Placement::ID).filter(allowed);
        let found = read
            .find::<Banner>()
            .filter(Banner::ID.is_in(parsed(ids)))
            .filter(Banner::PLACEMENT_ID.exists_in(places, Placement::ID));
        Ok(named(found.select((Banner::ID, Banner::TITLE)).all().await?))
    }
}

/// Tên là bút danh ghi trong hồ sơ, như danh sách tác giả, không phải tên của tài khoản liên kết.
struct Authors;

#[autoxide_kernel::async_trait]
impl ResourceResolver for Authors {
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        _language: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        let no_owner: Option<Col<Author, Uuid>> = None;
        let Ok(allowed) = caller.scope(&CONTENT_READ, Author::ORG_ID, no_owner) else {
            return Ok(HashMap::new());
        };
        let read = tenant.db().read_latest();
        let found = read.find::<Author>().filter(allowed).filter(Author::ID.is_in(parsed(ids)));
        Ok(named(found.select((Author::ID, Author::NAME)).all().await?))
    }
}

/// Mỗi bài chỉ có một ngôn ngữ (bản dịch là bài khác), nên tên không theo ngôn ngữ của người gọi.
struct Entries;

#[autoxide_kernel::async_trait]
impl ResourceResolver for Entries {
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        _language: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        let Ok(allowed) = caller.scope(&CONTENT_READ, EntryListing::ORG_ID, NO_OWNER) else {
            return Ok(HashMap::new());
        };
        let read = tenant.db().read_latest();
        let found =
            read.find::<EntryListing>().filter(allowed).filter(EntryListing::ID.is_in(parsed(ids)));
        Ok(named(found.select((EntryListing::ID, EntryListing::TITLE)).all().await?))
    }
}

/// Tên của chuyên mục / thẻ bằng ngôn ngữ của người gọi; không có thì ngôn ngữ mặc định của khách, rồi ngôn ngữ đầu tiên nó có.
struct Terms(LocaleResolver);

#[autoxide_kernel::async_trait]
impl ResourceResolver for Terms {
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        language: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        let no_owner: Option<Col<Term, Uuid>> = None;
        let Ok(allowed) = caller.scope(&CONTENT_READ, Term::ORG_ID, no_owner) else {
            return Ok(HashMap::new());
        };
        let locales = self.0.for_tenant(tenant).await?;
        let read = tenant.db().read_latest();
        let terms = read.sub(Term::ID).filter(allowed);
        // Nút nằm ở chuyên mục, tên nằm ở bảng chữ: một câu đọc tên của những chuyên mục người gọi xem được.
        let names = read
            .find::<TermName>()
            .filter(TermName::TERM_ID.is_in(parsed(ids)))
            .filter(TermName::TERM_ID.exists_in(terms, Term::ID))
            .select((TermName::TERM_ID, TermName::LOCALE, TermName::NAME));
        let rank = |locale: &str| {
            if locale.eq_ignore_ascii_case(language.tag()) {
                0
            } else if Language::from_tag(locale) == Some(language) {
                1 // `en-US` cho người đọc tiếng Anh.
            } else if locale == locales.default_locale() {
                2
            } else {
                3
            }
        };
        let mut best: HashMap<Uuid, ((u8, String), String)> = HashMap::new();
        for (id, locale, name) in names.all().await? {
            let key = (rank(&locale), locale);
            if best.get(&id).is_none_or(|(known, _)| key < *known) {
                best.insert(id, (key, name));
            }
        }
        Ok(named(best.into_iter().map(|(id, (_, name))| (id, name)).collect()))
    }
}
