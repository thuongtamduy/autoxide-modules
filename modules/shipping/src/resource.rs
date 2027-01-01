//! Tên kiện cho phần còn lại của chương trình (`autoxide_kernel::resource`): nơi chỉ giữ khoá `shipping.parcel:<id>` (file đang dùng ở đâu, file của một
//! bản ghi, trang hoạt động) hỏi ở đây xem người gọi có được biết kiện đó không, và nó tên gì.
//!
//! - File gắn vào kiện chỉ có nhãn (`labels.rs`), mà nhãn mang tên, số điện thoại, địa chỉ người mua. Nên phải có CẢ quyền in nhãn lẫn quyền xem kiện,
//!   ở nút của kiện. Core hỏi một câu chung cho file và cho trang hoạt động, không nói hỏi để làm gì: theo điều kiện chặt hơn.
//! - Tên là mã kiện, không bao giờ có gì về người mua: nó ra ở màn của module khác, nơi không ghi nhật ký đọc dữ liệu cá nhân.
//! - Core không kiểm lại gì sau câu trả lời này. ID sai dạng, không có, không được xem thì vắng như nhau, không báo lỗi.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::resource::{Resource, ResourceResolver};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::Parcel;
use crate::permissions::{SHIPPING_LABELS, SHIPPING_READ};

/// Loại bản ghi của kiện, cũng là đầu khoá liên kết file của nhãn.
pub(crate) const PARCEL: &str = "shipping.parcel";

const NO_OWNER: Option<Col<Parcel, Uuid>> = None;

pub(crate) struct Parcels;

// `#[async_trait]`: core gọi qua `dyn ResourceResolver`.
#[autoxide_kernel::async_trait]
impl ResourceResolver for Parcels {
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        _language: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        let ids: Vec<Uuid> = ids.iter().filter_map(|id| id.parse().ok()).collect();
        // Lỗi ở đây là "không có quyền" hay "phải xác nhận lại": chỗ hỏi tên không đòi được gì, nên coi như không thấy kiện nào.
        let (Ok(listed), Ok(labelled)) = (
            caller.scope(&SHIPPING_READ, Parcel::ORG_ID, NO_OWNER),
            caller.scope(&SHIPPING_LABELS, Parcel::ORG_ID, NO_OWNER),
        ) else {
            return Ok(HashMap::new());
        };
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let read = tenant.db().read_latest();
        let find = read.find::<Parcel>().filter(Parcel::ID.is_in(ids));
        let find = find.filter(listed).filter(labelled);
        let rows = find.select((Parcel::ID, Parcel::NUMBER)).all().await?;
        Ok(rows.into_iter().map(|(id, number)| (id.to_string(), Resource::new(number))).collect())
    }
}
