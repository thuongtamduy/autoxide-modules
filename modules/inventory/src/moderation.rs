//! Khai trường nhập của module cho bộ quét nội dung (hợp đồng `unstable::content` của core): KHÔNG trường nào được quét. Mọi chữ người ta gõ ở kho (mã, tên kho, địa chỉ,
//! ghi chú, số chứng từ) chỉ nhân viên thấy; website chỉ hỏi được "còn hàng hay không". Tên, ảnh hàng là của `catalog`, quét ở đó. Thêm trường
//! nhập mới thì khai ở [`FIELDS`]: test `khai_du_moi_truong_nhap` đỏ khi thiếu.

use autoxide_kernel::unstable::content::ContentField;

pub(crate) const FIELDS: &[ContentField] = &[
    ContentField::never(
        "A code, a key, a number of a document or a fixed choice: not text for readers.",
        &[
            "CreateHoldRequest.key",
            "CreateWarehouseRequest.code",
            "CreateWarehouseRequest.serves",
            "CountLineRequest.code",
            "PostMovementRequest.code",
            "PostMovementRequest.currency",
            "PostMovementRequest.kind",
            "PostMovementRequest.reason",
            "PostMovementRequest.reference",
            "ReturnHoldRequest.key",
            "SendTransferRequest.lot",
            "SendTransferRequest.reference",
            "StartCountRequest.reference",
            "UpdateWarehouseRequest.code",
            "UpdateWarehouseRequest.serves",
        ],
    ),
    ContentField::never(
        "For staff only: names, addresses and notes of the warehouse, never shown to buyers.",
        &[
            "CreateWarehouseRequest.address",
            "CreateWarehouseRequest.name",
            "PostMovementRequest.note",
            "SendTransferRequest.note",
            "StartCountRequest.note",
            "UpdateWarehouseRequest.address",
            "UpdateWarehouseRequest.name",
        ],
    ),
];
