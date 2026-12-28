//! Khoá chống làm hai lần của các lệnh LẬP phiếu (phiếu nhập xuất, chuyển kho, đơn mua, khai giá vốn): cùng khoá thì trả lại phiếu đã lập. Có ở thân lệnh, nên REST và MCP như nhau và
//! khoá sống mãi; `Idempotency-Key` của core chỉ giữ một thời gian và chỉ ở HTTP.
//!
//! Khoá là riêng của từng kho và từng lệnh: hai kho không đụng nhau, và hai khách gộp lại không bao giờ trùng.

use autoxide_kernel::db::{Queries as _, TenantLatest, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::time::Timestamp;
use modules_money::Money;
use serde::Serialize;
use uuid::Uuid;

use crate::costs::{CostInput, CostLine, NewCost};
use crate::entity::{Request, Warehouse};
use crate::keys::checked;
use crate::movements::{LotInput, MovementInput, MovementLine};
use crate::purchases::{PurchaseInput, PurchaseLineInput};
use crate::transfers::{TransferInput, TransferLineInput};

/// Lệnh nào.
pub(crate) const MOVEMENT: &str = "movement";
pub(crate) const TRANSFER: &str = "transfer";
pub(crate) const PURCHASE: &str = "purchase";
pub(crate) const COSTS: &str = "costs";

/// Thứ một lệnh xin, dưới dạng chữ để so lệnh gọi lại với lệnh cũ. Chữ này đã băm vào database và sống lâu hơn một bản phát hành, nên nó là danh sách GIÁ TRỊ theo thứ tự cố định:
/// đổi tên trường trong code không đổi nó. Mỗi `struct` được tháo hết từng trường, nên thêm trường mới thì ở đây không biên dịch tới khi có người quyết: thêm vào CUỐI, và chỉ khi nó
/// có giá trị, để lệnh cũ gọi lại vẫn khớp. Có test giữ nguyên văn.
pub(crate) trait Asked {
    fn asked(&self) -> Result<String, Error>;
}

fn written(value: &impl Serialize) -> Result<String, Error> {
    serde_json::to_string(value).map_err(Error::internal)
}

type LotText<'a> = (&'a str, Option<String>, Option<String>);

fn lot_text(lot: &LotInput) -> LotText<'_> {
    let LotInput { code, manufactured_on, expires_on } = lot;
    (code, manufactured_on.map(|day| day.to_string()), expires_on.map(|day| day.to_string()))
}

fn money_text(money: Money) -> (i64, &'static str) {
    (money.minor(), money.currency().code())
}

impl Asked for MovementInput {
    fn asked(&self) -> Result<String, Error> {
        let MovementInput { warehouse_id, kind, reason, reference, note, take_held, key: _, lines } =
            self;
        let lines = lines.iter().map(|line| {
            let MovementLine { variant_id, quantity, lot, unit_cost, serials } = line;
            (variant_id, quantity, lot.as_ref().map(lot_text), unit_cost.map(money_text), serials)
        });
        let lines: Vec<_> = lines.collect();
        written(&(warehouse_id, kind, reason, reference, note, take_held, lines))
    }
}

impl Asked for TransferInput {
    fn asked(&self) -> Result<String, Error> {
        let TransferInput { from_warehouse_id, to_warehouse_id, reference, note, lines } = self;
        let lines = lines.iter().map(|line| {
            let TransferLineInput { variant_id, quantity, lot, serials } = line;
            (variant_id, quantity, lot, serials)
        });
        let lines: Vec<_> = lines.collect();
        written(&(from_warehouse_id, to_warehouse_id, reference, note, lines))
    }
}

impl Asked for PurchaseInput {
    fn asked(&self) -> Result<String, Error> {
        let PurchaseInput { supplier_id, currency, reference, note, expected_on, lines } = self;
        let lines = lines.iter().map(|line| {
            let PurchaseLineInput { variant_id, quantity, unit_cost_minor } = line;
            (variant_id, quantity, unit_cost_minor)
        });
        let lines: Vec<_> = lines.collect();
        let currency = currency.map(|currency| currency.code());
        let day = expected_on.map(|day| day.to_string());
        written(&(supplier_id, currency, reference, note, day, lines))
    }
}

impl Asked for CostInput {
    fn asked(&self) -> Result<String, Error> {
        let CostInput { warehouse_id, reference, note, lines } = self;
        let lines = lines.iter().map(|line| {
            let CostLine { variant_id, lot, cost } = line;
            let cost = match cost {
                NewCost::Each(money) => ("each", money_text(*money)),
                NewCost::Add(money) => ("add", money_text(*money)),
            };
            (variant_id, lot.as_ref().map(lot_text), cost)
        });
        let lines: Vec<_> = lines.collect();
        written(&(warehouse_id, reference, note, lines))
    }
}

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
        input: &impl Asked,
    ) -> Result<Once, Error> {
        let key = key.map(|key| checked(key.trim(), 100)).transpose()?;
        Ok(Once { command, key, asked: sha256(&input.asked()?) })
    }

    /// Phiếu mà lệnh này đã lập từ trước. Hỏi ngay sau khi biết người gọi được làm việc ở kho, TRƯỚC các kiểm khác: kho đến vừa tắt hay hàng vừa bị xoá khỏi
    /// `catalog` thì lệnh gọi lại vẫn phải ra câu trả lời cũ.
    pub(crate) async fn done(
        &self,
        read: &TenantLatest<'_>,
        warehouse_id: Uuid,
    ) -> Result<Option<Uuid>, Error> {
        let Some(key) = &self.key else { return Ok(None) };
        let find = read.find::<Request>().filter(Request::WAREHOUSE_ID.eq(warehouse_id));
        let find = find.filter(Request::COMMAND.eq(self.command.to_owned()));
        let known = find.filter(Request::KEY.eq(key.clone())).one().await?;
        known.map(|known| self.same(&known, key)).transpose()
    }

    /// Phiếu của khoá đã dùng; dùng cho thứ khác thì là lỗi.
    fn same(&self, known: &Request, key: &str) -> Result<Uuid, Error> {
        if known.asked == self.asked {
            return Ok(known.document_id);
        }
        Err(Error::conflict(
            "inventory.key_reused",
            "The key `{key}` was already used in this warehouse for something else; use a new key.",
        )
        .with_param("key", key))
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
        self.same(&known, key).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::currency::Currency;
    use autoxide_kernel::time::Date;

    use super::*;

    /// Đổi các chữ này là mọi khoá đã dùng ở bản trước thành 409 khi gọi lại.
    #[test]
    fn chu_da_bam_khong_doi() {
        let id = Uuid::from_u128(1);
        let day: Date = "2099-01-02".parse().unwrap();
        let lot = LotInput { code: "L1".into(), manufactured_on: None, expires_on: Some(day) };
        let vnd = |minor| Money::new(minor, Currency::VND);
        let own = "00000000-0000-0000-0000-000000000001";
        let movement = MovementInput {
            warehouse_id: id,
            kind: "receipt".into(),
            reason: "purchase".into(),
            reference: Some("HD-1".into()),
            note: None,
            take_held: false,
            key: Some("k".into()),
            lines: vec![MovementLine {
                variant_id: id,
                quantity: 3,
                lot: Some(lot.clone()),
                unit_cost: Some(vnd(5)),
                serials: vec!["S".into()],
            }],
        };
        assert_eq!(
            movement.asked().unwrap(),
            format!(
                r#"["{own}","receipt","purchase","HD-1",null,false,[["{own}",3,["L1",null,"2099-01-02"],[5,"VND"],["S"]]]]"#
            )
        );
        let transfer = TransferInput {
            from_warehouse_id: id,
            to_warehouse_id: id,
            reference: None,
            note: Some("n".into()),
            lines: vec![TransferLineInput {
                variant_id: id,
                quantity: 2,
                lot: Some("L1".into()),
                serials: vec![],
            }],
        };
        assert_eq!(
            transfer.asked().unwrap(),
            format!(r#"["{own}","{own}",null,"n",[["{own}",2,"L1",[]]]]"#)
        );
        let purchase = PurchaseInput {
            supplier_id: Some(id),
            currency: Some(Currency::VND),
            reference: None,
            note: None,
            expected_on: Some(day),
            lines: vec![PurchaseLineInput {
                variant_id: id,
                quantity: 2,
                unit_cost_minor: Some(7),
            }],
        };
        assert_eq!(
            purchase.asked().unwrap(),
            format!(r#"["{own}","VND",null,null,"2099-01-02",[["{own}",2,7]]]"#)
        );
        let cost = |cost| CostLine { variant_id: id, lot: None, cost };
        let costs = CostInput {
            warehouse_id: id,
            reference: None,
            note: None,
            lines: vec![cost(NewCost::Each(vnd(5))), cost(NewCost::Add(vnd(-5)))],
        };
        assert_eq!(
            costs.asked().unwrap(),
            format!(
                r#"["{own}",null,null,[["{own}",null,["each",[5,"VND"]]],["{own}",null,["add",[-5,"VND"]]]]]"#
            )
        );
    }
}
