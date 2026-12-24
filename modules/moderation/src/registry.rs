//! Mọi nguồn dữ liệu đã khai (`api::Source`), kiểm một lần lúc khởi động.

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::error::Error;

use crate::api::{Kind, Scan, Source, Text, problems};

pub(crate) struct Registry {
    sources: Vec<Arc<dyn Source>>,
}

/// Một loại bản ghi cùng nguồn của nó.
#[derive(Clone, Copy)]
pub(crate) struct Known<'a> {
    pub source: &'a dyn Source,
    pub kind: &'static Kind,
}

impl Known<'_> {
    /// Chữ của trường này được phép quét: trường nạp ra mà không khai thì không quét.
    pub(crate) fn reads(&self, text: &Text) -> bool {
        self.source.fields().iter().any(|field| {
            field.kind() == self.kind.key()
                && field.name() == text.field
                && matches!(field.scan(), Scan::Ai | Scan::Keywords)
        })
    }

    /// Trường này được phép gửi cho AI bên ngoài. Trường nạp ra mà không khai, hay chỉ khai cho từ khoá, thì không bao giờ rời máy chủ.
    pub(crate) fn sends(&self, name: &str) -> bool {
        self.source.fields().iter().any(|field| {
            field.kind() == self.kind.key() && field.name() == name && field.scan() == Scan::Ai
        })
    }
}

impl Registry {
    /// Khai sai (vd một trường mật khẩu) thì server không khởi động: im lặng bỏ qua là để dữ liệu không được phép đi vào bộ quét.
    pub(crate) fn new(sources: Vec<Arc<dyn Source>>) -> Result<Self, Error> {
        let mut found = Vec::new();
        for source in &sources {
            let of_module = |problem| format!("module `{}`: {problem}", source.module());
            found.extend(problems(source.as_ref()).into_iter().map(of_module));
        }
        if !found.is_empty() {
            return Err(Error::internal(format!(
                "what modules declare to `moderation` is not valid: {}",
                found.join("; ")
            )));
        }
        Ok(Registry { sources })
    }

    /// Mọi loại, theo thứ tự module đăng ký.
    pub(crate) fn kinds(&self) -> impl Iterator<Item = Known<'_>> {
        self.sources.iter().flat_map(|source| {
            source.kinds().iter().map(move |kind| Known { source: source.as_ref(), kind })
        })
    }

    pub(crate) fn kind(&self, key: &str) -> Option<Known<'_>> {
        self.kinds().find(|known| known.kind.key() == key)
    }

    /// Mọi event phải nghe, mỗi tên một lần.
    pub(crate) fn events(&self) -> BTreeSet<&'static str> {
        self.kinds()
            .flat_map(|known| known.kind.changed().iter().chain(known.kind.removed()).copied())
            .collect()
    }
}
