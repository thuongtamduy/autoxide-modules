//! Phiên bản của một dòng (`updated_at`), dùng cho `If-Match` ở form và bình luận.

use autoxide_kernel::time::{Duration, Timestamp};

/// Phiên bản kế tiếp của một dòng (`updated_at`): luôn lớn hơn phiên bản trước, kể cả khi hai lần sửa rơi vào cùng một
/// micro giây hay đồng hồ máy chủ lùi — không thì `If-Match` cũ vẫn khớp.
pub(crate) fn next_version(previous: Timestamp) -> Timestamp {
    let after = previous.checked_add(Duration::from_micros(1)).unwrap_or(previous);
    Timestamp::now().max(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phien_ban_luon_tang() {
        let future = Timestamp::now().checked_add(Duration::from_hours(1)).unwrap();
        assert!(next_version(future) > future);
    }
}
