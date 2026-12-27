//! Khai trường nhập của module cho bộ quét nội dung (hợp đồng `unstable::content` của core): KHÔNG trường nào được quét. Ghi chú của kiện chỉ nhân viên đọc và có thể nói về một
//! người mua cụ thể; chữ cửa hàng viết về cách giao do người có quyền `shipping.manage` gõ. Thêm trường nhập mới thì khai ở [`FIELDS`]: test `khai_du_moi_truong_nhap` đỏ khi thiếu.

use autoxide_kernel::unstable::content::ContentField;

pub(crate) const FIELDS: &[ContentField] = &[
    ContentField::never(
        "A code, a key, a number or a fixed choice: not text for readers.",
        &[
            "CreateDeliveryServiceRequest.carrier",
            "CreateDeliveryServiceRequest.carrier_service",
            "CreateDeliveryServiceRequest.inspection",
            "CreateDeliveryServiceRequest.kind",
            "CreateDeliveryZoneRequest.commune_code",
            "CreateDeliveryZoneRequest.province_code",
            "CreateParcelRequest.tracking_code",
            "GuestParcelsRequest.number",
            "POST /shipping/webhooks/{carrier}/{token}",
            "QuoteDeliveryRequest.commune_code",
            "QuoteDeliveryRequest.province_code",
            "RecordParcelStatusRequest.reason",
            "RecordParcelStatusRequest.status",
            "SetParcelSenderRequest.commune_code",
            "SetParcelSenderRequest.phone",
            "SetParcelSenderRequest.province_code",
            "UpdateDeliveryServiceRequest.carrier",
            "UpdateDeliveryServiceRequest.carrier_service",
            "UpdateDeliveryServiceRequest.inspection",
            "UpdateDeliveryServiceRequest.kind",
            "UpdateDeliveryZoneRequest.commune_code",
            "UpdateDeliveryZoneRequest.province_code",
            "UpdateParcelRequest.tracking_code",
        ],
    ),
    ContentField::never(
        "Words of staff about one parcel, its cash or a fee table: they may be about its buyer, and the public never reads them.",
        &[
            "CancelParcelRequest.note",
            "CheckCashCollectionRequest.note",
            "CloseParcelRequest.note",
            "CreateDeliveryTariffRequest.note",
            "CreateParcelRequest.carrier_name",
            "CreateParcelRequest.note",
            "RecordParcelStatusRequest.note",
            "UpdateParcelRequest.carrier_name",
            "UpdateParcelRequest.note",
        ],
    ),
    ContentField::never(
        "Written by whoever sets how the shop delivers: names and texts about ways to deliver, the address goods are sent from.",
        &[
            "CreateDeliveryServiceRequest.description",
            "CreateDeliveryServiceRequest.name",
            "CreateDeliveryZoneRequest.name",
            "SetParcelSenderRequest.line",
            "SetParcelSenderRequest.name",
            "UpdateDeliveryServiceRequest.description",
            "UpdateDeliveryServiceRequest.name",
            "UpdateDeliveryZoneRequest.name",
        ],
    ),
];
