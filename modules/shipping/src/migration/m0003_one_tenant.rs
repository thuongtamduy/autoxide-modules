//! Mỗi khách thuê chỉ có tài khoản của mình ở hãng: bỏ bảng `shipping_account` và các cột nhớ vận đơn, mã, tin là của tài khoản khách nào.
//!
//! Bản trước cho kiện đổi khách, nên có kiện đặt bằng tài khoản của khách khác. Bỏ cột đi thì chúng trông như kiện của mình, nên ở đây chốt chúng về phía an toàn trước:
//!
//! - Kiện chưa đi, đã nhờ tài khoản kia đặt mà chưa biết kết quả: dừng nâng cấp ([`Unknown`]). Đặt lại bằng tài khoản này là thành hai vận đơn.
//! - Kiện đã có mã ở tài khoản kia: thành vận đơn người tự đặt, và không nghe tin nào nữa (`code_lost`): tin của tài khoản này về một mã trùng số không phải là của nó. Kiện
//!   còn đi thì báo để người xem.
//! - Tin đang chờ mà tài khoản này không nói được: thôi chờ, để người xem.
//!
//! **Dừng hết máy chủ bản cũ trước khi nâng qua bản này:** bản cũ còn đọc các cột đã bỏ.
//!
//! Lùi: mọi vận đơn, mọi tin là của chính khách đang giữ.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::{MigrationDb, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

pub(crate) struct OneTenant;

const ACCOUNT: &str = "shipping_account";
const PARCEL: &str = "shipping_parcel";
const UPDATE: &str = "shipping_update";
const BOOKING: &str = "shipping_parcel_booking_unique";
/// Khách thuê viết như cột `homes` viết: 32 chữ số, không gạch.
const PLAIN_TENANT: [(DatabaseBackend, &str); 2] = [
    (DatabaseBackend::Sqlite, "lower(hex(tenant_id))"),
    (DatabaseBackend::Postgres, "replace(CAST(tenant_id AS text), '-', '')"),
];

impl Migration for OneTenant {
    fn name(&self) -> &'static str {
        "m0003_one_tenant"
    }

    fn refuse(&self) -> Option<Box<dyn DataStep>> {
        Some(Box::new(Unknown))
    }

    fn up(&self, plan: &mut Plan) {
        settle_parcels(plan);
        plan.data(Foreign);
        plan.sql(
            "UPDATE shipping_update SET problem = 'shipping.update_undecided' \
             WHERE problem = 'shipping.update_handed_over'",
        );
        plan.drop_index(BOOKING, PARCEL);
        // migration-safety: bản này đòi dừng mọi máy chủ cũ trước khi nâng cấp, nên không bản cũ nào còn đọc các cột và bảng này.
        plan.alter_table(Alter::table(PARCEL).drop_column("booked_in"));
        // migration-safety: như trên.
        plan.alter_table(Alter::table(PARCEL).drop_column("code_at"));
        // migration-safety: như trên.
        plan.alter_table(Alter::table(PARCEL).drop_column("code_homes"));
        // migration-safety: như trên.
        plan.alter_table(Alter::table(UPDATE).drop_column("homes"));
        // migration-safety: như trên.
        plan.drop_table(ACCOUNT);
        // Mã vận đơn HÃNG trả là duy nhất ở hãng đó. Mã người gõ thì không vào đây (`parcels::code_free`): gõ nhầm không được chiếm chỗ của mã thật.
        plan.create_index(
            Index::unique(BOOKING)
                .on(PARCEL, ["tenant_id", "carrier", "tracking_key"])
                .filter("code_given"),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(BOOKING, PARCEL);
        plan.create_table(account());
        plan.create_index(
            Index::unique("shipping_account_unique").on(ACCOUNT, ["tenant_id", "home"]),
        );
        // Một dòng mỗi khách, nên ID của khách làm ID của dòng là đủ riêng.
        plan.sql(
            "INSERT INTO shipping_account (id, tenant_id, org_id, home, created_at) \
             SELECT tenant_id, tenant_id, tenant_id, tenant_id, MIN(created_at) FROM shipping_parcel \
             WHERE carrier IS NOT NULL GROUP BY tenant_id",
        );
        // Dựng lại bảng thay vì thêm cột: cột về đúng chỗ cũ.
        plan.rebuild_table(Rebuild::to(parcel()));
        plan.sql("UPDATE shipping_parcel SET booked_in = tenant_id WHERE carrier IS NOT NULL");
        plan.create_index(
            Index::unique(BOOKING)
                .on(PARCEL, ["tenant_id", "booked_in", "carrier", "tracking_key"])
                .filter("code_given"),
        );
        plan.alter_table(Alter::table(UPDATE).add_column(schema::text("homes").default("")));
        for (backend, tenant) in PLAIN_TENANT {
            plan.sql_for(backend, format!("UPDATE shipping_update SET homes = {tenant}"));
        }
        // Cột `homes` của bản trước không có giá trị mặc định.
        plan.rebuild_table(Rebuild::to(update()));
    }
}

/// Đưa mọi kiện về một trạng thái mà bản này hiểu. Thứ tự các câu có nghĩa: câu sau đọc điều câu trước ghi.
fn settle_parcels(plan: &mut Plan) {
    // Việc còn dở ở tài khoản kia thì không làm tiếp được bằng tài khoản này.
    plan.sql(
        "UPDATE shipping_parcel SET booking = 'elsewhere', \
         problem_at = CASE WHEN problem IS NULL THEN updated_at ELSE problem_at END, \
         problem = COALESCE(problem, 'shipping.booked_elsewhere') \
         WHERE booked_in <> tenant_id AND booking IN ('to_book', 'to_cancel') \
         AND (asked_minor IS NOT NULL OR tracking_key IS NOT NULL)",
    );
    plan.sql(
        "UPDATE shipping_parcel SET code_given = FALSE, code_lost = TRUE \
         WHERE booked_in <> tenant_id AND tracking_key IS NOT NULL",
    );
    // `to_book`, `refused` mà có mã: đang đặt lại một vận đơn đã có. Hãng trả lại đúng vận đơn đó, nên khỏi hỏi.
    plan.sql(
        "UPDATE shipping_parcel SET booking = CASE \
             WHEN status = 'cancelled' THEN 'cancelled' \
             WHEN tracking_key IS NOT NULL THEN 'booked' \
             ELSE 'refused' END \
         WHERE booking = 'elsewhere' OR (booking IN ('to_book', 'refused') AND tracking_key IS NOT NULL)",
    );
    // Vận đơn còn đi mà từ nay không nghe tin nữa: báo để người bán thấy nó và tự cập nhật, không thì tiền thu hộ về mà không ai ghi.
    plan.sql(
        "UPDATE shipping_parcel SET problem = 'shipping.booked_elsewhere', problem_at = updated_at \
         WHERE booked_in <> tenant_id AND code_lost AND booking = 'booked' AND problem IS NULL \
         AND status NOT IN ('delivered', 'returned', 'lost', 'cancelled')",
    );
    plan.sql(
        "UPDATE shipping_parcel SET problem = CASE \
             WHEN status = 'cancelled' THEN 'shipping.carrier_disagrees' \
             WHEN tracking_key IS NULL THEN 'shipping.not_booked' \
             WHEN code_lost THEN 'shipping.tracking_code_taken' END \
         WHERE problem = 'shipping.booked_elsewhere'",
    );
    plan.sql("UPDATE shipping_parcel SET problem_at = NULL WHERE problem IS NULL");
}

/// Các tin mỗi lần đọc.
const BATCH: u64 = 500;

/// Thôi chờ những tin mà tài khoản của khách này không nói được: chúng nói về một mã ở tài khoản kia.
struct Foreign;

/// Các cột của tin lúc này.
#[derive(Record, Clone)]
#[record(table = "shipping_update", scope = tenant)]
struct Update {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    homes: String,
    parcel_id: Option<Uuid>,
    state: String,
    problem: Option<String>,
    done_at: Option<Timestamp>,
}

#[autoxide_kernel::async_trait]
impl DataStep for Foreign {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let mut after = Uuid::nil();
        loop {
            let find = db.find::<Update>().filter(Update::STATE.eq("waiting".to_owned()));
            let find = find.filter(Update::PARCEL_ID.is_null()).filter(Update::ID.gt(after));
            let rows = find.order_asc(Update::ID).limit(BATCH).all().await?;
            let Some(last) = rows.last() else { return Ok(()) };
            after = last.id;
            let now = Timestamp::now();
            let own =
                |row: &Update| row.homes.contains(&row.tenant_id.as_uuid().simple().to_string());
            let closed = rows.into_iter().filter(|row| !own(row)).map(|row| Update {
                state: "refused".to_owned(),
                problem: Some("shipping.update_undecided".to_owned()),
                done_at: Some(now),
                ..row
            });
            let columns =
                [Update::STATE.updated(), Update::PROBLEM.updated(), Update::DONE_AT.updated()];
            db.update_by_key(closed, columns).await?;
        }
    }
}

/// Dừng nâng cấp khi còn kiện chưa đi mà không ai biết tài khoản của khách khác đã đặt vận đơn cho nó chưa.
struct Unknown;

/// Các cột của kiện lúc này.
#[derive(Record, Clone)]
#[record(table = "shipping_parcel", scope = tenant)]
struct Parcel {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    number: String,
    status: String,
    booking: String,
    booked_in: Option<Uuid>,
    asked_minor: Option<i64>,
    tracking_key: Option<String>,
}

#[autoxide_kernel::async_trait]
impl DataStep for Unknown {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let waits = ["waiting", "ready"].map(str::to_owned);
        let find = db.find::<Parcel>().filter(Parcel::STATUS.is_in(waits));
        let find = find.filter(Parcel::BOOKING.ne("none".to_owned()));
        let find = find.filter(Parcel::ASKED_MINOR.is_not_null());
        let find =
            find.filter(Parcel::TRACKING_KEY.is_null()).filter(Parcel::BOOKED_IN.is_not_null());
        let mut left = find.order_asc(Parcel::ID).all().await?;
        left.retain(|row| row.booked_in != Some(row.tenant_id.as_uuid()));
        if left.is_empty() {
            return Ok(());
        }
        let left: Vec<String> = left
            .iter()
            .map(|row| {
                let (number, id, tenant) = (&row.number, row.id, row.tenant_id.as_uuid());
                format!("parcel {number} (`{id}`, tenant `{tenant}`)")
            })
            .collect();
        Err(Error::internal(format!(
            "some parcels were sent to a carrier for booking with the account of another tenant, and nobody knows whether they \
             were booked: this version would book them again. Nothing was changed: go back to the previous version, look each \
             one up on the page of the carrier, cancel it there and then with `POST /api/v1/shipping/parcels/{{id}}/cancel` and \
             `cancelled_at_carrier: true`, then upgrade again. {}",
            left.join("; ")
        )))
    }
}

/// `shipping_account` của bản trước.
fn account() -> Table {
    Table::new(ACCOUNT)
        .column(schema::pk_uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("org_id"))
        .column(schema::uuid("home"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone_null("joined_at"))
}

/// `shipping_parcel` của bản trước.
fn parcel() -> Table {
    let (at, at_null) = (schema::timestamp_with_time_zone, schema::timestamp_with_time_zone_null);
    let positive = |name: &str| format!("CHECK (\"{name}\" >= 0)");
    let amount = |name: &str| schema::big_integer(name).extra(positive(name));
    let amount_null = |name: &str| schema::big_integer_null(name).extra(positive(name));
    Table::new(PARCEL)
        .column(schema::pk_uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("org_id"))
        .column(schema::uuid("order_id"))
        .column(schema::integer("position"))
        .column(schema::string_len("number", 60))
        .column(schema::string_len("order_number", 40))
        .column(schema::string_len("kind", 16))
        .column(schema::uuid_null("service_id"))
        .column(schema::string_len("service_name", 200))
        .column(schema::string_len_null("carrier", 32))
        .column(schema::string_len_null("carrier_service", 100))
        .column(schema::string_len_null("carrier_name", 100))
        .column(schema::string_len_null("tracking_code", 100))
        .column(schema::string_len_null("tracking_key", 100))
        .column(schema::string_len("booking", 16))
        .column(schema::uuid_null("booked_in"))
        .column(schema::string_len_null("booked_ref", 100))
        .column(schema::boolean("code_given"))
        .column(schema::boolean("code_lost"))
        .column(at("booking_at"))
        .column(schema::string_len("status", 16))
        .column(at("status_at"))
        .column(schema::string_len_null("reason", 32))
        .column(amount("attempts"))
        .column(schema::boolean("settled"))
        .column(schema::text_null("doing"))
        .column(schema::uuid_null("doing_by"))
        .column(schema::string_len_null("doing_by_kind", 16))
        .column(at_null("doing_at"))
        .column(schema::string_len_null("problem", 100))
        .column(at_null("problem_at"))
        .column(amount("weight_grams"))
        .column(schema::integer_null("length_mm"))
        .column(schema::integer_null("width_mm"))
        .column(schema::integer_null("height_mm"))
        .column(schema::string_len_null("province_code", 16))
        .column(schema::string_len_null("commune_code", 16))
        .column(schema::string_len("currency", 3))
        .column(amount("goods_minor"))
        .column(amount("cash_minor"))
        .column(amount_null("asked_minor"))
        .column(amount("asks"))
        .column(at_null("asked_at"))
        .column(at_null("address_at"))
        .column(at_null("asked_address_at"))
        .column(schema::date_null("expected_from"))
        .column(schema::date_null("expected_to"))
        .column(schema::date_null("late_told"))
        .column(schema::string_len_null("note", 1000))
        .column(schema::string_len_null("cancel_note", 1000))
        .column(at_null("picked_up_at"))
        .column(at_null("delivered_at"))
        .column(amount_null("delivery_minutes"))
        .column(at_null("closed_at"))
        .column(at_null("cleaned_at"))
        .column(schema::uuid_null("created_by"))
        .column(schema::string_len("created_by_kind", 16))
        .column(at("created_at"))
        .column(at("updated_at"))
        .column(at_null("label_asked_at"))
        .column(at_null("code_at"))
        .column(schema::text_null("code_homes"))
}

/// `shipping_update` của bản trước.
fn update() -> Table {
    Table::new(UPDATE)
        .column(schema::pk_uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("org_id"))
        .column(schema::text("homes"))
        .column(schema::string_len("source", 32))
        .column(schema::string_len("event_key", 200))
        .column(schema::uuid_null("parcel_id"))
        .column(schema::string_len("tracking_key", 100))
        .column(schema::string_len_null("status", 16))
        .column(schema::timestamp_with_time_zone("happened_at"))
        .column(schema::string_len_null("reason", 32))
        .column(schema::string_len_null("place", 200))
        .column(
            schema::big_integer_null("collected_minor").extra("CHECK (\"collected_minor\" >= 0)"),
        )
        .column(schema::boolean_null("restock"))
        .column(schema::string_len_null("note", 1000))
        .column(schema::string_len("state", 16))
        .column(schema::string_len_null("problem", 100))
        .column(schema::uuid_null("created_by"))
        .column(schema::string_len("created_by_kind", 16))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone_null("done_at"))
        .column(schema::timestamp_with_time_zone_null("told_at"))
}
