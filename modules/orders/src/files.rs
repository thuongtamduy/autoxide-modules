//! Xuất đơn và dòng đơn ra CSV, dựng ngay trong request và KHÔNG giữ bản nào trên máy chủ: file có dữ liệu của người mua, nằm chờ là thêm một chỗ phải xoá khi họ đòi xoá. Quá
//! [`ROWS_MAX`] dòng hay [`BYTES_MAX`] thì từ chối và nhắc chia nhỏ, thay vì lặng lẽ cắt bớt.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::csv;
use uuid::Uuid;

use crate::entity::{Line, Order};
use crate::permissions::ORDERS_EXPORT;
use crate::read::OrderFilter;
use crate::service::OrderService;

const ROWS_MAX: i64 = 20_000;
const BYTES_MAX: usize = 16 * 1024 * 1024;
const BATCH: u64 = 200;

const ORDER_COLUMNS: [&str; 34] = [
    "number",
    "placed_at",
    "status",
    "payment_status",
    "delivery_status",
    "org_id",
    "customer_id",
    "buyer_name",
    "buyer_email",
    "buyer_phone",
    "recipient_name",
    "recipient_phone",
    "province",
    "commune",
    "address",
    "note",
    "currency",
    "goods_minor",
    "discount_minor",
    "shipping_minor",
    "net_minor",
    "tax_minor",
    "total_minor",
    "tax_final",
    "taxed_on",
    "paid_minor",
    "refunded_minor",
    "returned_minor",
    "payment_method",
    "shipping_method",
    "delivered_at",
    "cancelled_at",
    "cancel_reason",
    "pickup",
];
const LINE_COLUMNS: [&str; 16] = [
    "number",
    "placed_at",
    "status",
    "org_id",
    "kind",
    "variant_id",
    "sku",
    "name",
    "label",
    "quantity",
    "currency",
    "amount_minor",
    "discount_minor",
    "net_minor",
    "tax_minor",
    "total_minor",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sheet {
    Orders,
    Lines,
}

fn too_large() -> Error {
    Error::conflict(
        "orders.export_too_large",
        "There are too many orders for one file (at most {max}). Export them in parts with `from` and `to`.",
    )
    .with_param("max", ROWS_MAX)
}

fn time(at: Option<Timestamp>) -> String {
    at.map(Timestamp::to_rfc3339).unwrap_or_default()
}

fn order_cells(row: &Order) -> [String; 34] {
    let text = |value: &Option<String>| value.clone().unwrap_or_default();
    [
        text(&row.number),
        time(row.placed_at),
        row.status.clone(),
        row.payment_status.clone(),
        row.delivery_status.clone(),
        row.org_id.to_string(),
        row.customer_id.map(|id| id.to_string()).unwrap_or_default(),
        row.buyer_name.clone(),
        text(&row.buyer_email),
        text(&row.buyer_phone),
        text(&row.recipient_name),
        text(&row.recipient_phone),
        text(&row.province_name),
        text(&row.commune_name),
        text(&row.address_line),
        text(&row.note),
        row.currency.clone(),
        row.goods_minor.to_string(),
        row.discount_minor.to_string(),
        row.shipping_minor.to_string(),
        row.net_minor.to_string(),
        row.tax_minor.to_string(),
        row.total_minor.to_string(),
        row.tax_final.to_string(),
        row.taxed_on.to_string(),
        row.paid_minor.to_string(),
        row.refunded_minor.to_string(),
        row.returned_minor.to_string(),
        row.payment_method.clone(),
        row.shipping_method.clone(),
        time(row.delivered_at),
        time(row.cancelled_at),
        text(&row.cancel_reason),
        row.pickup.to_string(),
    ]
}

fn line_cells(order: &Order, line: &Line) -> [String; 16] {
    [
        order.number.clone().unwrap_or_default(),
        time(order.placed_at),
        order.status.clone(),
        order.org_id.to_string(),
        line.kind.clone(),
        line.variant_id.map(|id| id.to_string()).unwrap_or_default(),
        line.sku.clone(),
        line.name.clone(),
        line.label.clone(),
        line.quantity.to_string(),
        order.currency.clone(),
        line.amount_minor.to_string(),
        line.discount_minor.to_string(),
        line.net_minor.to_string(),
        line.tax_minor.to_string(),
        line.total_minor.to_string(),
    ]
}

impl OrderService {
    pub(crate) async fn export(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &OrderFilter,
        sheet: Sheet,
    ) -> Result<Vec<u8>, Error> {
        let no_owner: Option<Col<Order, Uuid>> = None;
        let allowed = principal.scope(&ORDERS_EXPORT, Order::ORG_ID, no_owner)?;
        let read = tenant.db().read_latest();
        let wanted = || read.find::<Order>().filter(allowed.clone()).filter(filter.condition());
        if wanted().count().await? > ROWS_MAX {
            return Err(too_large());
        }
        if sheet == Sheet::Orders {
            // Ghi nhật ký TRƯỚC khi đọc: xuất hỏng giữa chừng thì thừa một dòng nhật ký, không bao giờ thiếu. Cả file là một lần đọc.
            let file = Uuid::now_v7();
            let fields = ["buyer", "recipient", "address", "note"];
            self.reads
                .record(tenant, principal, "orders", "orders.export", &[file], &fields)
                .await?;
        }
        let mut file = match sheet {
            Sheet::Orders => csv::start(&ORDER_COLUMNS),
            Sheet::Lines => csv::start(&LINE_COLUMNS),
        };
        let mut after = Uuid::nil();
        loop {
            let find = wanted().filter(Order::ID.gt(after));
            let rows = find.order_asc(Order::ID).limit(BATCH).all().await?;
            let Some(last) = rows.last() else { break };
            after = last.id;
            let mut lines: HashMap<Uuid, Vec<Line>> = HashMap::new();
            if sheet == Sheet::Lines {
                let ids = rows.iter().map(|row| row.id);
                let find = read.find::<Line>().filter(Line::ORDER_ID.is_in(ids));
                for line in find.order_asc(Line::POSITION).all().await? {
                    lines.entry(line.order_id).or_default().push(line);
                }
            }
            for row in &rows {
                match sheet {
                    Sheet::Orders => csv::line(&mut file, &order_cells(row)),
                    Sheet::Lines => {
                        for line in lines.get(&row.id).into_iter().flatten() {
                            csv::line(&mut file, &line_cells(row, line));
                        }
                    }
                }
            }
            if file.len() > BYTES_MAX {
                return Err(too_large());
            }
        }
        Ok(file.into_bytes())
    }
}
