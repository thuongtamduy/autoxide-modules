//! Khai trường cho bộ quét nội dung: đủ mọi trường nhập thật; chỉ chữ của chương trình khách hàng thường xuyên được quét, và chỉ ra ngoài khi đang có hiệu lực.

use self::kit::{ContentSource as _, Want};
use super::loyalty::{club, rules};
use super::*;
use crate::moderation::Declared;

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    pub(super) use autoxide_kernel::unstable::content::{ContentSource, Want};
}

#[tokio::test]
async fn khai_du_moi_truong_nhap() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        assert_eq!(app.undeclared_content("customers"), Vec::<String>::new());
        let contents = app.modules().contents();
        let kinds: Vec<&str> = contents
            .kinds()
            .map(|kind| kind.key())
            .filter(|k| k.starts_with("customers."))
            .collect();
        assert_eq!(kinds, ["customers.loyalty_version"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quy_tac_chua_toi_ngay_thi_chua_ra_ngoai() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let later = rules(json!({"starts_on": "2026-09-01", "name_en": "Ada Club"}));
        ok(&club, "POST", "/loyalty/versions", "boss", Some(later)).await;
        let tenant = club.default_tenant();
        let kind = "customers.loyalty_version";
        let ids = Declared.ids_after(&tenant, kind, Uuid::nil(), 10).await.unwrap();
        let mut found = Declared.load(&tenant, kind, &ids, Want::TextsAndPictures).await.unwrap();
        found.sort_by_key(|one| one.id);
        let seen: Vec<_> = found.into_iter().map(|one| (one.public, one.texts.len())).collect();
        // Tên, thể lệ, tên hai hạng và quyền lợi của hạng vàng; bản sau thêm tên tiếng Anh.
        assert_eq!(seen, [(true, 5), (false, 6)]);
    })
    .await
    .unwrap();
}
