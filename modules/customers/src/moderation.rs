//! Khai trường nhập của module cho bộ quét nội dung (hợp đồng `unstable::content` của core): KHÔNG trường nào được quét, và vì sao. Thêm trường nhập mới thì khai ở [`FIELDS`]: test
//! `khai_du_moi_truong_nhap` đỏ khi thiếu.

use autoxide_kernel::unstable::content::ContentField;

/// Hồ sơ khách, địa chỉ không bao giờ gửi cho AI bên ngoài (chủ dự án), và cũng không ra trang nào cho người khác đọc nên không có gì để canh chừng.
pub(crate) const FIELDS: &[ContentField] = &[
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
        &["CustomerNoteRequest.body"],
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
