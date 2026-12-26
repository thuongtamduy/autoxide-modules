//! Khai trường nhập của module cho module `moderation` ("nếu có"): KHÔNG trường nào được quét, và vì sao. Thêm trường nhập mới thì khai ở [`FIELDS`]: test
//! `khai_du_moi_truong_nhap` đỏ khi thiếu.

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use moderation::api::{Field, Kind, Record, Source, Want};
use uuid::Uuid;

pub(crate) struct Declared;

/// Hồ sơ khách, địa chỉ không bao giờ gửi cho AI bên ngoài (chủ dự án), và cũng không ra trang nào cho người khác đọc nên không có gì để canh chừng.
const FIELDS: &[Field] = &[
    Field::skip(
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
    Field::skip(
        "What staff write about a person: personal data, never shown on the website.",
        &["CustomerNoteRequest.body"],
    ),
    Field::skip(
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
    Field::skip(
        "A code, a language, a version or a fixed choice: not text people write.",
        &[
            "CreateCustomerAddressRequest.commune_code",
            "CreateCustomerAddressRequest.country",
            "CreateCustomerAddressRequest.province_code",
            "CreateCustomerRequest.locale",
            "MergeCustomersRequest.source_version",
            "MergeCustomersRequest.take",
            "SearchCustomersRequest.cursor",
            "UpdateCustomerAddressRequest.commune_code",
            "UpdateCustomerAddressRequest.country",
            "UpdateCustomerAddressRequest.province_code",
            "UpdateCustomerRequest.locale",
            "UpdateCustomerRequest.status",
            "UpdateMyProfileRequest.locale",
        ],
    ),
];

#[autoxide_kernel::async_trait]
impl Source for Declared {
    fn module(&self) -> &'static str {
        "customers"
    }

    fn kinds(&self) -> &'static [Kind] {
        &[]
    }

    fn fields(&self) -> &'static [Field] {
        FIELDS
    }

    // Không loại bản ghi nào được quét nên không ai gọi hai hàm này.
    async fn load(
        &self,
        _: &TenantContext,
        _: &str,
        _: &[Uuid],
        _: Want,
    ) -> Result<Vec<Record>, Error> {
        Ok(Vec::new())
    }

    async fn ids_after(
        &self,
        _: &TenantContext,
        _: &str,
        _: Uuid,
        _: u64,
    ) -> Result<Vec<Uuid>, Error> {
        Ok(Vec::new())
    }
}
