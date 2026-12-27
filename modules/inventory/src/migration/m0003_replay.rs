//! Khách nào đã được phát lại tình trạng kho cho module nghe event (`replay.rs`). Khách có kho từ trước migration này chưa có dòng, nên lượt
//! đầu tiên sau khi nâng phát lại cho họ.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "inventory_replay";

pub(crate) struct Replay;

impl autoxide_kernel::migration::Migration for Replay {
    fn name(&self) -> &'static str {
        "m0003_replay"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::timestamp_with_time_zone("done_at"))
                .column(schema::boolean("settled")),
        );
        plan.create_index(Index::unique("inventory_replay_tenant_unique").on(TABLE, ["tenant_id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(TABLE);
    }
}
