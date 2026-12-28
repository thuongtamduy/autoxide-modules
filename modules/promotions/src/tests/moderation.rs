//! Khai trường cho bộ quét nội dung: đủ mọi trường nhập thật; tên và thể lệ người mua đọc thì được quét, chỉ ra ngoài khi đang công khai.

use self::kit::{ContentSource as _, Want};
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
        let store = store(test).await;
        assert_eq!(store.undeclared_content("promotions"), Vec::<String>::new());
        let shown = store
            .runs(json!({"listed": true, "title_en": "Ten percent off", "terms": "Thể lệ"}))
            .await;
        let hidden = store.runs(json!({})).await;
        let tenant = store.default_tenant();
        let kind = "promotions.program";
        let ids = Declared.ids_after(&tenant, kind, Uuid::nil(), 10).await.unwrap();
        assert_eq!(ids, [uuid(&shown), uuid(&hidden)]);
        let load = async || {
            let mut all = Declared.load(&tenant, kind, &ids, Want::TextsAndPictures).await.unwrap();
            all.sort_by_key(|one| one.id);
            all.into_iter().map(|one| (one.public, one.texts.len())).collect::<Vec<_>>()
        };
        assert_eq!(load().await, [(true, 3), (false, 1)]);
        store.clock().set(at(CLOSING));
        assert_eq!(load().await, [(false, 3), (false, 1)]);
    })
    .await
    .unwrap();
}

/// Đã bật mà chưa tới ngày: người mua chưa thấy ở đâu cả, nên cũng chưa được gửi cho nhà cung cấp AI. Tới giờ thì hai nơi cùng thấy.
#[tokio::test]
async fn chua_toi_ngay_thi_chua_ra_ngoai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let start = "2026-08-25T03:00:00Z";
        let program =
            store.runs(json!({"listed": true, "terms": "Bí mật", "starts_at": start})).await;
        let tenant = store.default_tenant();
        let seen = async || {
            let ids = [uuid(&program)];
            let kind = "promotions.program";
            let all = Declared.load(&tenant, kind, &ids, Want::TextsAndPictures).await.unwrap();
            let shown = ok(&store, "", "GET", "/promotions/public/programs", None).await;
            (all[0].public, shown.as_array().unwrap().len())
        };
        assert_eq!(seen().await, (false, 0));
        store.clock().set(at(start) - Duration::from_micros(1));
        assert_eq!(seen().await, (false, 0));
        store.clock().set(at(start));
        assert_eq!(seen().await, (true, 1));
        ok(
            &store,
            "boss",
            "POST",
            &format!("/promotions/programs/{program}/pause"),
            Some(json!({"reason": "mistake"})),
        )
        .await;
        assert_eq!(seen().await, (false, 0));
    })
    .await
    .unwrap();
}
