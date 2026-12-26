//! Khai trường nhập của module cho bộ quét nội dung (hợp đồng `unstable::content` của core; bộ quét là module `moderation`): trường nào được quét, trường nào không và vì sao; và nạp chữ, ảnh của từng
//! loại bản ghi. Thêm trường nhập mới thì khai ở [`FIELDS`]: test `khai_du_moi_truong_nhap` đỏ khi thiếu.
//!
//! Bài đang đăng mà bản nháp đã sửa thì nạp cả HAI bản: người đọc vẫn thấy chữ cũ cho tới khi đăng lại.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::content::{
    ContentField, ContentKind, ContentRecord, ContentSource, Want,
};
use serde_json::Value;
use uuid::Uuid;

use crate::banners::Banner;
use crate::body::images_in;
use crate::config::{LocaleResolver, Locales};
use crate::entity::Entry;
use crate::held_files::BODY_KIND;
use crate::permissions::CONTENT_READ;
use crate::placements::Placement;
use crate::publish::{PUBLISHED, Published};
use crate::seo::{RECORD_KIND as SEO_IMAGES, STAGE_DRAFT, SeoRow};
use crate::terms_model::{Term, TermText};
use crate::terms_read::shown_in;
use crate::terms_seo::{RECORD_KIND as TERM_IMAGES, TermSeoRow};

pub(crate) struct Declared {
    /// Ngôn ngữ khách đang bật: website không phục vụ ngôn ngữ nào khác.
    pub locales: LocaleResolver,
}

const ENTRY: &str = "content.entry";
const TERM: &str = "content.term";
const BANNER: &str = "content.banner";

pub(crate) const KINDS: &[ContentKind] = &[
    ContentKind::new(
        ENTRY,
        "post or page",
        "/api/v1/content/entries/{id}",
        CONTENT_READ.permission(),
    )
    .changed_by(&[
        "content.entry_created",
        "content.entry_updated",
        "content.entry_seo_changed",
        "content.entry_published",
        "content.entry_unpublished",
        "content.entry_archived",
        "content.entry_unarchived",
        // Bị ẩn hay thôi bị ẩn: đổi điều ai cũng thấy hay không, tức là được gửi ra ngoài hay không.
        "content.entry_restricted",
        "content.entry_restriction_lifted",
        // Sang website khác: nút của bài đổi, nên người xem được mục cũng đổi.
        "content.entry_transferred",
    ])
    .removed_by(&["content.entry_deleted"]),
    ContentKind::new(
        TERM,
        "category or tag",
        "/api/v1/content/terms/{id}",
        CONTENT_READ.permission(),
    )
    .changed_by(&["content.term_created", "content.term_updated", "content.term_seo_changed"])
    .removed_by(&["content.term_deleted"]),
    ContentKind::new(BANNER, "banner", "/api/v1/content/banners/{id}", CONTENT_READ.permission())
        .changed_by(&["content.banner_created", "content.banner_updated"])
        .removed_by(&["content.banner_deleted"]),
];

pub(crate) const FIELDS: &[ContentField] = &[
    ContentField::outside(
        ENTRY,
        "title",
        &["CreateEntryRequest.title", "CreateTranslationRequest.title", "UpdateEntryRequest.title"],
    ),
    ContentField::outside(
        ENTRY,
        "excerpt",
        &[
            "CreateEntryRequest.excerpt",
            "CreateTranslationRequest.excerpt",
            "UpdateEntryRequest.excerpt",
        ],
    ),
    // Chữ và ảnh trong thân bài.
    ContentField::outside(
        ENTRY,
        "body",
        &["CreateEntryRequest.body", "CreateTranslationRequest.body", "UpdateEntryRequest.body"],
    ),
    ContentField::outside(ENTRY, "meta_title", &["SetSeoRequest.meta_title"]),
    ContentField::outside(ENTRY, "meta_description", &["SetSeoRequest.meta_description"]),
    ContentField::outside(
        ENTRY,
        "images",
        &["SetSeoRequest.featured_file_id", "SetSeoRequest.og_file_id"],
    ),
    ContentField::outside(TERM, "name", &["TermTextRequest.name"]),
    ContentField::outside(TERM, "description", &["TermTextRequest.description"]),
    ContentField::outside(TERM, "meta_title", &["SetTermSeoRequest.meta_title"]),
    ContentField::outside(TERM, "meta_description", &["SetTermSeoRequest.meta_description"]),
    ContentField::outside(TERM, "images", &["SetTermSeoRequest.og_file_id"]),
    ContentField::outside(BANNER, "title", &["BannerRequest.title"]),
    ContentField::outside(BANNER, "subtitle", &["BannerRequest.subtitle"]),
    ContentField::outside(
        BANNER,
        "images",
        &["BannerRequest.image_file_id", "BannerRequest.mobile_image_file_id"],
    ),
    ContentField::never(
        "A code, a language or a fixed choice: not text people write.",
        &[
            "BannerRequest.ai_label",
            "BannerRequest.locale",
            "CheckAddressesRequest.default_locale",
            "CheckAddressesRequest.locales",
            "CheckAddressesRequest.site",
            "CreateAuthorRequest.ai_label",
            "CreateEntryRequest.locale",
            "CreatePlacementRequest.key",
            "CreateRedirectRequest.locale",
            "CreateScheduleRequest.action",
            "CreateTranslationRequest.locale",
            "ReorderRequest.locale",
            "RestrictEntryRequest.channel",
            "SetAiLabelRequest.label",
            "TermTextRequest.ai_label",
            "TermTextRequest.locale",
            "UpdateAuthorRequest.ai_label",
            "UpdateRedirectRequest.locale",
            "UpdateTermRequest.remove_locales",
        ],
    ),
    // Địa chỉ không dấu: `qua-sung` không phân biệt được với `súng`. Tiêu đề bên cạnh nó đã được quét.
    ContentField::never(
        "An address, often made from the title next to it, which is read: it has no accents, so words in it cannot be told apart.",
        &[
            "BannerRequest.link_url",
            "CheckAddressesRequest.category_prefix",
            "CheckAddressesRequest.post_prefix",
            "CheckAddressesRequest.tag_prefix",
            "CreateAuthorRequest.slug",
            "CreateEntryRequest.slug",
            "CreateRedirectRequest.from_path",
            "CreateRedirectRequest.to_url",
            "CreateTranslationRequest.slug",
            "SetSeoRequest.canonical_url",
            "SetTermSeoRequest.canonical_url",
            "TermTextRequest.slug",
            "UpdateAuthorRequest.slug",
            "UpdateEntryRequest.slug",
            "UpdateRedirectRequest.from_path",
            "UpdateRedirectRequest.to_url",
        ],
    ),
    ContentField::never(
        "Personal data: the name, portrait and life of an author.",
        &[
            "CreateAuthorRequest.bio",
            "CreateAuthorRequest.name",
            "CreateAuthorRequest.photo_file_id",
            "UpdateAuthorRequest.bio",
            "UpdateAuthorRequest.name",
            "UpdateAuthorRequest.photo_file_id",
        ],
    ),
    ContentField::never(
        "The record of a legal duty: it quotes authorities, people and the banned content on purpose.",
        &[
            "EraseContentRequest.erase_reason",
            "LiftRestrictionRequest.lift_basis",
            "LiftRestrictionRequest.lift_reason",
            "RestrictEntryRequest.authority",
            "RestrictEntryRequest.basis",
            "RestrictEntryRequest.note",
            "RestrictEntryRequest.reason",
            "RestrictEntryRequest.reference",
        ],
    ),
    // `sheets.rs` ghi từng dòng bằng hàm của REST, kèm event mà [`KINDS`] nghe.
    ContentField::never(
        "A file, split into posts, pages, categories and tags: each of them is read once it is saved.",
        &["ImportContentRequest.csv"],
    ),
    ContentField::never(
        "For staff only: the name of a display placement, never shown to readers.",
        &["CreatePlacementRequest.name", "UpdatePlacementRequest.name"],
    ),
];

#[autoxide_kernel::async_trait]
impl ContentSource for Declared {
    async fn load(
        &self,
        tenant: &TenantContext,
        kind: &str,
        ids: &[Uuid],
        want: Want,
    ) -> Result<Vec<ContentRecord>, Error> {
        let pictures = want == Want::TextsAndPictures;
        let locales = self.locales.for_tenant(tenant).await?;
        let mut records = match kind {
            ENTRY => entries(tenant, ids, pictures).await?,
            TERM => terms(tenant, &locales, ids, pictures).await?,
            BANNER => banners(tenant, ids, pictures).await?,
            _ => Vec::new(),
        };
        for record in &mut records {
            let texts = record.texts.iter_mut();
            texts
                .filter(|text| text.locale.as_ref().is_some_and(|locale| !locales.allows(locale)))
                .for_each(|text| text.public = false);
            // Bài và banner chỉ có một ngôn ngữ; trang của chuyên mục chỉ có ở ngôn ngữ mà nó có tên.
            record.public &= record.texts.iter().any(|text| text.public);
        }
        Ok(records)
    }

    async fn ids_after(
        &self,
        tenant: &TenantContext,
        kind: &str,
        after: Uuid,
        limit: u64,
    ) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        // Mỗi bảng một kiểu nên không gộp được thành một hàm chung mà vẫn giữ kiểm tên cột lúc biên dịch.
        macro_rules! ids {
            ($record:ty) => {
                read.find::<$record>()
                    .filter(<$record>::ID.gt(after))
                    .order_asc(<$record>::ID)
                    .limit(limit)
                    .select((<$record>::ID,))
                    .all()
                    .await?
            };
        }
        let ids: Vec<(Uuid,)> = match kind {
            ENTRY => ids!(Entry),
            TERM => ids!(Term),
            BANNER => ids!(Banner),
            _ => Vec::new(),
        };
        Ok(ids.into_iter().map(|(id,)| id).collect())
    }
}

async fn entries(
    tenant: &TenantContext,
    ids: &[Uuid],
    pictures: bool,
) -> Result<Vec<ContentRecord>, Error> {
    let read = tenant.db().read_latest();
    let rows = read.find::<Entry>().filter(Entry::ID.is_in(ids.iter().copied())).all().await?;
    // Bản đã đăng giống bản nháp thì khỏi nạp lần nữa: thân bài tới 512 KiB.
    let changed = rows.iter().filter(|row| row.has_unpublished_changes).map(|row| row.id);
    let changed: Vec<Uuid> = changed.collect();
    let mut live: HashMap<Uuid, Published> = HashMap::new();
    if !changed.is_empty() {
        let find = read.find::<Published>().filter(Published::ENTRY_ID.is_in(changed));
        live.extend(find.all().await?.into_iter().map(|row| (row.entry_id, row)));
    }
    let seo = read.find::<SeoRow>().filter(SeoRow::ENTRY_ID.is_in(ids.iter().copied()));
    let mut seo_of: HashMap<Uuid, Vec<SeoRow>> = HashMap::new();
    // `published` đứng trước `draft`.
    for row in seo.order_desc(SeoRow::STAGE).all().await? {
        seo_of.entry(row.entry_id).or_default().push(row);
    }
    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        let live = live.remove(&row.id);
        let public = row.status == PUBLISHED && !row.restricted;
        let mut record = ContentRecord::new(row.id, row.org_id, row.title.as_str(), public);
        // Bài đang đăng mà bản nháp đã sửa: chữ của bản nháp chưa ai ngoài cửa hàng thấy. Bản đang đăng đứng trước, nên phần hai bản cùng có là công
        // khai, và thứ tự chữ công khai không đổi khi có bản nháp (đổi là AI phải xem lại, tốn một lượt).
        let draft = public && row.has_unpublished_changes;
        let mut parts =
            Parts { record: &mut record, locale: row.locale.clone(), pictures, draft: false };
        if let Some(live) = live {
            parts.version(live.title, live.excerpt, &live.body)?;
        }
        parts.draft = draft;
        parts.version(row.title, row.excerpt, &row.body)?;
        for seo in seo_of.remove(&row.id).unwrap_or_default() {
            // SEO của bản đã đăng chỉ khác bản nháp khi có thay đổi chưa đăng.
            if seo.stage != STAGE_DRAFT && !row.has_unpublished_changes {
                continue;
            }
            parts.draft = draft && seo.stage == STAGE_DRAFT;
            parts.text("meta_title", seo.meta_title);
            parts.text("meta_description", seo.meta_description);
            for file in seo.og_file_id.into_iter().chain(seo.featured_file_id) {
                parts.picture("images", file, SEO_IMAGES);
            }
        }
        // Hai bản cùng có một đoạn chữ hay một ảnh: kể một lần.
        let mut texts = HashSet::new();
        record.texts.retain(|text| texts.insert((text.field, text.text.clone())));
        let mut files = HashSet::new();
        record.pictures.retain(|picture| files.insert((picture.field, picture.file_id)));
        records.push(record);
    }
    Ok(records)
}

struct Parts<'a> {
    record: &'a mut ContentRecord,
    locale: String,
    pictures: bool,
    /// Đang thêm phần chưa đăng của một bài đang đăng.
    draft: bool,
}

impl Parts<'_> {
    fn text(&mut self, field: &'static str, text: String) {
        let before = self.record.texts.len();
        self.record.text(field, Some(&self.locale), text);
        // Chữ rỗng thì không thêm gì.
        self.record.texts[before..].iter_mut().for_each(|text| text.public = !self.draft);
    }

    /// `held_by`: khoá mà module gắn file vào (`seo.rs`, `held_files.rs`), để bộ quét mở được đúng file của bài.
    fn picture(&mut self, field: &'static str, file: Uuid, held_by: &'static str) {
        if self.pictures {
            self.record.picture_held_by(field, file, held_by);
            if let Some(picture) = self.record.pictures.last_mut() {
                picture.public = !self.draft;
            }
        }
    }

    /// Một bản (nháp hay đã đăng) của bài.
    fn version(&mut self, title: String, excerpt: String, body: &str) -> Result<(), Error> {
        self.text("title", title);
        self.text("excerpt", excerpt);
        let body: Value = serde_json::from_str(body).map_err(Error::internal)?;
        self.text("body", plain(&body));
        if self.pictures {
            for file in images_in(&body) {
                self.picture("body", file, BODY_KIND);
            }
        }
        Ok(())
    }
}

/// Chữ của thân bài, mỗi khối một dòng; chữ liền nhau khác định dạng (đậm, link) thì nối liền, vì người đọc thấy chúng là một từ. Kèm
/// chú thích và chữ mô tả ảnh.
fn plain(body: &Value) -> String {
    let mut text = String::new();
    // Ngăn xếp riêng thay cho đệ quy. `None`: hết một khối, xuống dòng.
    let mut waiting = vec![Some(body)];
    while let Some(next) = waiting.pop() {
        let Some(node) = next else {
            if !text.ends_with('\n') && !text.is_empty() {
                text.push('\n');
            }
            continue;
        };
        match node.get("type").and_then(Value::as_str) {
            Some("text") => {
                text.push_str(node.get("text").and_then(Value::as_str).unwrap_or_default());
                continue;
            }
            Some("hardBreak") => text.push('\n'),
            Some("image") => {
                for key in ["/attrs/alt", "/attrs/caption"] {
                    if let Some(said) = node.pointer(key).and_then(Value::as_str) {
                        text.push('\n');
                        text.push_str(said);
                        text.push('\n');
                    }
                }
            }
            _ => {}
        }
        if let Some(children) = node.get("content").and_then(Value::as_array) {
            waiting.push(None);
            waiting.extend(children.iter().rev().map(Some));
        }
    }
    text
}

async fn terms(
    tenant: &TenantContext,
    enabled: &Locales,
    ids: &[Uuid],
    pictures: bool,
) -> Result<Vec<ContentRecord>, Error> {
    let read = tenant.db().read_latest();
    let all = || ids.iter().copied();
    let rows = read.find::<Term>().filter(Term::ID.is_in(all())).all().await?;
    let texts = read.find::<TermText>().filter(TermText::TERM_ID.is_in(all()));
    let texts = texts.order_asc(TermText::LOCALE).all().await?;
    let seo = read.find::<TermSeoRow>().filter(TermSeoRow::TERM_ID.is_in(all()));
    let seo = seo.order_asc(TermSeoRow::LOCALE).all().await?;
    let locales = texts.iter().map(|text| &text.locale);
    let locales = locales.filter(|locale| enabled.allows(locale)).cloned().collect();
    let shown: HashSet<(Uuid, String)> = shown_in(&read, ids, &locales).await?;
    let records = rows.into_iter().map(|row| {
        let names = || texts.iter().filter(|text| text.term_id == row.id);
        let name = names().find(|text| text.locale == "vi").or(names().next());
        let name = name.map(|text| text.name.clone()).unwrap_or_default();
        // Trang của nó chỉ mở ở ngôn ngữ có bài đang đăng.
        let on = |locale: &str| shown.contains(&(row.id, locale.to_owned()));
        let mut record =
            ContentRecord::new(row.id, row.org_id, name, names().any(|text| on(&text.locale)));
        for text in names() {
            let from = record.texts.len();
            record.text("name", Some(&text.locale), text.name.as_str());
            record.text("description", Some(&text.locale), text.description.as_str());
            record.texts[from..].iter_mut().for_each(|one| one.public = on(&text.locale));
        }
        for seo in seo.iter().filter(|seo| seo.term_id == row.id) {
            let from = record.texts.len();
            record.text("meta_title", Some(&seo.locale), seo.meta_title.as_str());
            record.text("meta_description", Some(&seo.locale), seo.meta_description.as_str());
            record.texts[from..].iter_mut().for_each(|one| one.public = on(&seo.locale));
            if let (true, Some(file)) = (pictures, seo.og_file_id) {
                record.picture_held_by("images", file, TERM_IMAGES);
                record
                    .pictures
                    .iter_mut()
                    .rev()
                    .take(1)
                    .for_each(|one| one.public = on(&seo.locale));
            }
        }
        record
    });
    Ok(records.collect())
}

async fn banners(
    tenant: &TenantContext,
    ids: &[Uuid],
    pictures: bool,
) -> Result<Vec<ContentRecord>, Error> {
    let read = tenant.db().read_latest();
    let rows = read.find::<Banner>().filter(Banner::ID.is_in(ids.iter().copied())).all().await?;
    // Banner không mang nút: nút là của vị trí chứa nó.
    let places = read.find::<Placement>();
    let places = places.filter(Placement::ID.is_in(rows.iter().map(|row| row.placement_id)));
    let units: HashMap<Uuid, Uuid> =
        places.all().await?.into_iter().map(|place| (place.id, place.org_id)).collect();
    let now = Timestamp::now();
    let records = rows.into_iter().filter_map(|row| {
        let org = *units.get(&row.placement_id)?;
        let mut record = ContentRecord::new(row.id, org, row.title.as_str(), row.shows_at(now));
        let files: Vec<Uuid> = row.images().collect();
        record.text("title", Some(&row.locale), row.title);
        record.text("subtitle", Some(&row.locale), row.subtitle);
        if pictures {
            files.into_iter().for_each(|file| record.picture("images", file));
        }
        Some(record)
    });
    Ok(records.collect())
}

#[cfg(test)]
mod public_tests;
#[cfg(test)]
mod tests;
