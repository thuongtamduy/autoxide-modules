//! Cột cho module vận chuyển: mã cách giao người mua đã chọn (`api::ShippingRate::code`; `shipping_method` là tên của nó), và lúc hàng rời cửa hàng theo lời
//! bên vận chuyển (`api::Parcel::left_at`), giữ lại qua lúc máy chủ dừng giữa khi trừ kho. Đơn có sẵn: bỏ trống cả hai.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Delivery;

const ORDER: &str = "orders_order";

impl Migration for Delivery {
    fn name(&self) -> &'static str {
        "m0002_delivery"
    }

    fn up(&self, plan: &mut Plan) {
        for column in [
            schema::string_len_null("shipping_code", 100),
            schema::timestamp_with_time_zone_null("left_at"),
        ] {
            plan.alter_table(Alter::table(ORDER).add_column(column));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for column in ["left_at", "shipping_code"] {
            plan.alter_table(Alter::table(ORDER).drop_column(column));
        }
    }
}
