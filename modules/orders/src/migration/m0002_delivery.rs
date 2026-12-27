//! Cột cho module vận chuyển: mã cách giao người mua đã chọn (`api::ShippingRate::code`; `shipping_method` là tên của nó), và lúc hàng rời cửa hàng theo lời
//! bên vận chuyển (`api::Parcel::left_at`), giữ lại qua lúc máy chủ dừng giữa khi trừ kho; khoảng ngày giao đã hẹn với người mua lúc đặt, và đã báo họ là trễ
//! chưa; lần cuối địa chỉ giao được sửa. Đơn có sẵn: bỏ trống cả.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Delivery;

const ORDER: &str = "orders_order";
const LATE: &str = "orders_order_late_idx";

impl Migration for Delivery {
    fn name(&self) -> &'static str {
        "m0002_delivery"
    }

    fn up(&self, plan: &mut Plan) {
        for column in [
            schema::string_len_null("shipping_code", 100),
            schema::timestamp_with_time_zone_null("left_at"),
            schema::date_null("promised_from"),
            schema::date_null("promised_by"),
            schema::timestamp_with_time_zone_null("late_told_at"),
            schema::timestamp_with_time_zone_null("address_changed_at"),
        ] {
            plan.alter_table(Alter::table(ORDER).add_column(column));
        }
        // Lượt đầu ngày tìm đơn quá hẹn mà chưa giao xong.
        let late = Index::new(LATE).on(ORDER, ["tenant_id", "id"]);
        plan.create_index(late.filter(
            "status IN ('confirmed', 'preparing', 'shipped') AND promised_by IS NOT NULL AND late_told_at IS NULL",
        ));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(LATE, ORDER);
        for column in [
            "address_changed_at",
            "late_told_at",
            "promised_by",
            "promised_from",
            "left_at",
            "shipping_code",
        ] {
            plan.alter_table(Alter::table(ORDER).drop_column(column));
        }
    }
}
