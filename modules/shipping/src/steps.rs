//! Máy trạng thái của kiện: hàm thuần.
//!
//! ```text
//! waiting → picked_up → in_transit → delivered
//!    │          └───────────┴──→ failed → (in_transit) → returning → returned
//!    ├→ ready (người mua tới lấy) → delivered              lost
//!    └→ cancelled
//! ```
//!
//! Hãng bỏ sót hay báo sai thứ tự là chuyện thường, nên được nhảy cóc về phía trước: `waiting` có thể thẳng tới `delivered`. Không bao giờ ra khỏi `delivered`, `cancelled`, hay kiện đã
//! `settled` (đơn đã đóng theo): hàng trả lại sau khi đã nhận là việc trả hàng của `orders`.

use autoxide_kernel::time::Timestamp;

use crate::api::ParcelStatus as Status;
use crate::entity::{Parcel, kind};
use crate::problems::ORDER_CANCELLED;

/// Lý do giao thất bại. Người mua thấy.
pub(crate) const REASONS: &[&str] = &[
    "recipient_absent",
    "cannot_contact",
    "wrong_address",
    "recipient_refused",
    "rescheduled",
    "damaged",
    "other",
];

pub(crate) fn status_of(parcel: &Parcel) -> Status {
    // Cột chỉ do module ghi; chữ lạ thì coi như đã xong, để không lệnh nào đi tiếp trên dữ liệu hỏng.
    Status::parse(&parcel.status).unwrap_or(Status::Cancelled)
}

/// Không còn đổi được nữa.
pub(crate) fn is_over(parcel: &Parcel) -> bool {
    matches!(status_of(parcel), Status::Delivered | Status::Cancelled) || parcel.settled
}

/// Hàng đang ở tay người giao, hay đã tới nơi nào đó ngoài cửa hàng.
pub(crate) fn has_left(status: Status) -> bool {
    !matches!(status, Status::Waiting | Status::Ready | Status::Cancelled)
}

/// Làm gì với một tin "kiện nay là `to`, từ lúc `at`".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Kiện chuyển sang trạng thái đó.
    Move,
    /// Đang ở đó rồi: không thêm gì.
    Same,
    /// Tin cũ hơn điều đã biết: ghi vào hành trình, không đổi trạng thái.
    Late,
    /// Không đi được từ trạng thái hiện tại.
    No,
}

/// `settles`: có người đã xem hàng về (hay mất) thật.
pub(crate) fn judge(parcel: &Parcel, to: Status, at: Timestamp, settles: bool) -> Verdict {
    let from = status_of(parcel);
    if from == to && to != Status::Failed {
        return Verdict::Same;
    }
    // Hai lần giao hỏng là hai tin khác nhau, trừ khi cùng một lúc.
    if from == to && at == parcel.status_at {
        return Verdict::Same;
    }
    // Giao cho một đơn đã huỷ thì chưa phải là xong: hàng còn có thể quay về.
    let wrongly = from == Status::Delivered && parcel.problem.as_deref() == Some(ORDER_CANCELLED);
    if wrongly && to == Status::Returned && (settles || at >= parcel.status_at) {
        return Verdict::Move;
    }
    if is_over(parcel) {
        let known = has_left(from) && has_left(to) && at <= parcel.status_at;
        return if known { Verdict::Late } else { Verdict::No };
    }
    let fetched = parcel.kind == kind::PICKUP;
    let reachable = match to {
        Status::Waiting => false,
        Status::Ready => fetched && from == Status::Waiting,
        Status::Cancelled => matches!(from, Status::Waiting | Status::Ready),
        Status::Delivered => true,
        _ if fetched => false,
        Status::PickedUp => from == Status::Waiting,
        Status::InTransit | Status::Failed => true,
        Status::Returning => from != Status::Returned,
        Status::Returned => true,
        Status::Lost => from != Status::Returned,
    };
    // Đã giao thì tới muộn vẫn tính: hãng báo "đã giao lúc 10:00" sau khi nhân viên bấm "đang giao" lúc 10:05. Người nói hàng về (mất) thật cũng vậy; còn hãng báo "mất" mà sau đó đã báo
    // "đang giao" thì tin sau đúng hơn.
    let ends = settles || matches!(to, Status::Delivered | Status::Cancelled);
    if !ends && has_left(from) && has_left(to) && at < parcel.status_at {
        return Verdict::Late;
    }
    // `picked_up` sau khi đã đi tiếp: biết rồi, chỉ là tới sau.
    if to == Status::PickedUp && has_left(from) {
        return Verdict::Late;
    }
    if reachable { Verdict::Move } else { Verdict::No }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::kit::blank_parcel;

    fn at(minute: i64) -> Timestamp {
        Timestamp::from_unix_seconds(1_800_000_000 + minute * 60).unwrap()
    }

    fn parcel(kind: &str, status: Status) -> Parcel {
        Parcel {
            kind: kind.to_owned(),
            status: status.as_str().to_owned(),
            status_at: at(10),
            ..blank_parcel()
        }
    }

    /// Bảng đầy đủ của kiện giao tận nơi, tin nào cũng mới hơn điều đã biết. `M`: chuyển, `S`: đang ở đó, `L`: chỉ ghi hành trình, `.`: không được.
    #[test]
    fn bang_chuyen_trang_thai() {
        let expected = [
            (Status::Waiting, "S.MMMMMMMM"),
            (Status::Ready, ".S.MMMMMMM"),
            (Status::PickedUp, "..SMMMMMM."),
            (Status::InTransit, "..LSMMMMM."),
            (Status::Delivered, "....S....."),
            (Status::Failed, "..LMMMMMM."),
            (Status::Returning, "..LMMMSMM."),
            (Status::Returned, "..LMMM.S.."),
            (Status::Lost, "..LMMMMMS."),
            (Status::Cancelled, ".........S"),
        ];
        for (from, row) in expected {
            let one = parcel(kind::OWN, from);
            let seen: String = Status::ALL
                .iter()
                .map(|to| match judge(&one, *to, at(11), false) {
                    Verdict::Move => 'M',
                    Verdict::Same => 'S',
                    Verdict::Late => 'L',
                    Verdict::No => '.',
                })
                .collect();
            assert_eq!(seen, row, "{from:?}");
        }
    }

    #[test]
    fn nguoi_mua_toi_lay() {
        let waiting = parcel(kind::PICKUP, Status::Waiting);
        let ready = parcel(kind::PICKUP, Status::Ready);
        for (from, to, expected) in [
            (&waiting, Status::Ready, Verdict::Move),
            (&waiting, Status::Delivered, Verdict::Move),
            (&ready, Status::Delivered, Verdict::Move),
            (&ready, Status::Cancelled, Verdict::Move),
            (&waiting, Status::PickedUp, Verdict::No),
            (&ready, Status::InTransit, Verdict::No),
            (&ready, Status::Failed, Verdict::No),
        ] {
            assert_eq!(judge(from, to, at(11), false), expected, "{to:?}");
        }
    }

    #[test]
    fn tin_toi_muon() {
        let moving = parcel(kind::CARRIER, Status::InTransit);
        assert_eq!(judge(&moving, Status::Failed, at(9), false), Verdict::Late);
        assert_eq!(judge(&moving, Status::Delivered, at(9), false), Verdict::Move);
        // Hãng tìm lại được hàng thì tin "mất" cũ tới sau không lật lại; người đã xem hàng thì khác.
        for to in [Status::Lost, Status::Returned] {
            assert_eq!(judge(&moving, to, at(9), false), Verdict::Late);
            assert_eq!(judge(&moving, to, at(9), true), Verdict::Move);
        }
        let done = parcel(kind::CARRIER, Status::Delivered);
        assert_eq!(judge(&done, Status::InTransit, at(9), false), Verdict::Late);
        assert_eq!(judge(&done, Status::InTransit, at(11), false), Verdict::No);
        let wrongly = Parcel { problem: Some(ORDER_CANCELLED.to_owned()), ..done };
        assert_eq!(judge(&wrongly, Status::Returned, at(11), false), Verdict::Move);
        assert_eq!(judge(&wrongly, Status::Lost, at(11), true), Verdict::No);
        let failed = parcel(kind::CARRIER, Status::Failed);
        assert_eq!(judge(&failed, Status::Failed, at(10), false), Verdict::Same);
        assert_eq!(judge(&failed, Status::Failed, at(12), false), Verdict::Move);
        let closed = Parcel { settled: true, ..parcel(kind::CARRIER, Status::Returned) };
        assert_eq!(judge(&closed, Status::Delivered, at(12), false), Verdict::No);
    }
}
