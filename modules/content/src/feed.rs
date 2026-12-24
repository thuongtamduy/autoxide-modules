//! Feed Atom (RFC 4287) của bài viết (`GET /public/feed.xml`): N bài viết đã đăng mới nhất của một ngôn ngữ (cài
//! đặt `content.feed_size`, mặc định 20), lọc tuỳ chọn theo chuyên mục / thẻ hay tác giả (ID, như `/public/entries`).
//!
//! Atom thay vì RSS 2.0: Atom ghi rõ kiểu chữ (`type="text"`: chữ thuần, trình đọc không hiểu thành HTML), còn
//! `<description>` của RSS 2.0 theo thói quen là HTML đã thoát — tiêu đề có `<script>` sẽ thành thẻ thật ở nhiều trình
//! đọc. Atom cũng bắt buộc `id` / `updated` ổn định nên trình đọc không lặp bài. Feed chỉ có tiêu đề, tóm tắt (chữ
//! thuần), tác giả, chuyên mục / thẻ, link — không bao giờ có thân bài.
//!
//! Nhãn AI (C15; luật ở `ai_label.rs`, docs/DECISIONS.md): bài có nhãn mang (1) một `<category>` chuẩn Atom có
//! `scheme` riêng ([`AI_SCHEME`]), `term` là nhãn, `label` là chữ thông báo cho người đọc — phần tử chuẩn nên trình đọc
//! feed nào cũng giữ và nhiều trình đọc hiện ra; (2) phần tử mở rộng `<ai:disclosure>` ở namespace riêng
//! ([`AI_NAMESPACE`], RFC 4287 mục 6: trình đọc không hiểu thì bỏ qua) với `label`, `reviewed`, `notice_required` như
//! endpoint công khai, cho máy đọc; (3) khi phải thông báo (`notice_required`), `<summary>` mở đầu bằng chữ thông báo —
//! trình đọc nào cũng hiện tóm tắt, nên người đọc thấy thông báo ngay chỗ thấy bài (Nghị định 142/2026 Điều 18 khoản
//! 3, 5).
//!
//! Đọc qua `PublicService::list` (cùng danh sách, cùng luật với `/public/entries`): một trang bài + phần kèm nạp theo
//! lô, số truy vấn không tăng theo số bài.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::ai_label::{AiLabel, notice_text};
use crate::api::SiteChoice;
use crate::public::{ListFilter, PublicService, PublicSummary};
use crate::service::EntryKind;
use crate::site::{SiteResolver, UrlBuilder};
use crate::sitemap::w3c_datetime;
use crate::xml::{self, DECLARATION};

/// Namespace của phần tử mở rộng nhãn AI trong feed (URN: cố định, không phải địa chỉ để tải).
pub(crate) const AI_NAMESPACE: &str = "urn:autoxide:content:ai";
/// `scheme` của `<category>` nhãn AI: tách khỏi chuyên mục / thẻ thật (không `scheme`).
pub(crate) const AI_SCHEME: &str = "urn:autoxide:content:ai-label";

/// Lọc feed.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FeedFilter {
    pub term: Option<Uuid>,
    pub author: Option<Uuid>,
}

pub(crate) struct FeedService {
    public: Arc<PublicService>,
    site: SiteResolver,
}

impl FeedService {
    pub(crate) fn new(public: Arc<PublicService>, site: SiteResolver) -> Self {
        FeedService { public, site }
    }

    /// Tài liệu Atom của các bài viết mới nhất ở `locale`.
    /// Có `site`: bài của nút website đó và các nút trên, địa chỉ / tên của website đó.
    pub(crate) async fn feed(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        locale: &str,
        filter: FeedFilter,
    ) -> Result<String, Error> {
        let website = self.public.site(tenant, site).await?;
        let site = self.site.for_site(tenant, website.as_ref()).await?;
        let address = self.public.address(tenant, website.as_ref()).await?;
        let request = PageRequest::first(site.feed_size, Order::Desc);
        let list_filter =
            ListFilter { kind: EntryKind::Post, term: filter.term, author: filter.author, q: None };
        // `list` kiểm ngôn ngữ (400 như mọi endpoint công khai) và trả địa chỉ đầy đủ (kèm tiền tố bài viết).
        let page =
            self.public.list_in(tenant, website.as_ref(), locale, list_filter, &request).await?;
        let locale = locale.trim();
        let urls = UrlBuilder::new(&site.url, address);
        let mut query = match website.as_ref().and_then(|website| website.key.as_deref()) {
            Some(key) => format!("site={key}&locale={locale}"),
            None => format!("locale={locale}"),
        };
        if let Some(term) = filter.term {
            query.push_str(&format!("&term={term}"));
        }
        if let Some(author) = filter.author {
            query.push_str(&format!("&author={author}"));
        }
        let self_url = urls.file("/feed.xml", &query);
        // `updated` của feed: lần đổi gần nhất trong các bài hiện có; feed rỗng dùng mốc 1970 (cố định, để ETag không
        // đổi khi nội dung không đổi).
        let updated = page
            .data
            .iter()
            .map(|summary| summary.listing.updated_at)
            .max()
            .unwrap_or(Timestamp::UNIX_EPOCH);

        let mut out = String::from(DECLARATION);
        out.push_str("<feed xmlns=\"http://www.w3.org/2005/Atom\"");
        xml::push_attribute(&mut out, "xmlns:ai", AI_NAMESPACE);
        xml::push_attribute(&mut out, "xml:lang", locale);
        out.push_str(">\n");
        xml::push_element(&mut out, "id", &self_url);
        out.push_str("<title type=\"text\">");
        xml::push_escaped(&mut out, &site.name);
        out.push_str("</title>\n");
        xml::push_element(&mut out, "updated", &w3c_datetime(updated));
        out.push('\n');
        out.push_str("<link rel=\"self\" type=\"application/atom+xml\"");
        xml::push_attribute(&mut out, "href", &self_url);
        out.push_str("/>\n<link rel=\"alternate\" type=\"text/html\"");
        xml::push_attribute(&mut out, "href", &urls.home(locale));
        out.push_str("/>\n");
        // Tác giả của feed: Atom đòi mỗi mục có tác giả hay feed có tác giả; bài không đặt tác giả nhận tên website.
        out.push_str("<author>");
        xml::push_element(&mut out, "name", &site.name);
        out.push_str("</author>\n");
        for summary in page.data {
            push_entry(&mut out, &urls, locale, summary);
        }
        out.push_str("</feed>\n");
        Ok(out)
    }
}

/// Một `<entry>`: id ổn định theo id bài (`urn:uuid:…`, không đổi khi đổi slug), chữ thuần, không thân bài.
fn push_entry(out: &mut String, urls: &UrlBuilder, locale: &str, summary: PublicSummary) {
    let PublicSummary { listing, place, terms, authors, .. } = summary;
    out.push_str("<entry>");
    xml::push_element(out, "id", &format!("urn:uuid:{}", listing.entry_id));
    out.push_str("<title type=\"text\">");
    xml::push_escaped(out, &listing.title);
    out.push_str("</title><link rel=\"alternate\" type=\"text/html\"");
    xml::push_attribute(out, "href", &urls.page(locale, &place.path));
    out.push_str("/>");
    xml::push_element(out, "published", &w3c_datetime(listing.published_at));
    xml::push_element(out, "updated", &w3c_datetime(listing.updated_at));
    for author in authors {
        out.push_str("<author>");
        xml::push_element(out, "name", &author.name);
        out.push_str("</author>");
    }
    for term in terms.categories.into_iter().chain(terms.tags) {
        out.push_str("<category");
        xml::push_attribute(out, "term", &term.slug);
        xml::push_attribute(out, "label", &term.name);
        out.push_str("/>");
    }
    let label = AiLabel::stored(&listing.ai_label);
    let notice = notice_text(label, locale);
    let notice_required = crate::ai_label::notice_required(label, Timestamp::now());
    if let Some(notice) = notice {
        out.push_str("<category");
        xml::push_attribute(out, "scheme", AI_SCHEME);
        xml::push_attribute(out, "term", label.as_str());
        xml::push_attribute(out, "label", notice);
        out.push_str("/><ai:disclosure");
        xml::push_attribute(out, "label", label.as_str());
        xml::push_attribute(out, "reviewed", if listing.ai_reviewed { "true" } else { "false" });
        xml::push_attribute(out, "notice_required", if notice_required { "true" } else { "false" });
        out.push_str("/>");
    }
    // Phải thông báo: tóm tắt mở đầu bằng chữ thông báo (có cả khi bài không có tóm tắt).
    let lead = notice.filter(|_| notice_required);
    let excerpt = listing.excerpt.trim();
    if lead.is_some() || !excerpt.is_empty() {
        out.push_str("<summary type=\"text\">");
        if let Some(lead) = lead {
            xml::push_escaped(out, lead);
            if !excerpt.is_empty() {
                out.push_str(". ");
            }
        }
        xml::push_escaped(out, excerpt);
        out.push_str("</summary>");
    }
    out.push_str("</entry>\n");
}
