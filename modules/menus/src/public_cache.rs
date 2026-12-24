//! Bộ nhớ đệm trong tiến trình cho menu công khai: khoá theo (khách, website hỏi, vị trí, ngôn ngữ hỏi), sống tối đa
//! `APP_MENUS_PUBLIC_CACHE_SECONDS` giây. Mỗi lần ghi menu của khách nào thì xoá hết khoá của khách đó (xem
//! `docs/DECISIONS.md`: nhiều tiến trình chỉ có TTL bảo đảm; thứ được trỏ tới đổi thì `forget.rs` xoá).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use autoxide_kernel::config::Setting;
use autoxide_kernel::tenancy::TenantId;

use crate::service::PublicMenu;

pub(crate) const PUBLIC_CACHE_SECONDS: Setting = Setting::new(
    "APP_MENUS_PUBLIC_CACHE_SECONDS",
    "How long, in seconds, a public menu answer is kept in memory by this process (0 to 3600; 0 turns the cache off). \
     A change to a menu clears it at once in this process, and a change of what it points to (a post unpublished, a slug renamed, \
     a product hidden) moments later; changes made or seen by another process show up after at most this many seconds.",
)
.with_default("30");

pub(crate) const MAX_SECONDS: u32 = 3600;
/// Trần số khoá giữ cùng lúc: khoá có `location` và `locale` do người ngoài gõ nên phải chặn để bộ nhớ không phình.
const MAX_ENTRIES: usize = 1000;

/// (khách, khoá website hỏi — `""` khi không gửi `site`, vị trí, ngôn ngữ hỏi): hai website không bao giờ dùng chung
/// một bản (M9).
type Key = (TenantId, String, String, String);

struct Entry {
    stored: Instant,
    menu: PublicMenu,
}

#[derive(Default)]
struct Inner {
    entries: HashMap<Key, Entry>,
    /// Số lần ghi đã thấy của từng khách: kết quả dựng từ trước lần ghi không được cất vào sau nó.
    generations: HashMap<TenantId, u64>,
}

pub(crate) struct PublicCache {
    ttl: Duration,
    inner: Mutex<Inner>,
}

impl PublicCache {
    pub(crate) fn new(seconds: u32) -> Self {
        PublicCache { ttl: Duration::from_secs(u64::from(seconds)), inner: Mutex::default() }
    }

    pub(crate) fn enabled(&self) -> bool {
        !self.ttl.is_zero()
    }

    // Khoá bị nhiễm độc (panic giữa chừng) thì lấy lại dữ liệu: cache chỉ là bản sao, dùng tiếp vẫn đúng vì
    // mọi thao tác ở đây đều ngắn và không để dữ liệu dở dang.
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Bản còn hạn, hoặc `None`.
    pub(crate) fn get(
        &self,
        tenant: TenantId,
        site: &str,
        location: &str,
        locale: &str,
    ) -> Option<PublicMenu> {
        if !self.enabled() {
            return None;
        }
        let mut inner = self.lock();
        let key = (tenant, site.to_owned(), location.to_owned(), locale.to_owned());
        match inner.entries.get(&key) {
            Some(entry) if entry.stored.elapsed() < self.ttl => Some(entry.menu.clone()),
            Some(_) => {
                inner.entries.remove(&key);
                None
            }
            None => None,
        }
    }

    /// Số ghi đã thấy của khách, lấy TRƯỚC khi dựng menu để đưa cho [`put`](Self::put).
    pub(crate) fn generation(&self, tenant: TenantId) -> u64 {
        self.lock().generations.get(&tenant).copied().unwrap_or(0)
    }

    /// Cất kết quả, trừ khi khách đó vừa bị ghi từ lúc `generation` được lấy.
    pub(crate) fn put(
        &self,
        tenant: TenantId,
        site: &str,
        location: &str,
        locale: &str,
        generation: u64,
        menu: &PublicMenu,
    ) {
        if !self.enabled() {
            return;
        }
        let mut inner = self.lock();
        if inner.generations.get(&tenant).copied().unwrap_or(0) != generation {
            return;
        }
        if inner.entries.len() >= MAX_ENTRIES {
            let ttl = self.ttl;
            inner.entries.retain(|_, entry| entry.stored.elapsed() < ttl);
        }
        if inner.entries.len() >= MAX_ENTRIES {
            // Vẫn đầy (toàn khoá còn hạn): bỏ cái cũ nhất để chừa chỗ.
            let oldest = inner.entries.iter().min_by_key(|(_, e)| e.stored).map(|(k, _)| k.clone());
            if let Some(key) = oldest {
                inner.entries.remove(&key);
            }
        }
        let key = (tenant, site.to_owned(), location.to_owned(), locale.to_owned());
        inner.entries.insert(key, Entry { stored: Instant::now(), menu: menu.clone() });
    }

    /// Gọi SAU khi ghi menu của khách đã commit: xoá mọi khoá của khách và đánh dấu để kết quả đang dựng dở bị bỏ.
    pub(crate) fn invalidate(&self, tenant: TenantId) {
        if !self.enabled() {
            return;
        }
        let mut inner = self.lock();
        *inner.generations.entry(tenant).or_default() += 1;
        inner.entries.retain(|key, _| key.0 != tenant);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn menu(label: &str) -> PublicMenu {
        PublicMenu {
            location: label.to_owned(),
            locale: "vi".to_owned(),
            items: Vec::new(),
            changes_at: None,
        }
    }

    fn tenant(n: u128) -> TenantId {
        serde_json::from_value(serde_json::json!(Uuid::from_u128(n))).expect("uuid hợp lệ")
    }

    #[test]
    fn tat_khi_ttl_bang_khong() {
        let cache = PublicCache::new(0);
        let t = tenant(1);
        cache.put(t, "", "header", "vi", cache.generation(t), &menu("a"));
        assert!(cache.get(t, "", "header", "vi").is_none());
    }

    #[test]
    fn cach_ly_khach_va_xoa_dung_khach() {
        let cache = PublicCache::new(60);
        let (a, b) = (tenant(1), tenant(2));
        cache.put(a, "", "header", "vi", cache.generation(a), &menu("của A"));
        cache.put(b, "", "header", "vi", cache.generation(b), &menu("của B"));
        assert_eq!(cache.get(a, "", "header", "vi").map(|m| m.location), Some("của A".to_owned()));
        assert_eq!(cache.get(b, "", "header", "vi").map(|m| m.location), Some("của B".to_owned()));
        cache.invalidate(a);
        assert!(cache.get(a, "", "header", "vi").is_none());
        assert!(cache.get(b, "", "header", "vi").is_some());
    }

    #[test]
    fn cach_ly_website_trong_mot_khach() {
        let cache = PublicCache::new(60);
        let t = tenant(1);
        cache.put(t, "ha-noi", "header", "vi", cache.generation(t), &menu("Hà Nội"));
        assert!(
            cache.get(t, "", "header", "vi").is_none(),
            "không `site` không lấy bản của website"
        );
        assert!(cache.get(t, "sai-gon", "header", "vi").is_none(), "website khác");
        assert!(cache.get(t, "ha-noi", "header", "vi").is_some());
    }

    #[test]
    fn ket_qua_dung_truoc_lan_ghi_khong_duoc_cat() {
        let cache = PublicCache::new(60);
        let t = tenant(1);
        let before = cache.generation(t);
        cache.invalidate(t);
        cache.put(t, "", "header", "vi", before, &menu("cũ"));
        assert!(cache.get(t, "", "header", "vi").is_none());
    }

    #[test]
    fn gioi_han_so_khoa() {
        let cache = PublicCache::new(60);
        let t = tenant(1);
        for n in 0..(MAX_ENTRIES + 50) {
            cache.put(t, "", &format!("loc{n}"), "vi", 0, &menu("x"));
        }
        assert!(cache.lock().entries.len() <= MAX_ENTRIES);
    }
}
