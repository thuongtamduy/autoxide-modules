//! Địa chỉ email: HMAC theo khách, hộp thư để đếm, token của link trong thư. Dạng địa chỉ kiểm ở `email.rs`.
//!
//! HMAC là thứ còn lại sau khi một người yêu cầu xoá dữ liệu: đủ để không gửi lại cho họ và để tra nhật ký khi họ đưa lại
//! email, mà không đọc ngược ra được địa chỉ nếu không có khoá của máy chủ. Khoá gốc đổi (`AUTOXIDE_SECRET_KEY_PREVIOUS`)
//! thì dòng cũ mang HMAC của khoá cũ, và dữ liệu từng đến từ khách khác thì mang HMAC của khách đó ([`EarlierKey`]): luôn TRA bằng mọi khoá
//! ([`Hashes::all`]), GHI bằng khoá hiện tại.

use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::secret::{SecretKey, hex, hmac_sha256};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use uuid::Uuid;

use modules_common::contact;

const ADDRESS_PURPOSE: &str = "engage/newsletter-address/v1";
const TOKEN_PURPOSE: &str = "engage/newsletter-token/v1";

/// Email đã chuẩn hoá (bỏ khoảng trắng, chữ thường), hay lỗi của trường `field`.
pub(crate) fn checked(raw: &str, field: &str, problems: &mut Vec<FieldError>) -> Option<String> {
    let email = contact::normalized(raw);
    if email.is_none() {
        problems.push(FieldError::new(
            field.to_owned(),
            "email",
            "must be an email address like `name@example.com`",
        ));
    }
    email
}

/// Hộp thư mà `email` tới, để đếm số thư xác nhận: bỏ phần `+nhãn`, và dấu chấm trong tên Gmail. Chỉ dùng để đếm.
pub(crate) fn mailbox(email: &str) -> String {
    let Some((name, domain)) = email.rsplit_once('@') else { return email.to_owned() };
    let name = name.split('+').next().unwrap_or(name);
    if matches!(domain, "gmail.com" | "googlemail.com") {
        return format!("{}@gmail.com", name.replace('.', ""));
    }
    format!("{name}@{domain}")
}

/// Khách khác mà khoá của họ đã băm một phần địa chỉ khách này đang giữ: bản trước cho dữ liệu đi từ khách này sang khách khác. Người đã xoá dữ liệu
/// chỉ còn lại HMAC nên không băm lại được; bỏ khoá đó thì lời từ chối của họ hết khớp và họ lại nhận thư. Chỉ đọc, không thêm dòng mới.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "engage_newsletter_home", scope = tenant)]
pub(crate) struct EarlierKey {
    pub tenant_id: TenantKey,
    /// Có thể là chính khách này: bản trước ghi cả dòng đó.
    pub home_id: Uuid,
}

/// Khoá HMAC của một khách; lấy một lần rồi băm nhiều địa chỉ (nhập danh sách).
pub(crate) struct AddressKeys(Vec<[u8; 32]>);

/// HMAC của một địa chỉ.
#[derive(Debug, Clone)]
pub(crate) struct Hashes {
    /// Bằng khoá hiện tại: giá trị để ghi.
    pub current: String,
    /// Bằng mọi khoá còn dùng được: giá trị để tra.
    pub all: Vec<String>,
}

impl AddressKeys {
    /// Khoá của khách này trước (khoá đầu là khoá để ghi), rồi các khoá ở [`EarlierKey`]. Gọi ngoài transaction ghi.
    pub(crate) async fn load(secret: &SecretKey, tenant: &TenantContext) -> Result<Self, Error> {
        let own = tenant.id();
        let mut keys = secret.verification_keys_for(own, ADDRESS_PURPOSE).await?;
        let earlier = tenant
            .db()
            .read_latest()
            .find::<EarlierKey>()
            .filter(EarlierKey::HOME_ID.ne(own.as_uuid()))
            .order_asc(EarlierKey::HOME_ID)
            .all()
            .await?;
        for row in earlier {
            let from = TenantId::from_uuid(row.home_id);
            keys.extend(secret.verification_keys_for(from, ADDRESS_PURPOSE).await?);
        }
        Ok(AddressKeys(keys))
    }

    pub(crate) fn hash(&self, email: &str) -> Result<Hashes, Error> {
        let hash = |key: &[u8; 32]| hex(&hmac_sha256(key, email.as_bytes()));
        let all: Vec<String> = self.0.iter().map(hash).collect();
        let current =
            all.first().cloned().ok_or_else(|| Error::internal("no key to hash an address"))?;
        Ok(Hashes { current, all })
    }
}

/// Phần thô của token trong link của thư `id`: 256 bit dẫn xuất từ khoá của máy chủ, không đoán được. Tính lại được từ `id`, nên job chạy
/// lại dựng đúng lá thư cũ; database chỉ giữ băm của nó (`secret::sha256`).
///
/// Link mang thêm ID khách (`tenancy::link_token`): người nhận mở link hay hộp thư gọi huỷ một chạm từ địa chỉ chung của máy chủ, không
/// header nào nói là khách nào.
pub(crate) async fn mail_token(
    secret: &SecretKey,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<String, Error> {
    let key = secret.derive_for(tenant.id(), TOKEN_PURPOSE).await?;
    Ok(hex(&hmac_sha256(&key, id.as_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cung_hop_thu_thi_dem_chung() {
        assert_eq!(mailbox("a.d.a+tin@gmail.com"), mailbox("ada@googlemail.com"));
        assert_eq!(mailbox("ada+x@example.com"), "ada@example.com");
        // Dấu chấm chỉ vô nghĩa ở Gmail.
        assert_ne!(mailbox("a.da@example.com"), mailbox("ada@example.com"));
    }
}
