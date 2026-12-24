//! Giới hạn số lần gửi của endpoint công khai (gửi form, đăng ký bản tin, bình luận, báo vi phạm), đếm bằng `throttle` của core
//! trong bảng `engage_throttle`: đúng cả khi chạy nhiều máy chủ, khoá là HMAC nên bảng không chứa địa chỉ IP hay email, core tự
//! dọn dòng cũ. Token form và câu đố chống máy là việc của `antispam` (`forms/submit.rs`, `newsletter/signup.rs`).

use std::net::IpAddr;

use autoxide_kernel::error::Error;
use autoxide_kernel::module::Manifest;
use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::throttle::{Outcome, Throttle, address_key};
use autoxide_kernel::time::Duration;

pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest.retention([RetentionPolicy::new(
        "engage.submission_counters",
        "How often a network address, email or account sent something, as a keyed hash, and the used form tokens: deleted within hours after the counted period (at most a day) ends.",
        DataCategory::Security,
        Keep::Days(2),
    )])
}

/// Bộ đếm `limit` lần trong `window` (tối đa một ngày), trên bảng của module.
pub(crate) fn throttle(limit: u32, window: Duration) -> Result<Throttle, Error> {
    let window = window
        .to_std()
        .ok_or_else(|| Error::internal("the window of a submission limit is negative"))?;
    Throttle::new("engage", limit, window)
}

/// Khoá đếm của việc `action` theo địa chỉ mạng (IPv4 từng địa chỉ, IPv6 gom /64). Không biết địa chỉ (chỉ gặp khi request không
/// qua socket) thì mọi người gửi như vậy chung một khoá: chặn nhầm còn hơn bỏ giới hạn.
pub(crate) fn by_network(action: &str, ip: Option<IpAddr>) -> String {
    ip.map_or_else(|| format!("{action}:unknown"), |ip| address_key(action, ip))
}

/// Đếm một lần của khoá `key` ([`by_network`], hay `<việc>:<người gửi>`). `None`: được gửi; `Some(giây)`: đã đủ `limit` lần trong
/// `window`, chờ chừng ấy giây.
///
/// Quy ước chung của ba phần: quá trần theo địa chỉ hay tài khoản thì trả [`too_many`] (429); quá trần theo EMAIL thì im lặng trả
/// lời như đã nhận — nói ra là cho biết địa chỉ đó đang được dùng.
///
/// Ghi bằng kết nối riêng: gọi TRƯỚC transaction ghi của việc đó, không gọi bên trong.
pub(crate) async fn hit(
    tenant: &TenantContext,
    key: &str,
    limit: u32,
    window: Duration,
) -> Result<Option<u64>, Error> {
    Ok(match throttle(limit, window)?.hit(tenant, key).await? {
        Outcome::Allowed => None,
        Outcome::Limited { retry_after } => Some(retry_after),
    })
}

/// Trả lại các lượt [`hit`] đã đếm của một lần gửi rốt cuộc không được ghi: gửi lại một token đã dùng không được ăn vào trần theo email hay
/// theo form, thứ người khác cũng chịu.
pub(crate) async fn refund(
    tenant: &TenantContext,
    counted: &[(String, u32)],
    window: Duration,
) -> Result<(), Error> {
    for (key, limit) in counted {
        throttle(*limit, window)?.refund(tenant, key).await?;
    }
    Ok(())
}

/// Token form đã dùng: gửi lại đúng lần đó (`kept` là dấu vân tay giữ lúc ấy) thì trả lời như lần đầu; là một lần gửi KHÁC thì lỗi — im
/// lặng thì người vừa sửa email gõ sai tưởng đã gửi xong.
pub(crate) fn same_submission(kept: Option<&str>, print: &str) -> Result<(), Error> {
    if kept == Some(print) {
        return Ok(());
    }
    Err(Error::bad_request(
        "engage.form_token_used",
        "This form was already sent. Load it again, then send your changes.",
    ))
}

/// Như [`hit`], quá trần thì lỗi 429.
pub(crate) async fn check(
    tenant: &TenantContext,
    key: &str,
    limit: u32,
    window: Duration,
) -> Result<(), Error> {
    hit(tenant, key, limit, window).await?.map_or(Ok(()), |wait| Err(too_many(wait)))
}

/// 429 chung của ba phần, kèm `Retry-After`.
pub(crate) fn too_many(seconds: u64) -> Error {
    Error::too_many_requests(
        "engage.too_many_submissions",
        "Too many submissions. Try again in {seconds} seconds.",
    )
    .with_param("seconds", seconds.to_string())
    .with_retry_after(seconds)
}
