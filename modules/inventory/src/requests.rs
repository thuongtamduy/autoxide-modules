//! Khoá chống làm hai lần của các lệnh LẬP phiếu (phiếu nhập xuất, chuyển kho, đơn mua, khai giá vốn): cùng khoá thì trả lại phiếu đã lập. Có ở thân lệnh, nên REST và MCP như nhau và
//! khoá sống mãi; `Idempotency-Key` của core chỉ giữ một thời gian và chỉ ở HTTP.
//!
//! Khoá là riêng của từng kho và từng lệnh: hai kho không đụng nhau, và hai khách gộp lại không bao giờ trùng.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::{Request, Warehouse};
use crate::keys::checked;

/// Lệnh nào.
pub(crate) const MOVEMENT: &str = "movement";
pub(crate) const TRANSFER: &str = "transfer";
pub(crate) const PURCHASE: &str = "purchase";
pub(crate) const COSTS: &str = "costs";

/// Khoá đã kiểm và thứ lệnh xin, đã băm.
#[derive(Debug, Clone)]
pub(crate) struct Once {
    command: &'static str,
    key: Option<String>,
    asked: String,
}

impl Once {
    /// `input`: cả lệnh, sau khi đã chuẩn hoá và KHÔNG gồm khoá.
    pub(crate) fn new(
        command: &'static str,
        key: Option<&str>,
        input: &impl std::fmt::Debug,
    ) -> Result<Once, Error> {
        let key = key.map(|key| checked(key.trim(), 100)).transpose()?;
        Ok(Once { command, key, asked: sha256(&format!("{input:?}")) })
    }

    /// Nhận khoá cho phiếu `document_id` sắp lập, ở đầu transaction. `Some`: lệnh này đã làm rồi, phiếu của nó đây; bên gọi bỏ transaction.
    pub(crate) async fn claim(
        &self,
        transaction: &TenantTx,
        house: &Warehouse,
        document_id: Uuid,
    ) -> Result<Option<Uuid>, Error> {
        let Some(key) = &self.key else { return Ok(None) };
        let row = Request {
            id: Uuid::now_v7(),
            tenant_id: house.tenant_id,
            org_id: house.org_id,
            warehouse_id: house.id,
            command: self.command.to_owned(),
            key: key.clone(),
            asked: self.asked.clone(),
            document_id,
            created_at: Timestamp::now(),
        };
        let target = [
            Request::TENANT_ID.key(),
            Request::WAREHOUSE_ID.key(),
            Request::COMMAND.key(),
            Request::KEY.key(),
        ];
        // Lệnh cùng khoá đang chạy dở thì chỉ mục duy nhất bắt chờ nó xong.
        if transaction.insert(row).on_conflict_do_nothing(target).exec().await? == 1 {
            return Ok(None);
        }
        let find = transaction.find::<Request>().filter(Request::WAREHOUSE_ID.eq(house.id));
        let find = find.filter(Request::COMMAND.eq(self.command.to_owned()));
        let known = find.filter(Request::KEY.eq(key.clone())).one().await?;
        let known = known.ok_or_else(|| Error::internal("a claimed key vanished"))?;
        if known.asked != self.asked {
            return Err(Error::conflict(
                "inventory.key_reused",
                "The key `{key}` was already used in this warehouse for something else; use a new key.",
            )
            .with_param("key", key));
        }
        Ok(Some(known.document_id))
    }
}
