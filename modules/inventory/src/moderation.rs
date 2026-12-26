//! Khai trường nhập của module cho module `moderation` ("nếu có"): KHÔNG trường nào được quét. Mọi chữ người ta gõ ở kho (mã, tên kho, địa chỉ,
//! ghi chú, số chứng từ) chỉ nhân viên thấy; website chỉ hỏi được "còn hàng hay không". Tên, ảnh hàng là của `catalog`, quét ở đó. Thêm trường
//! nhập mới thì khai ở [`FIELDS`]: test `khai_du_moi_truong_nhap` đỏ khi thiếu.

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use moderation::api::{Field, Kind, Record, Source, Want};
use uuid::Uuid;

pub(crate) struct Declared;

const FIELDS: &[Field] = &[
    Field::skip(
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
    Field::skip(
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

#[autoxide_kernel::async_trait]
impl Source for Declared {
    fn module(&self) -> &'static str {
        "inventory"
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
