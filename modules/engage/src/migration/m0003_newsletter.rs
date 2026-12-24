//! Bảng của phần bản tin (`engage_newsletter_…`, xem `newsletter/entity.rs`).
//!
//! Email nằm ở ba bảng: người đăng ký (đang dùng), nhật ký đồng ý và danh sách không gửi (xoá được khi có yêu cầu, còn lại
//! HMAC của email). Bảng giao thư chỉ giữ HMAC.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

/// Các bảng, theo thứ tự tạo; `down` xoá ngược lại.
const TABLES: [&str; 8] = [
    "engage_newsletter_list",
    "engage_newsletter_subscriber",
    "engage_newsletter_subscription",
    "engage_newsletter_request",
    "engage_newsletter_consent",
    "engage_newsletter_blocked",
    "engage_newsletter_campaign",
    "engage_newsletter_delivery",
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_newsletter"
    }

    fn up(&self, plan: &mut Plan) {
        audience(plan);
        records(plan);
        campaigns(plan);
        deliveries(plan);
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES.iter().rev() {
            plan.drop_table(table);
        }
    }
}

/// Danh sách, người đăng ký, đăng ký, và hàng chờ đăng ký công khai.
fn audience(plan: &mut Plan) {
    const LIST: &str = "engage_newsletter_list";
    plan.create_table(
        Table::new(LIST)
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::string_len("key", 50))
            .column(schema::string_len("name", 200))
            .column(schema::text("description"))
            .column(schema::string_len("locale", 8))
            .column(schema::boolean("public"))
            .column(schema::text("consent_text"))
            .column(schema::integer("consent_version"))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("engage_newsletter_list_key_unique").on(LIST, ["tenant_id", "key"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_list_org_idx").on(LIST, ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_list_public_idx").on(LIST, ["tenant_id", "public", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_list_author_idx").on(LIST, ["tenant_id", "created_by"]),
    );

    const SUBSCRIBER: &str = "engage_newsletter_subscriber";
    plan.create_table(
        Table::new(SUBSCRIBER)
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::string_len("email", 320))
            .column(schema::string_len("email_hash", 64))
            .column(schema::string_len_null("name", 200))
            .column(schema::string_len("locale", 8))
            // Tài khoản của người đăng ký (chỉ giữ ID), khi họ xác nhận lúc đang đăng nhập.
            .column(schema::uuid_null("user_id"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("engage_newsletter_subscriber_email_unique")
            .on(SUBSCRIBER, ["tenant_id", "org_id", "email"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_subscriber_org_idx")
            .on(SUBSCRIBER, ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_subscriber_tenant_list_idx")
            .on(SUBSCRIBER, ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_subscriber_email_idx").on(SUBSCRIBER, ["tenant_id", "email"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_subscriber_user_idx")
            .on(SUBSCRIBER, ["tenant_id", "user_id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_subscriber_updated_sweep_idx").on(SUBSCRIBER, ["updated_at"]),
    );

    const SUBSCRIPTION: &str = "engage_newsletter_subscription";
    plan.create_table(
        Table::new(SUBSCRIPTION)
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::uuid("list_id"))
            .column(schema::uuid("subscriber_id"))
            .column(schema::string_len("status", 16))
            // SHA-256 (base64url) của token trong link xác nhận.
            .column(schema::string_len_null("confirm_hash", 64))
            .column(schema::timestamp_with_time_zone_null("confirm_expires_at"))
            .column(schema::text_null("consent_text"))
            .column(schema::integer_null("consent_version"))
            .column(schema::string_len_null("source", 300))
            .column(schema::timestamp_with_time_zone_null("requested_at"))
            .column(schema::timestamp_with_time_zone_null("confirmed_at"))
            .column(schema::timestamp_with_time_zone_null("unsubscribed_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("engage_newsletter_subscription_unique")
            .on(SUBSCRIPTION, ["tenant_id", "list_id", "subscriber_id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_subscription_person_idx")
            .on(SUBSCRIPTION, ["tenant_id", "subscriber_id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_subscription_org_idx")
            .on(SUBSCRIPTION, ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_subscription_confirm_idx")
            .on(SUBSCRIPTION, ["tenant_id", "confirm_hash"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_subscription_updated_sweep_idx")
            .on(SUBSCRIPTION, ["status", "updated_at"]),
    );

    // Job dọn hỏi "người này còn đăng ký nào không" cho mọi khách một lượt.
    plan.create_index(
        Index::new("engage_newsletter_subscription_person_sweep_idx")
            .on(SUBSCRIPTION, ["subscriber_id"]),
    );

    // Đăng ký vừa gửi từ website, chờ job xử lý rồi xoá.
    const REQUEST: &str = "engage_newsletter_request";
    plan.create_table(
        Table::new(REQUEST)
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            // Mỗi nút một dòng: xuất / xoá theo email chỉ chạm dòng ở nút người gọi có quyền.
            .column(schema::uuid("org_id"))
            .column(schema::string_len("email", 320))
            .column(schema::string_len_null("name", 200))
            .column(schema::string_len("locale", 8))
            .column(schema::string_len_null("source", 300))
            // JSON: `[{"list_id": …, "consent_version": …, "consent_text": …}]`.
            .column(schema::text("lists"))
            // Đã tính vào trần thư xác nhận của ngày: job chạy lại không tính lần nữa.
            .column(schema::boolean("counted"))
            .column(schema::timestamp_with_time_zone("requested_at")),
    );
    plan.create_index(
        Index::new("engage_newsletter_request_org_idx").on(REQUEST, ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_request_email_idx").on(REQUEST, ["tenant_id", "email"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_request_sweep_idx").on(REQUEST, ["requested_at"]),
    );
}

/// Nhật ký đồng ý / từ chối (chỉ thêm) và danh sách không gửi.
fn records(plan: &mut Plan) {
    const CONSENT: &str = "engage_newsletter_consent";
    plan.create_table(
        Table::new(CONSENT)
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            // UUID rỗng: mọi danh sách.
            .column(schema::uuid("list_id"))
            .column(schema::string_len("list_name", 200))
            // Dòng đăng ký mà việc này nói tới; việc không gắn với đăng ký nào: ID của lần làm.
            .column(schema::uuid("subscription_id"))
            // Các dòng của cùng một lần làm chung một ID.
            .column(schema::uuid("operation_id"))
            .column(schema::string_len_null("email", 320))
            .column(schema::string_len("email_hash", 64))
            .column(schema::string_len("action", 32))
            .column(schema::string_len("channel", 32))
            .column(schema::text_null("consent_text"))
            .column(schema::integer_null("consent_version"))
            .column(schema::string_len_null("source", 500))
            .column(schema::uuid_null("actor_id"))
            // Lúc người đó đồng ý hay yêu cầu; `at` là lúc có hiệu lực ở đây.
            .column(schema::timestamp_with_time_zone("requested_at"))
            .column(schema::timestamp_with_time_zone("at")),
    );
    plan.create_index(
        Index::unique("engage_newsletter_consent_operation_unique")
            .on(CONSENT, ["tenant_id", "operation_id", "action", "subscription_id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_consent_address_idx")
            .on(CONSENT, ["tenant_id", "email_hash", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_consent_email_idx").on(CONSENT, ["tenant_id", "email"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_consent_list_idx")
            .on(CONSENT, ["tenant_id", "list_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_consent_org_idx").on(CONSENT, ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_consent_tenant_list_idx").on(CONSENT, ["tenant_id", "id"]),
    );
    // Job dọn gom nhật ký theo đăng ký, lấy lần đổi cuối.
    plan.create_index(
        Index::new("engage_newsletter_consent_sweep_idx").on(CONSENT, ["subscription_id", "at"]),
    );

    const BLOCKED: &str = "engage_newsletter_blocked";
    plan.create_table(
        Table::new(BLOCKED)
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::string_len_null("email", 320))
            .column(schema::string_len("email_hash", 64))
            .column(schema::string_len("reason", 32))
            .column(schema::string_len_null("note", 500))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    plan.create_index(
        Index::unique("engage_newsletter_blocked_unique")
            .on(BLOCKED, ["tenant_id", "org_id", "email_hash", "reason"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_blocked_address_idx")
            .on(BLOCKED, ["tenant_id", "email_hash"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_blocked_email_idx").on(BLOCKED, ["tenant_id", "email"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_blocked_org_idx").on(BLOCKED, ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_blocked_tenant_list_idx").on(BLOCKED, ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_blocked_author_idx").on(BLOCKED, ["tenant_id", "created_by"]),
    );
}

/// Đợt gửi.
fn campaigns(plan: &mut Plan) {
    const CAMPAIGN: &str = "engage_newsletter_campaign";
    plan.create_table(
        Table::new(CAMPAIGN)
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::uuid("list_id"))
            .column(schema::string_len("subject", 200))
            .column(schema::text("body_text"))
            .column(schema::text_null("body_html"))
            .column(schema::string_len("status", 16))
            .column(schema::timestamp_with_time_zone_null("scheduled_at"))
            .column(schema::integer("run"))
            .column(schema::text_null("requested_by"))
            .column(schema::string_len_null("error_code", 100))
            .column(schema::timestamp_with_time_zone_null("started_at"))
            .column(schema::uuid_null("audience_after"))
            .column(schema::boolean("audience_ready"))
            .column(schema::timestamp_with_time_zone_null("finished_at"))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::new("engage_newsletter_campaign_org_idx")
            .on(CAMPAIGN, ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_campaign_tenant_list_idx").on(CAMPAIGN, ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_campaign_list_idx")
            .on(CAMPAIGN, ["tenant_id", "list_id", "status"]),
    );
    // Danh sách đợt gửi lọc theo một danh sách bản tin, mới nhất trước.
    plan.create_index(
        Index::new("engage_newsletter_campaign_list_page_idx")
            .on(CAMPAIGN, ["tenant_id", "list_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_campaign_author_idx")
            .on(CAMPAIGN, ["tenant_id", "created_by"]),
    );
}

/// Thư của từng đợt gửi: một dòng mỗi người mỗi đợt.
fn deliveries(plan: &mut Plan) {
    const DELIVERY: &str = "engage_newsletter_delivery";
    plan.create_table(
        Table::new(DELIVERY)
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::uuid("campaign_id"))
            .column(schema::uuid("list_id"))
            .column(schema::uuid("subscription_id"))
            // `NULL` khi người đó đã được xoá.
            .column(schema::uuid_null("subscriber_id"))
            .column(schema::string_len("email_hash", 64))
            .column(schema::string_len("status", 16))
            // SHA-256 (base64url) của token trong link huỷ / lựa chọn của thư.
            .column(schema::string_len_null("token_hash", 64))
            // Vì sao không gửi.
            .column(schema::string_len_null("reason", 64))
            // Lúc sớm nhất thử lại (hoãn vì đủ trần 24 giờ).
            .column(schema::timestamp_with_time_zone("due_at"))
            .column(schema::timestamp_with_time_zone_null("sent_at"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    // Một người nhận một đợt đúng một lần: job chạy lại không thêm được dòng thứ hai.
    plan.create_index(
        Index::unique("engage_newsletter_delivery_person_unique")
            .on(DELIVERY, ["tenant_id", "campaign_id", "subscriber_id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_delivery_queue_idx")
            .on(DELIVERY, ["tenant_id", "campaign_id", "status", "due_at"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_delivery_address_idx")
            .on(DELIVERY, ["tenant_id", "email_hash", "sent_at"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_delivery_org_idx")
            .on(DELIVERY, ["tenant_id", "org_id", "id"]),
    );
    // Nhịp trao thư của khách: số thư trong một phút, một giờ qua.
    plan.create_index(
        Index::new("engage_newsletter_delivery_pace_idx").on(DELIVERY, ["tenant_id", "sent_at"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_delivery_token_idx")
            .on(DELIVERY, ["tenant_id", "token_hash"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_delivery_subscriber_idx")
            .on(DELIVERY, ["tenant_id", "subscriber_id"]),
    );
    plan.create_index(
        Index::new("engage_newsletter_delivery_sweep_idx").on(DELIVERY, ["created_at"]),
    );
    // Job dọn tìm thư kẹt giữa chừng của mọi khách.
    plan.create_index(
        Index::new("engage_newsletter_delivery_status_sweep_idx")
            .on(DELIVERY, ["status", "sent_at"]),
    );
}
