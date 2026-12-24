//! Xem trước bản nháp bằng token ký: người sửa bài xin một token có hạn cho một mục, trang xem trước của website đưa
//! token đó vào endpoint công khai để đọc bản NHÁP mà không cần đăng nhập. Không lưu bảng: token tự mang đủ thông tin.
//!
//! - Ký HMAC-SHA256 bằng `APP_CONTENT_PREVIEW_SECRET` (ít nhất 32 ký tự). Không đặt thì tính năng tắt
//!   (`content.preview_disabled`); module không tự sinh secret. Đổi secret: mọi token cũ thôi dùng được.
//! - Dạng token: `<hex(ID mục 16 byte ‖ hạn dùng 8 byte)>.<hex(chữ ký 32 byte)>` — chữ thường, dài cố định.
//! - Phần được ký gồm nhãn mục đích, ID khách, ID mục, hạn dùng: token của khách A gửi tới khách B thì chữ ký không
//!   khớp, như token sai. Bài bị xoá: không còn mục để đọc, cũng như token sai.
//! - Token sai, hết hạn, của khách khác, mục đã xoá: cùng một lỗi 404 `content.preview_token_invalid`, không lộ lý do.

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting, parse_in_range};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use uuid::Uuid;

use autoxide_kernel::access::Principal;

use crate::permissions::CONTENT_WRITE;

use crate::ai_label::{AiLabel, EntryAi};
use crate::service::Entry;

pub(crate) const PREVIEW_SECRET: Setting = Setting::new(
    "APP_CONTENT_PREVIEW_SECRET",
    "Key that signs draft preview links: a random string of at least 32 characters (e.g. `openssl rand -base64 48`). \
     When unset, draft previews are off. Changing it makes every preview link issued before unusable. Use a different \
     value on each environment (staging, production).",
)
.secret();

pub(crate) const PREVIEW_TTL_SECONDS: Setting = Setting::new(
    "APP_CONTENT_PREVIEW_TTL_SECONDS",
    "How long a draft preview link stays valid, in seconds (60 to 86400).",
)
.with_default("600");

const SECRET_MIN_LENGTH: usize = 32;
const TTL_MIN_SECONDS: u32 = 60;
/// Trần một ngày: link xem trước là để xem nhanh, không phải link chia sẻ lâu dài.
const TTL_MAX_SECONDS: u32 = 86_400;

/// Nhãn mục đích đứng đầu phần được ký: khoá này có dùng vào việc khác thì chữ ký của việc này không lẫn sang việc kia.
/// Đổi dạng token thì đổi nhãn (`v2`), token dạng cũ tự thành sai.
const LABEL: &[u8] = b"autoxide-modules/content/preview/v1";

/// ID mục (16 byte) + hạn dùng (giây Unix, 8 byte big-endian).
const PAYLOAD_BYTES: usize = 24;
const SIGNATURE_BYTES: usize = 32;
/// Độ dài token: hai phần hex và dấu chấm.
const TOKEN_LENGTH: usize = PAYLOAD_BYTES * 2 + 1 + SIGNATURE_BYTES * 2;

type HmacSha256 = Hmac<Sha256>;

/// Cấu hình xem trước, đọc ở `Module::configure`.
// Không `derive(Debug)`: in cấu hình ra log thì lộ secret. `Arc<[u8]>`: sao cấu hình (mỗi service một bản) chỉ sao con
// trỏ, không sao secret.
#[derive(Clone)]
pub(crate) struct PreviewConfig {
    secret: Option<Arc<[u8]>>,
    ttl_seconds: u32,
}

impl Default for PreviewConfig {
    fn default() -> Self {
        PreviewConfig { secret: None, ttl_seconds: 600 }
    }
}

impl std::fmt::Debug for PreviewConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewConfig")
            .field("secret", &self.secret.as_ref().map(|_| "<set>"))
            .field("ttl_seconds", &self.ttl_seconds)
            .finish()
    }
}

impl PreviewConfig {
    /// Đọc hai biến; secret quá ngắn hay hạn ngoài khoảng thì khởi động báo nêu tên biến (không in giá trị secret).
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<PreviewConfig, Invalid> {
        let secret = reader.optional_with(&PREVIEW_SECRET, |raw| {
            if raw.chars().count() < SECRET_MIN_LENGTH {
                Err(format!(
                    "must be at least {SECRET_MIN_LENGTH} characters long; generate one with `openssl rand -base64 48`"
                ))
            } else {
                Ok(Arc::<[u8]>::from(raw.as_bytes()))
            }
        })?;
        let ttl_seconds = reader.get_with(&PREVIEW_TTL_SECONDS, |raw| {
            parse_in_range(raw.trim(), TTL_MIN_SECONDS, TTL_MAX_SECONDS)
        })?;
        Ok(PreviewConfig { secret, ttl_seconds })
    }
}

/// Phát và mở token xem trước. Đọc mục qua `tenant.db()`: handle tự lọc theo khách của request.
pub(crate) struct PreviewService {
    config: PreviewConfig,
}

impl PreviewService {
    pub(crate) fn new(config: PreviewConfig) -> Self {
        PreviewService { config }
    }

    /// Token xem trước mục `id` của khách `tenant` và lúc nó hết hạn. Mục không có: `content.entry_not_found`
    /// (người gọi đã đăng nhập, có quyền sửa bài, nên được biết).
    pub(crate) async fn issue(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(String, Timestamp), Error> {
        let secret = self.secret()?;
        let entry = latest(tenant, id).await?.ok_or_else(|| crate::service::not_found(id))?;
        // `content.write` ở nút của mục (C16); ngoài phạm vi đọc: như không có.
        let read = tenant.db().read_latest();
        crate::scope::early(principal, &read, &CONTENT_WRITE, entry.org_id, || {
            crate::service::not_found(id)
        })
        .await?;
        if entry.restricted {
            return Err(crate::restrictions::entry_restricted(id));
        }
        let expires = Timestamp::now() + Duration::from_secs(i64::from(self.config.ttl_seconds));
        // Hạn tính theo giây: làm tròn xuống giây để `expires_at` trả về đúng bằng hạn ghi trong token.
        let expires_seconds = expires.as_unix_seconds();
        let expires = Timestamp::from_unix_seconds(expires_seconds)
            .ok_or_else(|| Error::internal("preview expiry out of range"))?;
        let token = sign(secret, tenant.id(), entry.id, expires_seconds)?;
        Ok((token, expires))
    }

    /// Bản nháp của mục trong token, cho khách `tenant` của request. Token sai, hết hạn, của khách khác, mục đã xoá:
    /// `content.preview_token_invalid`.
    ///
    /// Trả kèm nhãn AI của bản nháp (dòng `content_entry_ai`; mục cũ không có dòng: `none`), để trang xem trước hiện
    /// thông báo AI như website sẽ hiện sau khi đăng.
    pub(crate) async fn open(
        &self,
        tenant: &TenantContext,
        token: &str,
    ) -> Result<(Entry, String), Error> {
        let secret = self.secret()?;
        let id = verify(secret, tenant.id(), token, Timestamp::now().as_unix_seconds())?;
        let entry = latest(tenant, id).await?.ok_or_else(invalid)?;
        if entry.restricted {
            // Link phát trước lúc ẩn: ai có link cũng là người ngoài.
            return Err(crate::public::restricted());
        }
        let label = tenant
            .db()
            .read_latest()
            .find::<EntryAi>()
            .filter(EntryAi::ENTRY_ID.eq(id))
            .one()
            .await?
            .map_or_else(|| AiLabel::None.as_str().to_owned(), |row| row.label);
        Ok((entry, label))
    }

    fn secret(&self) -> Result<&[u8], Error> {
        self.config.secret.as_deref().ok_or_else(|| {
            Error::unavailable(
                "content.preview_disabled",
                "Draft previews are off: the server has no APP_CONTENT_PREVIEW_SECRET.",
            )
        })
    }
}

/// Mục `id` đọc từ database chính (`read_latest`), không từ bản sao: bài vừa xoá thì token thôi mở được ngay, bài vừa
/// tạo thì xin token được ngay — không chờ bản sao đuổi kịp.
async fn latest(tenant: &TenantContext, id: Uuid) -> Result<Option<Entry>, Error> {
    tenant.db().read_latest().find::<Entry>().filter(Entry::ID.eq(id)).one().await
}

/// Token cho mục `id` của khách `tenant`, hết hạn lúc `expires` (giây Unix).
pub(crate) fn sign(
    secret: &[u8],
    tenant: TenantId,
    id: Uuid,
    expires: i64,
) -> Result<String, Error> {
    let payload = payload(id, expires);
    let signature = mac(secret, tenant, &payload)?.finalize().into_bytes();
    Ok(format!("{}.{}", hex(&payload), hex(&signature)))
}

/// ID mục trong token nếu token do đúng secret ký cho khách `tenant` và chưa hết hạn lúc `now` (giây Unix).
fn verify(secret: &[u8], tenant: TenantId, token: &str, now: i64) -> Result<Uuid, Error> {
    // Độ dài cố định, hex chữ thường: mỗi token có đúng MỘT cách viết, nên sửa bất kỳ ký tự nào (kể cả đổi hoa /
    // thường) cũng đổi byte được kiểm.
    if token.len() != TOKEN_LENGTH {
        return Err(invalid());
    }
    let (payload, signature) = token.split_once('.').ok_or_else(invalid)?;
    let payload: [u8; PAYLOAD_BYTES] = unhex(payload).ok_or_else(invalid)?;
    let signature: [u8; SIGNATURE_BYTES] = unhex(signature).ok_or_else(invalid)?;
    // Kiểm chữ ký TRƯỚC khi tin bất kỳ byte nào của phần dữ liệu. `verify_slice` của thư viện
    // `hmac` so trong thời gian không đổi: thời gian trả lời không lộ dần chữ ký đúng.
    mac(secret, tenant, &payload)?.verify_slice(&signature).map_err(|_| invalid())?;
    let (id, expires) = payload.split_at(16);
    let id = Uuid::from_slice(id).map_err(|_| invalid())?;
    let expires = i64::from_be_bytes(expires.try_into().map_err(|_| invalid())?);
    // Hạn xa hơn trần cấu hình được: không server nào phát token như vậy, từ chối luôn (phòng xa).
    if now >= expires || expires - now > i64::from(TTL_MAX_SECONDS) {
        return Err(invalid());
    }
    Ok(id)
}

fn payload(id: Uuid, expires: i64) -> [u8; PAYLOAD_BYTES] {
    let mut payload = [0u8; PAYLOAD_BYTES];
    payload[..16].copy_from_slice(id.as_bytes());
    payload[16..].copy_from_slice(&expires.to_be_bytes());
    payload
}

/// HMAC của (nhãn ‖ 0 ‖ ID khách ‖ phần dữ liệu). Nhãn và ID khách có độ dài cố định, nên không hai bộ (khách, dữ
/// liệu) khác nhau nào cho cùng một chuỗi được ký.
fn mac(secret: &[u8], tenant: TenantId, payload: &[u8]) -> Result<HmacSha256, Error> {
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(secret)
        .map_err(|error| Error::internal(format!("hmac key: {error}")))?;
    mac.update(LABEL);
    mac.update(&[0]);
    mac.update(tenant.as_uuid().as_bytes());
    mac.update(payload);
    Ok(mac)
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(char::from(HEX[usize::from(byte >> 4)]));
        text.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    text
}

/// Hex chữ thường đúng `N` byte; sai độ dài hay có ký tự khác (kể cả chữ HOA): `None`.
fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digits = text.as_bytes();
    if digits.len() != N * 2 {
        return None;
    }
    let mut bytes = [0u8; N];
    // Độ dài đã kiểm ở trên nên không còn byte lẻ; mỗi cặp `[cao, thấp]` thành một byte.
    let (pairs, _) = digits.as_chunks::<2>();
    for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
        *byte = (nibble(*high)? << 4) | nibble(*low)?;
    }
    Some(bytes)
}

fn nibble(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

// `code` là hợp đồng với client và là i18n key; bản tiếng Việt ở `locales/vi.json`.
fn invalid() -> Error {
    Error::not_found(
        "content.preview_token_invalid",
        "This preview link is invalid or has expired. Ask for a new one.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::unstable::config::ConfigSource;

    const SECRET: &[u8] = b"test-only-preview-secret-0123456789abcdef";
    const NOW: i64 = 1_800_000_000;

    fn tenant(n: u128) -> TenantId {
        TenantId::from_uuid(Uuid::from_u128(n))
    }

    fn read(pairs: &[(&str, &str)]) -> Result<PreviewConfig, String> {
        let source = ConfigSource::from_pairs(pairs.to_vec());
        let mut reader = ConfigReader::new(&source);
        let config = PreviewConfig::read(&mut reader);
        reader.finish(config).map(|(config, _)| config).map_err(|error| error.to_string())
    }

    #[test]
    fn token_dung_mo_duoc_va_tra_dung_id() {
        let id = Uuid::now_v7();
        let token = sign(SECRET, tenant(1), id, NOW + 600).unwrap();
        assert_eq!(token.len(), TOKEN_LENGTH);
        assert_eq!(verify(SECRET, tenant(1), &token, NOW).unwrap(), id);
    }

    #[test]
    fn sua_bat_ky_ky_tu_nao_cung_bi_tu_choi() {
        let token = sign(SECRET, tenant(1), Uuid::now_v7(), NOW + 600).unwrap();
        for index in 0..token.len() {
            for replacement in ['0', 'f', 'A', '.', 'z'] {
                let mut changed: Vec<char> = token.chars().collect();
                if changed[index] == replacement {
                    continue;
                }
                changed[index] = replacement;
                let changed: String = changed.into_iter().collect();
                let error = verify(SECRET, tenant(1), &changed, NOW).unwrap_err();
                assert_eq!(error.code(), "content.preview_token_invalid", "{index} {replacement}");
            }
        }
        // Thêm / bớt ký tự, chữ HOA cùng giá trị, rỗng.
        for changed in
            [format!("{token}0"), token[1..].to_owned(), token.to_uppercase(), String::new()]
        {
            assert!(verify(SECRET, tenant(1), &changed, NOW).is_err(), "{changed}");
        }
    }

    #[test]
    fn het_han_bi_tu_choi() {
        let token = sign(SECRET, tenant(1), Uuid::now_v7(), NOW + 600).unwrap();
        assert!(verify(SECRET, tenant(1), &token, NOW + 599).is_ok());
        assert!(verify(SECRET, tenant(1), &token, NOW + 600).is_err());
        assert!(verify(SECRET, tenant(1), &token, NOW + 10_000).is_err());
        // Hạn xa hơn trần (dù chữ ký đúng): từ chối.
        let far = sign(SECRET, tenant(1), Uuid::now_v7(), NOW + 86_401).unwrap();
        assert!(verify(SECRET, tenant(1), &far, NOW).is_err());
    }

    #[test]
    fn token_cua_khach_khac_hay_secret_khac_bi_tu_choi() {
        let token = sign(SECRET, tenant(1), Uuid::now_v7(), NOW + 600).unwrap();
        assert!(verify(SECRET, tenant(2), &token, NOW).is_err());
        assert!(verify(b"another-test-secret-0123456789abcdef", tenant(1), &token, NOW).is_err());
    }

    #[test]
    fn cau_hinh_mac_dinh_tat_va_secret_ngan_bi_tu_choi() {
        let config = read(&[]).unwrap();
        assert!(config.secret.is_none());
        assert_eq!(config.ttl_seconds, 600);

        let short = read(&[("APP_CONTENT_PREVIEW_SECRET", "short-secret")]).unwrap_err();
        assert!(short.contains("APP_CONTENT_PREVIEW_SECRET"), "{short}");
        assert!(!short.contains("short-secret"), "không in giá trị secret: {short}");

        let config = read(&[
            ("APP_CONTENT_PREVIEW_SECRET", "test-only-preview-secret-0123456789abcdef"),
            ("APP_CONTENT_PREVIEW_TTL_SECONDS", "120"),
        ])
        .unwrap();
        assert!(config.secret.is_some());
        assert_eq!(config.ttl_seconds, 120);
        assert!(!format!("{config:?}").contains("test-only"), "Debug không in secret");

        for ttl in ["59", "86401", "abc"] {
            let error = read(&[("APP_CONTENT_PREVIEW_TTL_SECONDS", ttl)]).unwrap_err();
            assert!(error.contains("APP_CONTENT_PREVIEW_TTL_SECONDS"), "{error}");
        }
    }
}
