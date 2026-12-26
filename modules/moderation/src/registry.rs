//! Loại bản ghi mà bộ quét này đọc, trong mọi loại các module đã khai với core (`unstable::content::Contents`).
//!
//! Core giữ luật chung (trường không khai thì không nạp ra được, chỉ thứ công khai được ra ngoài, ai xem được gì). Ở đây chỉ thêm một điều:
//! KHÔNG đọc loại có chủ là một người hay có trường dữ liệu cá nhân (tên file người ta tải lên, ghi chú riêng). Module này không giữ dữ liệu cá
//! nhân nào; đọc loại đó thì phải ghi chủ của từng mục và xoá theo khi tài khoản bị xoá, và người xem danh sách sẽ thấy điều module gốc đang che.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::content::{ContentKind, ContentRecord, Contents, Reading, Want};
use uuid::Uuid;

use crate::api::GOODS;

/// Mã lỗi của core khi gói của khách không có module giữ loại bản ghi đó.
const NOT_ENABLED: &str = "module_not_enabled";

pub(crate) struct Registry {
    contents: Contents,
}

/// Một loại bản ghi được quét.
#[derive(Clone, Copy)]
pub(crate) struct Known<'a> {
    pub contents: &'a Contents,
    pub kind: ContentKind,
}

fn scanned(kind: &ContentKind) -> bool {
    !kind.is_owned() && kind.read_personal().is_none()
}

/// Gói của khách tạm không có module của loại bản ghi đó: không phải lỗi, chỉ là lúc này không đọc được.
pub(crate) fn is_not_enabled(error: &Error) -> bool {
    error.code() == NOT_ENABLED
}

impl Known<'_> {
    fn reading(&self, field: &str) -> Option<Reading> {
        self.contents.reading(self.kind.key(), field)
    }

    /// Chữ của trường này được phép quét.
    pub(crate) fn reads(&self, field: &str) -> bool {
        matches!(self.reading(field), Some(Reading::Outside | Reading::Here))
    }

    /// Trường này được khai cho gửi ra ngoài.
    pub(crate) fn sends(&self, field: &str) -> bool {
        self.reading(field) == Some(Reading::Outside)
    }

    /// Phần của `record` được gửi cho AI; không có gì được gửi thì là bản ghi rỗng cùng ID.
    pub(crate) fn outside(&self, record: &ContentRecord) -> ContentRecord {
        let part = self.contents.outside(self.kind.key(), record);
        part.unwrap_or_else(|| ContentRecord::new(record.id, record.org_id, "", false))
    }

    /// Loại này có tìm thứ thuộc chủ đề `topic` không.
    pub(crate) fn looks_for(&self, topic: &str) -> bool {
        let topics = self.kind.declared_topics();
        if topics.is_empty() { topic == GOODS } else { topics.contains(&topic) }
    }

    /// Các bản ghi `ids`, theo ID, cùng ảnh của chúng: một kết luận về ảnh chỉ còn đúng khi ảnh đó còn trong bản ghi.
    pub(crate) async fn load(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, ContentRecord>, Error> {
        let load = self.contents.load(tenant, self.kind.key(), ids, Want::TextsAndPictures);
        Ok(load.await?.into_iter().map(|record| (record.id, record)).collect())
    }
}

impl Registry {
    pub(crate) fn new(contents: Contents) -> Self {
        Registry { contents }
    }

    fn known(&self, kind: ContentKind) -> Known<'_> {
        Known { contents: &self.contents, kind }
    }

    /// Mọi loại được quét của mọi module.
    pub(crate) fn kinds(&self) -> impl Iterator<Item = Known<'_>> {
        self.contents.kinds().filter(scanned).map(|kind| self.known(kind))
    }

    /// Như [`kinds`](Self::kinds), chỉ của những module mà khách này đang có.
    pub(crate) async fn kinds_for(&self, tenant: &TenantContext) -> Result<Vec<Known<'_>>, Error> {
        let kinds = self.contents.kinds_for(tenant).await?;
        Ok(kinds.into_iter().filter(scanned).map(|kind| self.known(kind)).collect())
    }

    pub(crate) fn kind(&self, key: &str) -> Option<Known<'_>> {
        self.contents.kind(key).filter(scanned).map(|kind| self.known(kind))
    }

    /// Mọi event phải nghe, mỗi tên một lần.
    pub(crate) fn events(&self) -> BTreeSet<&'static str> {
        let events = |kind: ContentKind| kind.changed().iter().chain(kind.removed()).copied();
        self.kinds().flat_map(|known| events(known.kind)).collect()
    }
}
