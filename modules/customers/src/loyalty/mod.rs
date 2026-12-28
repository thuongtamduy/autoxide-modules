//! Chương trình khách hàng thường xuyên: tích điểm từ đơn đã hoàn tất, đổi điểm thành khoản giảm trên đơn, hạng thành viên.
//!
//! Đọc theo thứ tự: `entity.rs` (bảng) → `plan.rs` (phép tính, hàm thuần) → `book.rs` (sổ điểm, chỗ duy nhất đổi số điểm) → `program.rs` (quy tắc theo ngày), `promises.rs` (điều đã hứa với hội viên) → `orders.rs` (đơn: lấy
//! điểm, trả điểm, tích điểm) → `tiers.rs` (hạng) → `joining.rs` (tham gia: tuổi, số giấy tờ) → `members.rs` (xem, rời, điều chỉnh) → `balances.rs` (nhập số dư) → `joined.rs` (gộp hồ sơ) → `daily.rs`, `rounds.rs`, `walk.rs` (việc theo lịch, đi từng chặng) → `law/` (gói luật).
//!
//! **Điểm không phải tiền:** không đổi ra tiền mặt, không chuyển cho người khác, không mua được. Không đường nào ở đây làm ba việc đó.
//!
//! Thứ tự khoá: khoá của đơn → dòng khách → hội viên và sổ điểm. Gộp hai hồ sơ khoá khách theo ID và không bao giờ khoá đơn.

pub(crate) mod balances;
pub(crate) mod book;
pub(crate) mod daily;
pub(crate) mod entity;
pub(crate) mod files;
pub(crate) mod joined;
pub(crate) mod joining;
pub(crate) mod law;
pub(crate) mod members;
pub(crate) mod notice;
pub(crate) mod orders;
pub(crate) mod people;
pub(crate) mod plan;
pub(crate) mod program;
pub(crate) mod promises;
pub(crate) mod purse;
pub(crate) mod report;
pub(crate) mod rounds;
pub(crate) mod stake;
pub(crate) mod tiers;
pub(crate) mod walk;
