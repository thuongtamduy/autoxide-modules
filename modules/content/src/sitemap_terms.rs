//! Trang chuyên mục / thẻ trong sitemap (`sitemap.rs`): đúng những trang website mở được — có tên ở ngôn ngữ đó, có bài viết
//! ĐANG ĐĂNG ở ngôn ngữ đó (chuyên mục: trong cả cây con), thuộc nút của website — cùng luật với `public::live_term`. Bỏ trang
//! có SEO `noindex` và trang có `canonical_url` trỏ nơi khác, theo từng ngôn ngữ, ở cả `loc` lẫn hreflang.
//!
//! Không có `lastmod` (tuỳ chọn trong chuẩn): trang đổi khi có bài mới, còn `updated_at` của term chỉ đổi khi sửa term; ngày
//! sai làm công cụ tìm kiếm thôi tin mọi `lastmod` của tệp.
//!
//! Số câu theo số ngôn ngữ (và độ sâu của cây chuyên mục), không theo số term hay số bài: "có bài đang đăng" phải hỏi riêng từng
//! ngôn ngữ, vì một term có tên ở `en` mà chỉ có bài `vi` thì trang `en` của nó là 404.

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::db::{Cond, Queries as _, TenantRead};
use autoxide_kernel::error::Error;
use uuid::Uuid;

use crate::addresses::scope_of;
use crate::public::PublishedListing;
use crate::site::UrlBuilder;
use crate::sitemap::{URL_MAX_BYTES, canonical_is_self};
use crate::sites::{self, Site};
use crate::terms_model::{EntryTerm, TermKind, TermText};
use crate::terms_read::{live_categories, live_posts};
use crate::terms_seo::TermSeoRow;

/// Một trang chuyên mục / thẻ: id term, loại, ngôn ngữ, slug.
pub(crate) type TermRow = (Uuid, String, String, String);

/// Một `<url>` của tệp.
pub(crate) struct TermUrl {
    pub loc: String,
    /// (ngôn ngữ, URL) của mọi bản dịch được liệt kê, gồm chính nó, sắp theo ngôn ngữ.
    pub alternates: Vec<(String, String)>,
}

/// Các trang đang hiện của một (ngôn ngữ, loại).
pub(crate) struct LiveTerms {
    locale: String,
    kind: TermKind,
    /// Chuyên mục có bài trong cây con (đọc sẵn: luật đi theo cây). `None` với thẻ: hỏi ngay trong câu đọc.
    categories: Option<Vec<Uuid>>,
}

pub(crate) struct TermPages<'a> {
    pub read: &'a TenantRead<'a>,
    pub urls: &'a UrlBuilder,
    pub site: Option<&'a Site>,
}

impl TermPages<'_> {
    pub(crate) async fn live(&self, locale: &str, kind: TermKind) -> Result<LiveTerms, Error> {
        let categories = match kind {
            TermKind::Tag => None,
            TermKind::Category => {
                let chain = sites::chain(self.site);
                let locales = [locale.to_owned()];
                let all = live_categories(self.read, &locales, chain.as_deref()).await?;
                let seen = |org: &Uuid| chain.as_ref().is_none_or(|chain| chain.contains(org));
                Some(
                    all.into_iter().filter(|term| seen(&term.org_id)).map(|term| term.id).collect(),
                )
            }
        };
        Ok(LiveTerms { locale: locale.to_owned(), kind, categories })
    }

    /// Các trang của `live` có id trong `(after, to]`, theo id tăng dần, tối đa `limit`.
    pub(crate) async fn rows(
        &self,
        live: &LiveTerms,
        after: Option<Uuid>,
        to: Option<Uuid>,
        limit: usize,
    ) -> Result<Vec<TermRow>, Error> {
        let mut range = Cond::all();
        if let Some(after) = after {
            range = range.with(TermText::TERM_ID.gt(after));
        }
        if let Some(to) = to {
            range = range.with(TermText::TERM_ID.lte(to));
        }
        self.select(live, range, limit).await
    }

    async fn select(
        &self,
        live: &LiveTerms,
        condition: Cond<TermText>,
        limit: usize,
    ) -> Result<Vec<TermRow>, Error> {
        let mut find = self
            .read
            .find::<TermText>()
            .filter(TermText::KIND.eq(live.kind.as_str().to_owned()))
            .filter(TermText::LOCALE.eq(live.locale.clone()))
            .filter(condition);
        match &live.categories {
            Some(ids) if ids.is_empty() => return Ok(Vec::new()),
            Some(ids) => find = find.filter(TermText::TERM_ID.is_in(ids.clone())),
            None => {
                let chain = sites::chain(self.site);
                let posts =
                    live_posts(self.read, std::slice::from_ref(&live.locale), chain.as_deref());
                // Dò từng thẻ, dừng ở bài đầu tiên thấy được (như `terms_read::carries_live_post`).
                let links = self
                    .read
                    .sub(EntryTerm::ID)
                    .filter(EntryTerm::ENTRY_ID.exists_in(posts, PublishedListing::ENTRY_ID));
                find = find.filter(TermText::TERM_ID.exists_in(links, EntryTerm::TERM_ID));
                if let Some(chain) = chain {
                    find = find.filter(
                        TermText::TERM_ID.in_sub(
                            self.read
                                .sub(crate::terms_model::Term::ID)
                                .filter(crate::terms_model::Term::ORG_ID.is_in(chain)),
                        ),
                    );
                }
            }
        }
        find.select((TermText::TERM_ID, TermText::KIND, TermText::LOCALE, TermText::SLUG))
            .order_asc(TermText::TERM_ID)
            .limit(limit as u64)
            .all()
            .await
    }

    /// `<url>` của các trang `rows`, kèm hreflang. `asked`: các ngôn ngữ mà `rows` đã có đủ trang của những term này; ngôn ngữ
    /// khác của website thì đọc thêm.
    pub(crate) async fn urls(
        &self,
        rows: Vec<TermRow>,
        asked: &[String],
    ) -> Result<Vec<TermUrl>, Error> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<Uuid> =
            rows.iter().map(|row| row.0).collect::<HashSet<_>>().into_iter().collect();
        let others = self.others(&ids, asked).await?;
        let hidden: HashMap<(Uuid, String), (bool, String)> = self
            .read
            .find::<TermSeoRow>()
            .filter(TermSeoRow::TERM_ID.is_in(ids))
            .select((
                TermSeoRow::TERM_ID,
                TermSeoRow::LOCALE,
                TermSeoRow::NOINDEX,
                TermSeoRow::CANONICAL_URL,
            ))
            .all()
            .await?
            .into_iter()
            .map(|(id, locale, noindex, canonical)| ((id, locale), (noindex, canonical)))
            .collect();
        // URL của trang; `None`: không được liệt kê (`noindex`, canonical trỏ nơi khác, URL quá dài).
        let url = |(id, kind, locale, slug): &TermRow| -> Option<String> {
            let path = self.urls.prefixes().full(scope_of(kind), &format!("/{slug}"));
            if let Some((noindex, canonical)) = hidden.get(&(*id, locale.clone()))
                && (*noindex || !canonical_is_self(canonical, self.urls, locale, &path))
            {
                return None;
            }
            let loc = self.urls.page(locale, &path);
            (loc.len() <= URL_MAX_BYTES).then_some(loc)
        };
        let mut alternates: HashMap<Uuid, Vec<(String, String)>> = HashMap::new();
        for row in rows.iter().chain(&others) {
            if let Some(loc) = url(row) {
                alternates.entry(row.0).or_default().push((row.2.clone(), loc));
            }
        }
        for links in alternates.values_mut() {
            links.sort();
        }
        Ok(rows
            .iter()
            .filter_map(|row| {
                let links = alternates.get(&row.0).cloned().unwrap_or_default();
                Some(TermUrl { loc: url(row)?, alternates: links })
            })
            .collect())
    }

    /// Trang của các term `ids` ở những ngôn ngữ website phục vụ mà không nằm trong `asked`. Một câu tìm xem chúng có tên ở
    /// ngôn ngữ nào, rồi chỉ hỏi "có bài đang đăng" ở các ngôn ngữ đó.
    async fn others(&self, ids: &[Uuid], asked: &[String]) -> Result<Vec<TermRow>, Error> {
        let served = self.urls.locales().list().iter();
        let rest: Vec<String> = served.filter(|locale| !asked.contains(locale)).cloned().collect();
        if rest.is_empty() {
            return Ok(Vec::new());
        }
        let named: BTreeSet<(String, String)> = self
            .read
            .find::<TermText>()
            .filter(TermText::TERM_ID.is_in(ids.to_vec()))
            .filter(TermText::LOCALE.is_in(rest))
            .select((TermText::LOCALE, TermText::KIND))
            .all()
            .await?
            .into_iter()
            .collect();
        let mut found = Vec::new();
        for (locale, kind) in named {
            let kind =
                if kind == TermKind::Tag.as_str() { TermKind::Tag } else { TermKind::Category };
            let live = self.live(&locale, kind).await?;
            let only = Cond::all().with(TermText::TERM_ID.is_in(ids.to_vec()));
            found.extend(self.select(&live, only, ids.len()).await?);
        }
        Ok(found)
    }
}
