//! Module `content`: posts and pages of a website. API only; the admin screens and the website call it.
//!
//! A module crate shows two things to the outside: `pub mod api` (what other modules may use) and `pub fn module()`
//! (for the server). Everything else stays private.

mod addresses;
mod addresses_http;
mod addresses_view;
mod ai_label;
pub mod api;
mod authors;
mod authors_erased;
mod authors_http;
mod banners;
mod banners_events;
mod banners_http;
mod banners_images;
mod banners_public;
mod body;
mod canonical;
mod closing;
mod config;
mod entity;
mod entries_write;
mod events;
mod feed;
mod figures;
mod find;
mod held_files;
mod http;
mod images;
mod migration;
mod moderation;
mod moved_units;
mod neighbours;
mod notice;
mod people;
mod permissions;
mod placements;
mod placements_http;
mod prefix_history;
mod preview;
mod preview_http;
mod public;
mod public_http;
mod public_load;
mod public_resolve;
mod public_resolve_http;
mod publish;
mod publish_http;
mod publish_own;
#[cfg(test)]
mod publish_own_tests;
mod record_images;
mod redirects;
mod redirects_auto;
mod redirects_chain;
mod redirects_check;
mod redirects_http;
mod relocation;
mod relocation_check;
mod relocation_images;
mod restrictions;
mod restrictions_clean;
mod restrictions_events;
mod restrictions_hold;
mod restrictions_http;
mod restrictions_images;
mod restrictions_view;
mod review;
mod review_http;
mod revisions;
mod revisions_http;
mod schedules;
mod schedules_events;
mod schedules_http;
mod schedules_run;
mod scope;
mod search;
mod seo;
mod seo_http;
mod seo_images;
mod service;
mod service_check;
mod setting_guard;
mod sheets;
mod site;
mod site_http;
mod sitemap;
mod sitemap_terms;
#[cfg(test)]
mod sitemap_terms_tests;
mod sites;
mod slug;
mod split_mark;
mod terms;
mod terms_check;
mod terms_http;
mod terms_model;
mod terms_moved;
mod terms_read;
mod terms_seo;
mod terms_seo_http;
mod terms_write;
mod text_check;
mod tools;
mod tools_authors;
mod tools_history;
mod tools_links;
mod tools_manage;
mod transfer;
mod transfer_http;
mod translations;
mod translations_http;
mod tree;
mod tree_http;
mod twin_id;
mod xml;

#[cfg(test)]
mod address_drafts_tests;
#[cfg(test)]
mod address_prefix_tests;
#[cfg(test)]
mod address_tests;
#[cfg(test)]
mod ai_label_tests;
#[cfg(test)]
mod ai_notice_tests;
#[cfg(test)]
mod api_tests;
#[cfg(test)]
mod authors_tests;
#[cfg(test)]
mod banners_mobile_tests;
#[cfg(test)]
mod banners_public_tests;
#[cfg(test)]
mod banners_tests;
#[cfg(test)]
mod canonical_tests;
#[cfg(test)]
mod closing_tests;
#[cfg(test)]
mod find_tests;
#[cfg(test)]
mod held_files_tests;
#[cfg(test)]
mod images_tests;
#[cfg(test)]
mod live_label_tests;
#[cfg(test)]
mod migration_tests;
#[cfg(test)]
mod moved_units_tests;
#[cfg(test)]
mod notice_tests;
#[cfg(test)]
mod org_domain_tests;
#[cfg(test)]
mod org_public_tests;
#[cfg(test)]
mod org_tests;
#[cfg(test)]
mod people_tests;
#[cfg(test)]
mod preview_tests;
#[cfg(test)]
mod public_list_tests;
#[cfg(test)]
mod public_tests;
#[cfg(test)]
mod publish_tests;
#[cfg(test)]
mod redirects_auto_tests;
#[cfg(test)]
mod redirects_language_tests;
#[cfg(test)]
mod redirects_scope_tests;
#[cfg(test)]
mod redirects_tests;
#[cfg(test)]
mod relocation_images_tests;
#[cfg(test)]
mod relocation_rounds_tests;
#[cfg(test)]
mod relocation_shared_tests;
#[cfg(test)]
mod relocation_tests;
#[cfg(test)]
mod restrictions_hold_tests;
#[cfg(test)]
mod restrictions_public_tests;
#[cfg(test)]
mod restrictions_sites_tests;
#[cfg(test)]
mod restrictions_terms_tests;
#[cfg(test)]
mod restrictions_tests;
#[cfg(test)]
mod restrictions_text_tests;
#[cfg(test)]
mod review_tests;
#[cfg(test)]
mod revisions_restore_tests;
#[cfg(test)]
mod revisions_seo_tests;
#[cfg(test)]
mod revisions_tests;
#[cfg(test)]
mod schedules_run_tests;
#[cfg(test)]
mod schedules_stuck_tests;
#[cfg(test)]
mod schedules_tests;
#[cfg(test)]
mod search_tests;
#[cfg(test)]
mod seo_tests;
#[cfg(test)]
mod site_locale_tests;
#[cfg(test)]
mod sitemap_tests;
#[cfg(test)]
mod slug_swap_tests;
#[cfg(test)]
mod support_tests;
#[cfg(test)]
mod terms_live_tests;
#[cfg(test)]
mod terms_locale_tests;
#[cfg(test)]
mod terms_read_tests;
#[cfg(test)]
mod terms_seo_tests;
#[cfg(test)]
mod terms_tests;
#[cfg(test)]
mod terms_tree_public_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tools_authors_tests;
#[cfg(test)]
mod tools_manage_tests;
#[cfg(test)]
mod tools_tests;
#[cfg(test)]
mod tools_tree_tests;
#[cfg(test)]
mod transfer_tests;
#[cfg(test)]
mod translations_tests;
#[cfg(test)]
mod tree_limit_tests;
#[cfg(test)]
mod tree_tests;

use std::sync::Arc;

use autoxide_files::api::RecordFiles;
use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{Job as _, JobRegistration};
use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, PersonalData, RetentionPolicy, SubjectData};
use autoxide_kernel::tenancy::SettingGuard;
use autoxide_kernel::unstable::content::ContentSource;
use autoxide_kernel::unstable::tenancy::RelocationCheck;

use crate::addresses::AddressBook;
use crate::addresses_view::AddressViews;
use crate::authors::AuthorService;
use crate::closing::Closer;
use crate::config::{Config, LocaleResolver};
use crate::held_files::HeldFiles;
use crate::people::People;
use crate::record_images::RecordImages;
use crate::redirects::RedirectService;
use crate::service::EntryService;
use crate::terms::TermService;

/// The `content` module, for a server to register: `Autoxide::new().module(content::module)`.
pub fn module() -> impl Module {
    ContentModule {
        config: Config::default(),
        preview: preview::PreviewConfig::default(),
        revisions_keep: revisions::KEEP_DEFAULT,
        restriction_text_months: api::RESTRICTION_TEXT_MONTHS,
        prefixes: addresses::Prefixes::default(),
        site: site::SiteConfig::default(),
    }
}

struct ContentModule {
    /// Cấu hình chung của chương trình: đọc ở `configure`, dùng ở `start`.
    config: Config,
    /// Cấu hình xem trước bản nháp (secret ký token, hạn token).
    preview: preview::PreviewConfig,
    /// Số phiên bản giữ mỗi mục (`APP_CONTENT_REVISIONS_KEEP`); khách đặt riêng được.
    revisions_keep: u32,
    /// Số tháng giữ chữ tự do của lệnh ẩn đã gỡ (`APP_CONTENT_RESTRICTION_TEXT_MONTHS`).
    restriction_text_months: u32,
    /// Tiền tố địa chỉ của bài viết, chuyên mục, thẻ (`APP_CONTENT_POST_PREFIX`…); khách và website đặt riêng được.
    prefixes: addresses::Prefixes,
    /// Địa chỉ, tên website và số bài của feed (`APP_CONTENT_SITE_URL`…); khách đặt riêng được.
    site: site::SiteConfig,
}

/// Trang mô tả mã lỗi của module (`ERRORS.md`, mỗi mã một anchor): `type` của lỗi `content.…` trỏ tới đây.
const ERROR_DOCS: &str =
    "https://github.com/thuongtamduy/autoxide-modules/blob/main/modules/content/ERRORS.md";

// Hợp đồng module: `manifest` khai mọi thứ biết trước khi server chạy (kernel có thể gọi nhiều lần, nên phải rẻ);
// `start` dựng service và đăng ký thứ cần nó (route, tool MCP, event, trait cho module khác).
impl Module for ContentModule {
    fn manifest(&self) -> Manifest {
        // Tên là tiền tố của mọi thứ module sở hữu: bảng (`content_…`), route (`/api/v1/content`), permission,
        // event, mã lỗi, tool MCP (`content.…`).
        Manifest::new("content", "Content: posts and pages of a website.")
            // `auth` phát event "tài khoản bị xoá" mà module này nghe. `files` (ảnh SEO, `seo.rs`) dùng "nếu có"
            // (`require().ok()`), nên không khai ở đây; server đăng ký module chính thức của core trước module của repo.
            .depends_on(["auth"])
            .optional::<dyn autoxide_notifications::api::Notifier>()
            .migrations(migration::all)
            // Bảng đi theo thế nào khi tách / gộp khách.
            .relocation(relocation::relocation())
            .after_missed_events(relocation_check::CATCH_UP)
            .records([
                RecordInfo::of::<entity::Entry>(),
                RecordInfo::of::<entity::EntryListing>(),
                RecordInfo::of::<publish::Published>(),
                RecordInfo::of::<public::PublishedListing>(),
                RecordInfo::of::<authors::Author>(),
                RecordInfo::of::<authors::EntryAuthor>(),
                RecordInfo::of::<authors_erased::ErasedAuthor>(),
                RecordInfo::of::<split_mark::SplitMark>(),
                RecordInfo::of::<terms_model::Term>(),
                RecordInfo::of::<terms_model::TermText>(),
                RecordInfo::of::<terms_model::TermName>(),
                RecordInfo::of::<terms_seo::TermSeoRow>(),
                RecordInfo::of::<terms_model::EntryTerm>(),
                RecordInfo::of::<terms_model::TermLock>(),
                RecordInfo::of::<redirects::Redirect>(),
                RecordInfo::of::<redirects::RedirectLock>(),
                RecordInfo::of::<prefix_history::UsedPrefix>(),
                RecordInfo::of::<tree::PageLock>(),
                RecordInfo::of::<revisions::Revision>(),
                RecordInfo::of::<revisions::RevisionListing>(),
                RecordInfo::of::<schedules::Schedule>(),
                RecordInfo::of::<translations::EntryGroup>(),
                RecordInfo::of::<seo::SeoRow>(),
                RecordInfo::of::<ai_label::EntryAi>(),
                RecordInfo::of::<placements::Placement>(),
                RecordInfo::of::<banners::Banner>(),
                RecordInfo::of::<restrictions::Restriction>(),
                RecordInfo::of::<restrictions::RestrictionContent>(),
            ])
            .tenant_settings(config::tenant_settings())
            .tenant_settings(revisions::tenant_settings())
            .tenant_settings(addresses::tenant_settings())
            .tenant_settings(site::tenant_settings())
            .tenant_settings([sites::TENANT_SITES])
            .permissions(permissions::all())
            .events(events::all().into_iter().chain(authors::events()))
            .events(terms::events())
            .events(terms_seo::events())
            .events(publish::events())
            .events(redirects::events())
            .events(tree::events())
            .events(transfer::events())
            .events(schedules::events())
            .events(translations::events())
            .events(seo::events())
            .events(review::events())
            .events(restrictions_events::events())
            .schedules([restrictions_clean::schedule()])
            .cross_tenant([restrictions_clean::SWEEP])
            .events(placements::events().into_iter().chain(banners_events::events()))
            .translation("vi", include_str!("../locales/vi.json"))
            .error_docs(ERROR_DOCS)
            .exporters(sheets::EXPORTERS)
            .unstable(|unstable| {
                let (kinds, fields) = (moderation::KINDS, moderation::FIELDS);
                unstable.content(kinds.iter().copied(), fields.iter().copied())
            })
            // Hồ sơ tác giả là dữ liệu cá nhân (tên, giới thiệu, ảnh, tài khoản liên kết): khai loại và thời hạn lưu để
            // bản xuất dữ liệu và danh mục lưu trữ của kernel nói đúng.
            .retention([RetentionPolicy::new(
                "content.authors",
                "Author profiles (name, biography, id of the photo, linked account): kept until a content editor \
                 deletes them; a profile linked to a user account is deleted when that account is deleted. Of a \
                 profile erased at the request of its person only its random id is kept, so that merging a tenant that \
                 still holds a copy does not bring it back. The photo \
                 itself is a file of the `files` module: with the profile it stops being public, unless another record \
                 shows it, and one uploaded by someone else stays there until it is deleted.",
                DataCategory::Basic,
                Keep::UntilDeleted,
            )])
            .retention([RetentionPolicy::new(
                "content.entries",
                "Posts and pages with the account that created each, the schedules set for them with the account that \
                 set each, and review requests with the account that sent each: kept until the entry is deleted; the \
                 account is removed from them, and its waiting schedules fail, when it is deleted.",
                DataCategory::Basic,
                Keep::UntilDeleted,
            )])
            // Phiên bản bài chỉ giữ ID người lưu (bỏ khi tài khoản bị xoá); khai để danh mục lưu trữ nói đúng thời hạn.
            .retention([RetentionPolicy::new(
                "content.revisions",
                "Saved versions of posts and pages, with the account that saved each: the newest ones of each entry \
                 are kept (`APP_CONTENT_REVISIONS_KEEP`, default 50), deleted with the entry; the account is \
                 removed from them when it is deleted.",
                DataCategory::Basic,
                Keep::UntilDeleted,
            )])
            // Luật bắt giữ dấu vết xử lý (ai, lúc nào, căn cứ, bản gốc): ID người làm ở lại cả khi tài khoản đã xoá.
            .retention([RetentionPolicy::new(
                "content.restrictions",
                "Legal restrictions of posts and pages: the request, the legal basis, the original content, and the \
                 accounts that hid it and showed it again. A legal record: the law wants it kept for at least \
                 12 months, this program keeps it until 24 months after the restriction is lifted, also after such an \
                 account or the entry is deleted. Its free text (basis, reference, note, reasons), which may name the \
                 person who complained, is not erased on request either: it erases itself as many months after the \
                 restriction is lifted as `APP_CONTENT_RESTRICTION_TEXT_MONTHS` says, 12 to 24 (12 by default).",
                DataCategory::Basic,
                Keep::UntilDeleted,
            )])
    }

    // `configure` chạy trước `start`: biến cấu hình sai thì khởi động báo nêu tên biến.
    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Config::read(reader)?;
        self.preview = preview::PreviewConfig::read(reader)?;
        self.revisions_keep = revisions::read_keep(reader)?;
        self.restriction_text_months = restrictions_clean::read_text_months(reader)?;
        self.prefixes = addresses::Prefixes::read(reader, self.config.server())?;
        self.site = site::SiteConfig::read(reader)?;
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        // `context.kernel()?` trao một handle của kernel; kiểu service cần (`Outbox`) cho compiler biết handle nào.
        // Cài đặt theo khách do kernel công bố; thiếu (chương trình rút gọn) thì chỉ dùng cấu hình chung.
        let settings = context.require::<dyn autoxide_kernel::tenancy::TenantSettings>().ok();
        let locales = LocaleResolver::new(self.config.clone(), settings.clone());
        // `moderation` dùng "nếu có": không cài thì không ai đọc phần khai này.
        let declared = Arc::new(moderation::Declared { locales: locales.clone() });
        context.contribute::<dyn ContentSource>(declared)?;
        // Quy ước địa chỉ của các website: ngôn ngữ và tiền tố của bài viết, chuyên mục, thẻ.
        let book = AddressBook::new(locales, self.prefixes.clone(), settings.clone());
        // Tiền tố vừa đổi: nhớ lại để địa chỉ cũ chuyển hướng, cả khi gói của khách đang chỉ đọc.
        let history = Arc::new(prefix_history::PrefixHistory(book.clone()));
        let history = Subscription::new(prefix_history::SETTING_CHANGED, history);
        context.subscribe(history.allowed_while_read_only())?;
        // Website theo `site=<khoá>` (cài đặt `content.sites`, C16): dùng chung cho mọi endpoint công khai và cho
        // module khác (`Content::site`).
        let sites = Arc::new(sites::SiteDirectory::new(settings.clone()));
        // Ảnh là file của module `files` (core). Thiếu `files` (chương trình rút gọn, test): việc đặt ảnh bị từ chối, đăng
        // bài không kiểm ảnh, endpoint công khai không có địa chỉ ảnh.
        let files = context.require::<dyn autoxide_files::api::Files>().ok();
        let attachments = context.require::<dyn autoxide_files::api::Attachments>().ok();
        // Bài bị xoá, lưu trữ hay ẩn thì ảnh của nó thôi mở được bằng địa chỉ riêng.
        let closer = Closer::new(RecordFiles::new(context));
        // `closing_tests.rs` xếp chồng hai lần đăng theo đúng thứ tự gây lỗi; qua REST thì thứ tự là ngẫu nhiên.
        #[cfg(test)]
        context.provide::<Closer>(Arc::new(closer.clone()))?;
        context.job(closing::job(closer.clone(), files.clone()))?;
        // Ảnh trong thân bài, ảnh tác giả thuộc website: giữ lại khi tài khoản người tải lên bị xoá.
        let held = HeldFiles::new(attachments.clone(), files.clone()).with_closer(closer.clone());
        // Địa chỉ các website: canonical trỏ chính mục đi theo địa chỉ của nó.
        let websites = Arc::new(canonical::Websites::new(
            book.clone(),
            site::SiteResolver::new(self.site.clone(), settings.clone()),
        ));
        context.contribute::<dyn SettingGuard>(Arc::new(setting_guard::Guard {
            config: self.config.clone(),
            prefixes: self.prefixes.clone(),
            neighbours: websites.neighbours().weak(),
        }))?;
        let views = AddressViews::new(book.clone(), websites.neighbours().clone());
        let views = Arc::new(views);
        context.routes(addresses_http::routes(views.clone()))?;
        context.tools(addresses_http::tools(&views))?;
        let service = Arc::new(
            EntryService::with_book(context.kernel()?, book.clone())
                .with_websites(websites.clone())
                .with_files(files.clone())
                .with_held(held.clone())
                .with_recheck(context.recheck())
                .with_sites(sites.clone()),
        );
        // Đối chiếu ảnh sau mỗi lần ghi chạy cả khi khách vừa thành chỉ đọc: event bị bỏ qua thì không giao lại, ảnh của thứ đã xoá
        // mở mãi.
        for event in service::watched_events() {
            let settle = Subscription::new(event, service.clone());
            context.subscribe(settle.allowed_while_read_only())?;
        }
        // Dữ liệu về người: tài khoản bị xoá (event của `auth`), xuất, yêu cầu của người không có tài khoản.
        let people = Arc::new(People::new(
            Some(context.kernel()?),
            held.clone(),
            self.restriction_text_months,
        ));
        context
            .subscribe(Subscription::new(autoxide_kernel::privacy::USER_DELETED, people.clone()))?;
        context.contribute::<dyn PersonalData>(people.clone())?;
        context.contribute::<dyn SubjectData>(people)?;
        notice::start(context)?;
        find::start(context)?;
        figures::start(context)?;
        let authors = Arc::new(AuthorService::new(context.kernel()?, held.clone()));
        for event in authors::watched_events() {
            let settle = Subscription::new(event, authors.clone());
            context.subscribe(settle.allowed_while_read_only())?;
        }
        let terms = Arc::new(
            TermService::new(context.kernel()?, book.clone()).with_websites(websites.clone()),
        );
        context.routes(http::routes(service.clone()))?;
        context.routes(publish_http::routes(service.clone()))?;
        context.routes(tree_http::routes(service.clone()))?;
        context.routes(transfer_http::routes(service.clone()))?;
        context.tools(transfer_http::tools(&service))?;
        context.job(revisions::PruneJob::registration(self.revisions_keep, settings.clone()))?;
        context.routes(schedules_http::routes(service.clone()))?;
        context.tools(schedules_http::tools(&service))?;
        context.job(schedules_run::RunScheduleJob::registration(service.clone()))?;
        context.routes(translations_http::routes(service.clone()))?;
        context.tools(translations_http::tools(&service))?;
        let previews = preview::PreviewService::new(self.preview.clone());
        let previews = Arc::new(previews);
        context.tools(tools_history::previews(&previews))?;
        context.routes(preview_http::routes(previews))?;
        context.routes(terms_http::routes(terms.clone()))?;
        context.routes(authors_http::routes(authors.clone()))?;
        context.tools(tools::all(&service))?;
        // Nhãn AI và gửi duyệt (`ai_label.rs`, `review.rs`).
        context.routes(review_http::routes(service.clone()))?;
        context.tools(review_http::tools(&service))?;
        // Ẩn vì lý do pháp lý (`restrictions.rs`).
        context.routes(restrictions_http::routes(service.clone()))?;
        context.tools(restrictions_http::tools(&service))?;
        context.job(JobRegistration::new(
            restrictions_clean::CLEAN,
            Arc::new(restrictions_clean::Clean { text_months: self.restriction_text_months }),
        ))?;
        context.tools(tools_history::restrictions(&service))?;
        context.tools(terms_http::tools(&terms))?;
        context.tools(tools_manage::terms(&terms))?;
        // Nhập / xuất file CSV.
        sheets::start(context, &service, &terms)?;
        // SEO của chuyên mục / thẻ, ảnh chia sẻ là file của `files`.
        let term_seo = Arc::new(terms_seo::TermSeoService::new(
            context.kernel()?,
            RecordImages::new(terms_seo::RECORD_KIND, files.clone(), attachments.clone())
                .with_closer(closer.clone()),
        ));
        // Gộp / tách khách: chuyên mục, tác giả hai khách cùng giữ một bản chép.
        context.contribute::<dyn RelocationCheck>(Arc::new(relocation_check::SharedRows))?;
        let tidy = Arc::new(relocation_check::AfterSplit);
        let split = Subscription::new(relocation_check::FINISHED, tidy.clone());
        context.subscribe(split.allowed_while_read_only())?;
        let missed = JobRegistration::new(relocation_check::CATCH_UP, tidy);
        context.job(missed)?;
        let merged = relocation_images::Settle { held, terms: term_seo.clone() };
        let merged = JobRegistration::new(relocation_images::SettleMerged::KIND, Arc::new(merged));
        context.job(merged.allowed_while_read_only())?;
        for event in terms_seo::watched_events() {
            let settle = Subscription::new(event, term_seo.clone());
            context.subscribe(settle.allowed_while_read_only())?;
        }
        context.routes(terms_seo_http::routes(term_seo.clone()))?;
        context.tools(terms_seo_http::tools(&term_seo))?;
        context.tools(tools_links::all(&terms, &authors))?;
        context.tools(tools_authors::all(&authors))?;
        let redirects = Arc::new(RedirectService::new(context.kernel()?, book.clone()));
        context.routes(redirects_http::routes(redirects.clone()))?;
        // Vị trí hiển thị và banner (ảnh là file của `files`, dùng "nếu có" như SEO), kèm endpoint công khai.
        let placements = Arc::new(placements::PlacementService::new(context.kernel()?));
        context.routes(placements_http::routes(placements.clone()))?;
        context.tools(placements_http::tools(&placements))?;
        let banners = Arc::new(banners::BannerService::new(
            context.kernel()?,
            LocaleResolver::new(self.config.clone(), settings.clone()),
            RecordImages::new(banners_images::RECORD_KIND, files.clone(), attachments.clone())
                .with_closer(closer.clone()),
        ));
        for event in banners_images::watched_events() {
            let settle = Subscription::new(event, banners.clone());
            context.subscribe(settle.allowed_while_read_only())?;
        }
        context.routes(banners_http::routes(banners.clone()))?;
        context.tools(banners_http::tools(&banners))?;
        let showing =
            banners_public::PublicBanners::new(book.clone(), sites.clone(), files.clone());
        context.routes(banners_public::routes(Arc::new(showing)))?;
        // Endpoint công khai cho website (không cần đăng nhập): chỉ đọc bản đã đăng.
        let public = Arc::new(public::PublicService::new(
            book.clone(),
            redirects.clone(),
            sites.clone(),
            files.clone(),
        ));
        context.routes(public_http::routes(public.clone()))?;
        context.routes(public_resolve_http::routes(public.clone()))?;
        // Sitemap và feed (XML) cho website: đọc qua `PublicService`, URL tuyệt đối theo `content.site_url`.
        let sites = || site::SiteResolver::new(self.site.clone(), settings.clone());
        context.routes(site_http::routes(Arc::new(site_http::SiteFiles {
            sitemap: sitemap::SitemapService::new(public.clone(), sites()),
            feed: feed::FeedService::new(public, sites()),
        })))?;
        context.tools(redirects_http::tools(&redirects))?;
        context.tools(tools_manage::redirects(&redirects))?;
        let seo = Arc::new(
            seo::SeoService::new(context.kernel()?, files, attachments)
                .with_websites(websites)
                .with_closer(closer),
        );
        for event in seo::watched_events() {
            let settle = Subscription::new(event, seo.clone());
            context.subscribe(settle.allowed_while_read_only())?;
        }
        context.routes(seo_http::routes(seo.clone()))?;
        context.tools(seo_http::tools(&seo))?;
        // Phiên bản khôi phục cả SEO nên cần cả hai service (đăng ký sau `seo` để có `SeoService`).
        let revisions = Arc::new(revisions::Revisions::new(service.clone(), seo.clone()));
        context.routes(revisions_http::routes(revisions.clone()))?;
        context.tools(revisions_http::tools(&revisions))?;
        context.tools(tools_history::revisions(&revisions))?;
        // Module khác chỉ thấy trait: `Arc<EntryService>` thành `Arc<dyn Content>`.
        context.provide::<dyn api::Content>(service)
    }

    // Chế độ ngủ: module bị tắt (AUTOXIDE_MODULES) thì việc xoá tài khoản vẫn phải bỏ dấu người tạo (luật bảo vệ dữ
    // liệu cá nhân).
    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        let held = HeldFiles::new(
            context.api::<dyn autoxide_files::api::Attachments>(),
            context.api::<dyn autoxide_files::api::Files>(),
        )
        .with_closer(Closer::new(RecordFiles::dormant(context)));
        context.relocation_check(Arc::new(relocation_check::SharedRows));
        let people = Arc::new(People::new(None, held, self.restriction_text_months));
        context.personal_data(people.clone())?;
        context.subject_data(people.clone())?;
        context.on_user_deleted(people)
    }
}
