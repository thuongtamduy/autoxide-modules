//! Migration của module, theo thứ tự chạy. Bản đã lên `main` thì không sửa: thêm file mới.

mod m0001_base;
mod m0002_hold_parts;
mod m0003_replay;
mod m0004_costs_and_papers;
mod m0005_one_tenant;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_base::Base),
        Box::new(m0002_hold_parts::HoldParts),
        Box::new(m0003_replay::Replay),
        Box::new(m0004_costs_and_papers::CostsAndPapers),
        Box::new(m0005_one_tenant::OneTenant),
    ]
}
