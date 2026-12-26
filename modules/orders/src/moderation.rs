//! Khai trường nhập của module cho module `moderation` ("nếu có"): KHÔNG trường nào được quét. Chữ trong một đơn (tên, địa chỉ, ghi chú, lý do trả hàng) là dữ liệu cá nhân của một
//! người, chỉ người đó và nhân viên cửa hàng đọc, không bao giờ hiện cho người khác; gửi nó cho một dịch vụ AI là đưa dữ liệu cá nhân ra ngoài mà không ai cần. Chữ cửa hàng viết
//! cho người mua (tên cách giao, hướng dẫn chuyển khoản) do người có quyền `orders.manage` gõ. Thêm trường nhập mới thì khai ở [`FIELDS`]: test `khai_du_moi_truong_nhap` đỏ khi thiếu.

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use moderation::api::{Field, Kind, Record, Source, Want};
use uuid::Uuid;

pub(crate) struct Declared;

const FIELDS: &[Field] = &[
    Field::skip(
        "A code, a key, a number or a fixed choice: not text for readers.",
        &[
            "CancelGuestOrderRequest.number",
            "CancelGuestOrderRequest.reason",
            "CancelMyOrderRequest.reason",
            "CancelOrderRequest.reason",
            "CheckOutRequest.checkout_key",
            "CheckOutRequest.commune_code",
            "CheckOutRequest.discount_codes",
            "CheckOutRequest.locale",
            "CheckOutRequest.payment_method",
            "CheckOutRequest.province_code",
            "CheckOutRequest.shipping_method",
            "CreateOrderRequest.commune_code",
            "CreateOrderRequest.discount_codes",
            "CreateOrderRequest.key",
            "CreateOrderRequest.locale",
            "CreateOrderRequest.payment_method",
            "CreateOrderRequest.percent",
            "CreateOrderRequest.province_code",
            "CreateOrderRequest.shipping_method",
            "CreateReturnRequest.key",
            "CreateReturnRequest.reason",
            "CreateShippingMethodRequest.province_codes",
            "GuestOrderRequest.number",
            "LowerOrderPriceRequest.percent",
            "MergeCartRequest.locale",
            "OwnOrderSettings.shipping_tax_category",
            "OwnOrderSettings.tax_method",
            "PayGuestOrderRequest.gateway",
            "PayGuestOrderRequest.number",
            "PayGuestOrderRequest.return_url",
            "PayMyOrderRequest.gateway",
            "PayMyOrderRequest.return_url",
            "QuoteCheckoutRequest.commune_code",
            "QuoteCheckoutRequest.discount_codes",
            "QuoteCheckoutRequest.locale",
            "QuoteCheckoutRequest.payment_method",
            "QuoteCheckoutRequest.province_code",
            "QuoteCheckoutRequest.shipping_method",
            "RecordPaymentRequest.key",
            "RecordPaymentRequest.method",
            "RecordPaymentRequest.reference",
            "RefundOrderRequest.key",
            "RefundOrderRequest.method",
            "RefundOrderRequest.reference",
            "SettleRefundRequest.reference",
            "RequestGuestReturnRequest.key",
            "RequestGuestReturnRequest.number",
            "RequestGuestReturnRequest.reason",
            "RequestReturnRequest.key",
            "RequestReturnRequest.reason",
            "SetCartLineRequest.locale",
            "ShipOrderRequest.tracking_code",
            "UpdateOrderRequest.commune_code",
            "UpdateOrderRequest.province_code",
            "UpdateShippingMethodRequest.province_codes",
            "ViewCartRequest.locale",
            "WithdrawGuestReturnRequest.number",
        ],
    ),
    Field::skip(
        "Personal data of one order: only its buyer and the staff of the shop read it, never the public.",
        &[
            "ApproveReturnRequest.answer",
            "CancelGuestOrderRequest.note",
            "CancelMyOrderRequest.note",
            "CancelOrderRequest.note",
            "CheckOutRequest.email",
            "CheckOutRequest.line",
            "CheckOutRequest.name",
            "CheckOutRequest.note",
            "CheckOutRequest.phone",
            "CheckOutRequest.recipient_name",
            "CheckOutRequest.recipient_phone",
            "CreateOrderRequest.email",
            "CreateOrderRequest.label",
            "CreateOrderRequest.line",
            "CreateOrderRequest.name",
            "CreateOrderRequest.note",
            "CreateOrderRequest.phone",
            "CreateOrderRequest.recipient_name",
            "CreateOrderRequest.recipient_phone",
            "CreateOrderRequest.staff_note",
            "CreateReturnRequest.note",
            "LowerOrderPriceRequest.label",
            "QuoteCheckoutRequest.line",
            "QuoteCheckoutRequest.recipient_name",
            "QuoteCheckoutRequest.recipient_phone",
            "RecordPaymentRequest.note",
            "RefundOrderRequest.note",
            "RejectReturnRequest.answer",
            "SettleRefundRequest.note",
            "ReversePaymentRequest.note",
            "RequestGuestReturnRequest.note",
            "RequestReturnRequest.note",
            "ShipOrderRequest.carrier",
            "UndeliverOrderRequest.note",
            "UpdateOrderRequest.line",
            "UpdateOrderRequest.recipient_name",
            "UpdateOrderRequest.recipient_phone",
            "UpdateOrderRequest.staff_note",
        ],
    ),
    Field::skip(
        "Written by whoever sets how the shop sells: the name of a delivery method, how to pay.",
        &[
            "CreateShippingMethodRequest.name",
            "OwnOrderSettings.bank_instructions",
            "UpdateShippingMethodRequest.name",
        ],
    ),
];

#[autoxide_kernel::async_trait]
impl Source for Declared {
    fn module(&self) -> &'static str {
        "orders"
    }

    fn kinds(&self) -> &'static [Kind] {
        &[]
    }

    fn fields(&self) -> &'static [Field] {
        FIELDS
    }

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
