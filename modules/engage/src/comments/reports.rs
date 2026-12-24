//! Báo vi phạm của người xem và yêu cầu gỡ (cơ quan có thẩm quyền, tự phát hiện): mỗi cái là một việc có hạn luật đặt
//! (`law.rs`), nằm trong hàng việc tới khi người duyệt quyết định bình luận ([`Comments::moderate`]).

use std::net::IpAddr;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _, TenantKey, TenantTx, count_distinct};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::http::ClientInfo;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use content::api::SiteChoice;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use uuid::Uuid;

use super::entity::{Comment, Report, held, report_status, status};
use super::events::{self, CommentModerated, CommentReported, CommentSnapshot};
use super::law::{self, Source};
use super::service::{self, Comments, Entry, kept_by_law, lock, log, not_found, peek};
use super::{scope, text};
use crate::limits;
use crate::people::own_session;
use crate::permissions::{COMMENTS_MODERATE, COMMENTS_READ};

pub(crate) const NOTE_MAX: usize = 1000;
pub(crate) const REFERENCE_MAX: usize = 200;
/// Đủ chừng này người báo từ chừng này mạng khác nhau thì ẩn chờ duyệt.
const HIDE_AT: i64 = 3;
/// Số lần báo mỗi giờ từ một địa chỉ mạng, và của một tài khoản.
const REPORTS_PER_HOUR: u32 = 20;
/// Yêu cầu gỡ nhập muộn: giờ nhận lùi tối đa chừng này ngày.
const RECEIVED_DAYS: i64 = 30;
const REPORTER_KEY: &str = "engage/comment-reporter/v1";

/// Vì sao báo. Danh sách đóng để thống kê và lọc được.
pub(crate) const REASONS: [&str; 6] = ["illegal", "abuse", "spam", "privacy", "copyright", "other"];

/// Báo vi phạm của người xem.
pub(crate) struct NewReport {
    pub reason: String,
    pub note: Option<String>,
    /// Ô bẫy ẩn.
    pub trap: Option<String>,
}

/// Yêu cầu gỡ người duyệt nhập.
pub(crate) struct NewRequest {
    pub source: Source,
    pub reason: String,
    pub note: Option<String>,
    pub reference: Option<String>,
    /// Lúc nhận yêu cầu; `None`: bây giờ.
    pub received_at: Option<Timestamp>,
}

impl Comments {
    /// Người xem báo một bình luận đang hiện. Chạy cả khi khách tắt bình luận. Báo lại, hay ô bẫy có chữ: im lặng bỏ qua,
    /// trả lời như đã nhận.
    pub(crate) async fn report(
        &self,
        tenant: &TenantContext,
        principal: Option<&Principal>,
        client: &ClientInfo,
        id: Uuid,
        input: NewReport,
    ) -> Result<(), Error> {
        let mut problems = Vec::new();
        check_reason(&input.reason, &mut problems);
        let note = text::clean_note("note", input.note.as_deref(), NOTE_MAX, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let hour = Duration::from_hours(1);
        let address = limits::by_network("comments.report", client.ip);
        limits::check(tenant, &address, REPORTS_PER_HOUR, hour).await?;
        // Máy chủ website báo hộ bằng API key thì không tính mọi khách là một người (chủ key).
        let user = principal.and_then(own_session);
        if let Some(user) = user {
            let account = format!("comments.report_account:{user}");
            limits::check(tenant, &account, REPORTS_PER_HOUR, hour).await?;
        }
        if input.trap.is_some_and(|trap| !trap.trim().is_empty()) {
            return Ok(());
        }
        let found = peek(tenant, id).await?;
        // Chỉ thứ người xem thấy được mới báo được; không thì như không có, để không dò được bình luận đang chờ.
        if !found.is(status::PUBLISHED) {
            return Err(not_found(id));
        }
        self.live_entry(tenant, found.entry_id, SiteChoice::Tenant).await.map_err(|error| {
            if error.code() == "engage.comment_entry_not_found" { not_found(id) } else { error }
        })?;
        // Mỗi người tính một lần: theo tài khoản nếu đăng nhập, không thì theo khối mạng.
        let sender = user.map_or(address, |user| format!("user:{user}"));
        let key = self.reporter_key(tenant, id, &sender).await?;
        let wide = wide_network(client.ip);
        let network_key = self.reporter_key(tenant, id, &wide).await?;

        let transaction = tenant.db().begin_write().await?;
        let (_, before) = lock(&transaction, found.entry_id, id).await?;
        if !before.is(status::PUBLISHED) {
            // Vừa bị ẩn hay gỡ: việc đã có người lo.
            return transaction.rollback().await;
        }
        let now = Timestamp::now();
        let report = Report {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: before.org_id,
            entry_id: before.entry_id,
            comment_id: id,
            source: Source::User.as_str().to_owned(),
            urgent: false,
            reason: input.reason,
            note,
            reference: None,
            reporter_id: user,
            reporter_key: Some(key),
            network_key: Some(network_key),
            status: report_status::OPEN.to_owned(),
            received_at: now,
            due_at: Source::User.due_at(now)?,
            resolved_at: None,
            resolved_by: None,
            created_at: now,
        };
        let added = transaction
            .insert(report.clone())
            .on_conflict_do_nothing([
                Report::TENANT_ID.key(),
                Report::COMMENT_ID.key(),
                Report::REPORTER_KEY.key(),
            ])
            .exec()
            .await?;
        if added == 0 {
            return transaction.rollback().await;
        }
        let actor = principal.map_or_else(Actor::public, Actor::from);
        self.record(
            &transaction,
            tenant,
            actor,
            events::subject(id),
            &CommentReported::from(&report),
        )
        .await?;
        self.note_report(&transaction, tenant, &before).await?;
        transaction.commit().await
    }

    /// Cộng một việc đang chờ vào bình luận; đủ [`HIDE_AT`] người xem báo thì ẩn tới khi người duyệt quyết.
    async fn note_report(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        before: &Comment,
    ) -> Result<(), Error> {
        // Đếm theo MẠNG chứ không theo người báo: một người báo lúc đăng nhập rồi báo lại lúc đăng xuất vẫn là một mạng. Báo
        // cáo cùng mạng không mất: vẫn nằm trong hàng việc với hạn 48 giờ.
        let networks: Vec<(i64,)> = transaction
            .find::<Report>()
            .filter(Report::COMMENT_ID.eq(before.id))
            .filter(Report::STATUS.eq(report_status::OPEN.to_owned()))
            .filter(Report::SOURCE.eq(Source::User.as_str().to_owned()))
            .select((count_distinct(Report::NETWORK_KEY),))
            .all()
            .await?;
        let networks = networks.first().map_or(0, |(count,)| *count);
        // Người duyệt đã xem và bác báo cáo cho đúng chữ này: báo thêm chỉ vào hàng việc, không để một nhóm người thay
        // nhau báo mà ẩn được nó mãi.
        let hide = before.is(status::PUBLISHED) && !before.reports_cleared && networks >= HIDE_AT;
        let mut after = Comment {
            open_reports: before.open_reports.saturating_add(1),
            // Đổi phiên bản: người duyệt đang mở bản cũ phải đọc lại, nếu không quyết định của họ đóng luôn việc họ chưa
            // thấy.
            updated_at: Timestamp::now(),
            ..before.clone()
        };
        if hide {
            after.status = status::PENDING.to_owned();
            after.held_for = Some(held::REPORTS.to_owned());
        }
        let after = service::save(transaction, before, after).await?;
        if hide {
            let entry = Entry {
                action: "hidden_by_reports",
                from: Some(&before.status),
                to: Some(&after.status),
                ..Entry::default()
            };
            log(transaction, tenant, None, before, entry).await?;
            let event = CommentModerated(Change::updated(
                CommentSnapshot::from(before),
                CommentSnapshot::from(&after),
            ));
            self.record(transaction, tenant, Actor::system(), events::subject(before.id), &event)
                .await?;
        }
        Ok(())
    }

    /// Người duyệt ghi một yêu cầu gỡ. Bình luận còn hiện tới khi có quyết định; hạn tính từ lúc NHẬN yêu cầu.
    pub(crate) async fn request_takedown(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: NewRequest,
    ) -> Result<Report, Error> {
        let now = Timestamp::now();
        let mut problems = Vec::new();
        check_reason(&input.reason, &mut problems);
        let note = text::clean_note("note", input.note.as_deref(), NOTE_MAX, &mut problems);
        let reference =
            text::clean_note("reference", input.reference.as_deref(), REFERENCE_MAX, &mut problems);
        if matches!(input.source, Source::Authority { .. }) && reference.is_none() {
            problems.push(FieldError::new(
                "reference",
                "required",
                "must name the document or request of the authorities",
            ));
        }
        let received_at = input.received_at.unwrap_or(now);
        if received_at > now || received_at < law::before(now, Duration::from_days(RECEIVED_DAYS))?
        {
            problems.push(
                FieldError::new("received_at", "range", "must be within the last {days} days")
                    .with_param("days", RECEIVED_DAYS),
            );
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let found = peek(tenant, id).await?;
        let transaction = tenant.db().begin_write().await?;
        let (_, before) = lock(&transaction, found.entry_id, id).await?;
        scope::duty(principal, &transaction, &COMMENTS_MODERATE, before.org_id, || not_found(id))
            .await?;
        if before.is(status::REMOVED) {
            return Err(kept_by_law());
        }
        if !before.has_text() {
            return Err(Error::conflict(
                "engage.comment_text_deleted",
                "The text of this comment was deleted: there is nothing left to decide.",
            ));
        }
        let report = Report {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: before.org_id,
            entry_id: before.entry_id,
            comment_id: id,
            source: input.source.as_str().to_owned(),
            urgent: input.source.urgent(),
            reason: input.reason,
            note,
            reference,
            reporter_id: Some(principal.user_id()),
            reporter_key: None,
            network_key: None,
            status: report_status::OPEN.to_owned(),
            received_at,
            due_at: input.source.due_at(received_at)?,
            resolved_at: None,
            resolved_by: None,
            created_at: now,
        };
        transaction.insert(report.clone()).exec().await?;
        self.record(
            &transaction,
            tenant,
            Actor::from(principal),
            events::subject(id),
            &CommentReported::from(&report),
        )
        .await?;
        self.note_report(&transaction, tenant, &before).await?;
        transaction.commit().await?;
        Ok(report)
    }

    /// Hàng việc: báo vi phạm và yêu cầu gỡ trong phạm vi đọc, hạn gần nhất trước.
    pub(crate) async fn reports(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        wanted: Option<&str>,
        comment_id: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<Report>, Error> {
        const NO_OWNER: Option<Col<Report, Uuid>> = None;
        let wanted = wanted.unwrap_or(report_status::OPEN);
        if !report_status::ALL.contains(&wanted) {
            return Err(Error::validation(vec![FieldError::new(
                "status",
                "choice",
                "must be `open`, `upheld` or `dismissed`",
            )]));
        }
        let read = tenant.db().read();
        let mut find = read
            .find::<Report>()
            .filter(principal.scope(&COMMENTS_READ, Report::ORG_ID, NO_OWNER)?)
            .filter(Report::STATUS.eq(wanted.to_owned()));
        if let Some(comment_id) = comment_id {
            find = find.filter(Report::COMMENT_ID.eq(comment_id));
        }
        let found = find.page_by(Report::DUE_AT, |report| report.due_at, Report::ID, page).await?;
        let ids: Vec<Uuid> = found.data.iter().map(|report| report.id).collect();
        self.note_read(tenant, principal, "engage.comment_report", &ids, &["note", "reporter_id"])
            .await?;
        Ok(found)
    }

    /// Dấu của một người báo trên một bình luận: HMAC theo khách, không lưu địa chỉ mạng.
    async fn reporter_key(
        &self,
        tenant: &TenantContext,
        comment: Uuid,
        sender: &str,
    ) -> Result<String, Error> {
        let secret = self.secret.derive_for(tenant.id(), REPORTER_KEY).await?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&secret).map_err(Error::internal)?;
        mac.update(format!("{comment}\n{sender}").as_bytes());
        Ok(mac.finalize().into_bytes().iter().map(|byte| format!("{byte:02x}")).collect())
    }
}

/// Mạng của người báo khi đếm số mạng khác nhau: IPv6 gom /48, vì một thuê bao hay một máy chủ thuê thường có cả khối đó
/// (rộng hơn /64 của trần số lần gửi).
fn wide_network(ip: Option<IpAddr>) -> String {
    match ip.map(|ip| ip.to_canonical()) {
        Some(IpAddr::V6(v6)) => {
            let [a, b, c, ..] = v6.segments();
            // address-key: khối /48, không phải địa chỉ thô.
            format!("net:{a:x}:{b:x}:{c:x}::/48")
        }
        other => limits::by_network("net", other),
    }
}

fn check_reason(reason: &str, problems: &mut Vec<FieldError>) {
    if !REASONS.contains(&reason) {
        problems.push(FieldError::new(
            "reason",
            "choice",
            "must be `illegal`, `abuse`, `spam`, `privacy`, `copyright` or `other`",
        ));
    }
}
