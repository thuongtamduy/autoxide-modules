//! Khai trường nhập của module cho bộ quét nội dung (hợp đồng `unstable::content` của core): chỉ quét chữ của chương trình khách hàng thường xuyên, thứ hiện cho mọi người mua; hồ sơ khách thì
//! không, và vì sao. Thêm trường nhập mới thì khai ở [`FIELDS`]: test
//! `khai_du_moi_truong_nhap` đỏ khi thiếu.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::content::{
    ContentField, ContentKind, ContentRecord, ContentSource, Want,
};
use modules_common::scope;
use uuid::Uuid;

use crate::law::today;
use crate::loyalty::entity::{Tier, Version};
use crate::permissions::CUSTOMERS_READ;

/// Quy tắc của chương trình: tên, thể lệ, tên và quyền lợi của hạng.
const RULES: &str = "customers.loyalty_version";

pub(crate) const KINDS: &[ContentKind] = &[ContentKind::new(
    RULES,
    "loyalty programme",
    "/api/v1/customers/loyalty/versions/{id}",
    CUSTOMERS_READ.permission(),
)
.changed_by(&["customers.loyalty_changed"])];

/// Hồ sơ khách, địa chỉ không bao giờ gửi cho AI bên ngoài (chủ dự án), và cũng không ra trang nào cho người khác đọc nên không có gì để canh chừng.
pub(crate) const FIELDS: &[ContentField] = &[
    ContentField::outside(
        RULES,
        "name",
        &["LoyaltyVersionRequest.name", "LoyaltyVersionRequest.name_en"],
    ),
    ContentField::outside(
        RULES,
        "terms",
        &[
            "LoyaltyVersionRequest.benefits",
            "LoyaltyVersionRequest.benefits_en",
            "LoyaltyVersionRequest.terms",
            "LoyaltyVersionRequest.terms_en",
        ],
    ),
    ContentField::never(
        "The record of a legal duty: who runs the programme, where, and why a change was allowed.",
        &[
            "LoyaltyVersionRequest.area",
            "LoyaltyVersionRequest.seller_address",
            "LoyaltyVersionRequest.seller_name",
            "LoyaltyVersionRequest.seller_phone",
            "LoyaltyVersionRequest.worse_reason",
        ],
    ),
    ContentField::never(
        "Personal data of a customer: never sent to an AI provider, and shown to nobody but the shop and the customer.",
        &[
            "CreateCustomerAddressRequest.line",
            "CreateCustomerAddressRequest.recipient_name",
            "CreateCustomerAddressRequest.recipient_phone",
            "CreateCustomerRequest.birth_date",
            "CreateCustomerRequest.email",
            "CreateCustomerRequest.gender",
            "CreateCustomerRequest.name",
            "CreateCustomerRequest.phone",
            "ImportCustomersRequest.csv",
            "ImportCustomersRequest.source",
            "ImportPointsRequest.csv",
            "JoinLoyaltyRequest.identity_number",
            "SearchCustomersRequest.q",
            "UpdateCustomerAddressRequest.line",
            "UpdateCustomerAddressRequest.recipient_name",
            "UpdateCustomerAddressRequest.recipient_phone",
            "UpdateCustomerRequest.birth_date",
            "UpdateCustomerRequest.email",
            "UpdateCustomerRequest.gender",
            "UpdateCustomerRequest.name",
            "UpdateCustomerRequest.phone",
            "UpdateMyProfileRequest.birth_date",
            "UpdateMyProfileRequest.email",
            "UpdateMyProfileRequest.gender",
            "UpdateMyProfileRequest.name",
            "UpdateMyProfileRequest.phone",
        ],
    ),
    ContentField::never(
        "What staff write about a person: personal data, never shown on the website.",
        &[
            "AdjustPointsRequest.note",
            "CustomerNoteRequest.body",
            "ImportPointsRequest.note",
            "SetCustomerTierRequest.note",
        ],
    ),
    ContentField::never(
        "For staff only, never shown to buyers: how the shop sorts its customers, sometimes in words about people.",
        &[
            "CreateCustomerGroupRequest.description",
            "CreateCustomerGroupRequest.name",
            "CreateCustomerLabelRequest.name",
            "UpdateCustomerGroupRequest.description",
            "UpdateCustomerGroupRequest.name",
            "UpdateCustomerLabelRequest.name",
        ],
    ),
    ContentField::never(
        "A code, a language, a version or a fixed choice: not text people write.",
        &[
            "AdjustPointsRequest.key",
            "AdjustPointsRequest.reason",
            "CreateCustomerAddressRequest.commune_code",
            "CreateCustomerAddressRequest.country",
            "CreateCustomerAddressRequest.province_code",
            "CreateCustomerRequest.locale",
            "ImportPointsRequest.key",
            "LoyaltyVersionRequest.currency",
            "LoyaltyVersionRequest.tier_basis",
            "MergeCustomersRequest.source_version",
            "MergeCustomersRequest.take",
            "SearchCustomersRequest.cursor",
            "UpdateCustomerAddressRequest.commune_code",
            "UpdateCustomerAddressRequest.country",
            "UpdateCustomerAddressRequest.province_code",
            "UpdateCustomerRequest.checked",
            "UpdateCustomerRequest.locale",
            "UpdateCustomerRequest.status",
            "UpdateMyProfileRequest.locale",
        ],
    ),
];

pub(crate) struct Declared;

#[autoxide_kernel::async_trait]
impl ContentSource for Declared {
    async fn load(
        &self,
        tenant: &TenantContext,
        kind: &str,
        ids: &[Uuid],
        _want: Want,
    ) -> Result<Vec<ContentRecord>, Error> {
        if kind != RULES {
            return Ok(Vec::new());
        }
        let (read, today) = (tenant.db().read_latest(), today());
        let find = read.find::<Version>().filter(Version::ID.is_in(ids.iter().copied()));
        let versions = find.all().await?;
        let find = read.find::<Tier>().filter(Tier::VERSION_ID.is_in(ids.iter().copied()));
        let tiers = find.order_asc(Tier::RANK).all().await?;
        let records = versions.into_iter().map(|row| {
            // Quy tắc chưa tới ngày thì chưa ai ngoài cửa hàng thấy.
            let public = row.starts_on <= today;
            let mut record =
                ContentRecord::new(row.id, scope::root(tenant), row.name.as_str(), public);
            record.text("name", Some("vi"), row.name);
            record.text("name", Some("en"), row.name_en.unwrap_or_default());
            record.text("terms", Some("vi"), row.terms);
            record.text("terms", Some("en"), row.terms_en.unwrap_or_default());
            for tier in tiers.iter().filter(|tier| tier.version_id == row.id) {
                record.text("name", Some("vi"), tier.name.clone());
                record.text("name", Some("en"), tier.name_en.clone().unwrap_or_default());
                record.text("terms", Some("vi"), tier.benefits.clone().unwrap_or_default());
                record.text("terms", Some("en"), tier.benefits_en.clone().unwrap_or_default());
            }
            record
        });
        Ok(records.collect())
    }

    async fn ids_after(
        &self,
        tenant: &TenantContext,
        kind: &str,
        after: Uuid,
        limit: u64,
    ) -> Result<Vec<Uuid>, Error> {
        if kind != RULES {
            return Ok(Vec::new());
        }
        let read = tenant.db().read_latest();
        let find = read.find::<Version>().filter(Version::ID.gt(after));
        let ids = find.order_asc(Version::ID).limit(limit).select((Version::ID,)).all().await?;
        Ok(ids.into_iter().map(|(id,)| id).collect())
    }
}
