//! Hàng của phiếu chuyển quay về (hay bị trừ bù) ở kho đi, mà sổ của kho đó đã được sửa tay SAU lúc gửi: lần sửa đó có thể đã tính phần hàng này rồi.
//!
//! Ví dụ: lập phiếu gửi 10 mà xe chưa đi, đếm kho thấy đủ 10 và chốt, rồi mới huỷ phiếu. Cộng thêm 10 nữa là sai. Sổ không biết lần sửa đó có gồm hàng của phiếu hay
//! không, nên hỏi lại, và người trả lời bằng `despite_correction`.

use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use uuid::Uuid;

use crate::book::{Book, Slot};
use crate::entity::{Entry, TransferLine, kind};
use crate::movements::{UNPROVEN, reason};

/// Hàng của phiếu làm sổ của kho đi đổi chiều nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    /// Về lại kho.
    Back,
    /// Trừ thêm: kho đi đã gửi nhiều hơn phiếu ghi.
    Out,
}

/// Lỗi nếu lô của `line` đã được sửa tay sau lúc gửi, CÙNG chiều với `way`: lần sửa ngược chiều không thể đã gồm hàng này.
pub(crate) async fn refuse_covered(
    transaction: &TenantTx,
    book: &Book<'_>,
    slot: Slot,
    line: &TransferLine,
    way: Way,
) -> Result<(), Error> {
    let Some(lot) = book.lot(slot, line.lot_id) else { return Ok(()) };
    let find = transaction.find::<Entry>().filter(Entry::SOURCE_ID.eq(line.transfer_id));
    let find =
        find.filter(Entry::LOT_ID.eq(lot.id)).filter(Entry::REASON.eq(reason::TRANSFER.into()));
    let sent = find.order_desc(Entry::SEQUENCE).limit(1).all().await?;
    let sent = sent.first().map_or(0, |entry| entry.sequence);
    if lot.corrected <= sent {
        return Ok(());
    }
    // `Lot::corrected` tính cả phiếu chuyển khác vừa huỷ: chỉ hỏi lại khi có người sửa số thật.
    let kinds = [kind::COUNT, kind::ADJUSTMENT].map(str::to_owned);
    let reasons = reason::CORRECTIONS.into_iter().chain(UNPROVEN).map(str::to_owned);
    let by_hand = Cond::any().with(Entry::KIND.is_in(kinds)).with(Entry::REASON.is_in(reasons));
    let find = transaction.find::<Entry>().filter(Entry::STOCK_ID.eq(lot.stock_id));
    let find = find.filter(Entry::SEQUENCE.gt(sent)).filter(Entry::LOT_ID.eq(lot.id));
    let find = find.filter(by_hand).filter(match way {
        Way::Back => Entry::ON_HAND_DELTA.gt(0),
        Way::Out => Entry::ON_HAND_DELTA.lt(0),
    });
    if find.limit(1).all().await?.is_empty() {
        return Ok(());
    }
    Err(corrected_since_sent(line.variant_id, &lot.code))
}

fn corrected_since_sent(variant_id: Uuid, lot: &str) -> Error {
    Error::conflict(
        "inventory.corrected_since_sent",
        "The stock of the variant `{variant_id}` (lot `{lot}`) was corrected after the transfer was sent, and that may have covered these goods already. A person has to decide this: if it did not, they send `despite_correction`.",
    )
    .with_param("variant_id", variant_id)
    .with_param("lot", lot)
}
