//! Phần công khai: website lấy form để vẽ, người xem gửi bài.
//!
//! Thứ tự khi nhận bài: công tắc của khách → form có và đang mở → `Origin` → phiên bản form → MỌI câu trả lời (báo mọi lỗi
//! một lần) → đã nhận bài này chưa → token form và câu đố chống máy của core (400) → trần theo địa chỉ mạng (429) → đáng ngờ (ô bẫy,
//! gửi quá nhanh, quá nhiều bài cùng email, nhiều link, trùng) thì giữ ở `spam` → một transaction ngắn: bài gửi, email và số điện
//! thoại để tra, event, thư báo, dấu "token đã dùng".
//!
//! Người gửi KHÔNG biết bài được nhận hay bị giữ: câu trả lời luôn là một [`Receipt`] giống nhau, không có ID.
//!
//! Ô bẫy và trần theo email KHÔNG giao cho [`SpamGuard`]: nó bỏ hẳn các bài đó, còn ở đây bài được giữ để người phụ trách lấy lại khi
//! đoán nhầm. Trần theo địa chỉ mạng cũng vậy: nó gom IPv4 theo /24 rồi im lặng bỏ, còn ở đây người gửi được báo để chờ.

use autoxide_kernel::access::Principal;
use autoxide_kernel::antispam::{Checked, Claim, Submission, Verdict};
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::http::ClientInfo;
use autoxide_kernel::mail::Mail;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::forms::answers::{Answers, check_answers, count_links, emails, phones, sender_email};
use crate::forms::entity::{
    FormRow, SubmissionEmailRow, SubmissionPhoneRow, SubmissionRow, to_json,
};
use crate::forms::events::{SubmissionReceived, submission_subject};
use crate::forms::fields::{ConsentPurpose, Field, asks_processing_consent, locales};
use crate::forms::inbox::{NEW, SPAM};
use crate::forms::notify;
use crate::forms::rules::{
    SPAM_RETENTION_DAYS, form_closed, form_not_found, normalize_origin, plus_days,
};
use crate::forms::service::{Form, FormService};
use crate::forms::texts::{shown_locale, text};
use crate::limits;
use crate::mail::try_send_in;
use crate::people::own_session;
use crate::switches::Part;

/// Tên form trong token của core (`GET /api/v1/antispam/token?scope=engage:form`), chung cho mọi form của khách.
pub(crate) const SCOPE: &str = "engage:form";

pub(crate) const HOUR: Duration = Duration::from_hours(1);
/// Số bài mỗi địa chỉ mạng gửi được trong một giờ, mọi form của khách cộng lại.
const PER_NETWORK: u32 = 20;
/// Số bài một tài khoản hay một API key gửi được trong một giờ: bên gọi có danh tính thì core bỏ qua token và câu đố, nên phải có trần này.
pub(crate) const PER_CALLER: u32 = 60;
/// Số bài mang cùng một email người gửi trong một giờ; quá thì bài bị giữ như spam mà không báo.
const PER_EMAIL: u32 = 10;
/// Số thư báo mỗi form trong một giờ: đợt gửi rác từ nhiều địa chỉ không làm ngập hộp thư của người phụ trách. Quá trần
/// thì bài vẫn vào hộp thư quản trị, chỉ không có thư báo.
const MAILS_PER_FORM: u32 = 60;
/// Nhiều link hơn số này thì giữ lại như spam.
const LINKS_MAX: usize = 3;
/// Cùng nội dung tới cùng form trong chừng này thì giữ lại như spam.
const DUPLICATE_WINDOW: Duration = Duration::from_hours(24);
const URL_MAX: usize = 2_048;

/// Bài gửi, như website gửi lên.
#[derive(Debug, Clone)]
pub(crate) struct NewSubmission {
    pub answers: Answers,
    /// Phiên bản form người xem đã thấy.
    pub fields_version: i32,
    /// Ngôn ngữ form đã hiện.
    pub locale: String,
    pub page_url: Option<String>,
    pub submission_key: Option<Uuid>,
    pub trap: Option<String>,
    /// Token form và lời giải câu đố của core.
    pub form_token: Option<String>,
    pub challenge: Option<String>,
}

/// Câu trả lời cho người gửi, như nhau trong mọi trường hợp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Receipt {
    pub message: Option<String>,
}

/// Form như website vẽ: chữ ở một ngôn ngữ.
#[derive(Debug, Clone)]
pub(crate) struct PublicForm {
    pub form: Form,
    pub locale: String,
    /// Đang nhận bài: form mở và khách không tắt phần form.
    pub open: bool,
}

/// Bằng chứng một ô đồng ý: nguyên văn chữ đã hiện. Lưu cùng bài gửi (Luật 91/2025/QH15 Điều 9: chứng minh được ai, lúc
/// nào, đồng ý điều gì).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Consent {
    pub field: String,
    pub purpose: ConsentPurpose,
    pub text: String,
    pub locale: String,
    pub fields_version: i32,
    pub at: Timestamp,
}

impl FormService {
    /// Form `key` để website vẽ. Form đóng vẫn trả, để website báo "đã đóng" thay vì lỗi.
    pub(crate) async fn public_form(
        &self,
        tenant: &TenantContext,
        key: &str,
        locale: Option<&str>,
    ) -> Result<PublicForm, Error> {
        let form = self.form_by_key(tenant, key).await?;
        let open = form.is_open()
            && self.switches.is_on(tenant, Part::Forms).await?
            && !is_frozen(tenant, form.row.org_id).await?;
        let locale = locale_of(&form, locale);
        Ok(PublicForm { form, locale, open })
    }

    /// Nhận một bài gửi cho form `key` (thứ tự các bước ở đầu file).
    pub(crate) async fn submit(
        &self,
        tenant: &TenantContext,
        key: &str,
        client: &ClientInfo,
        principal: Option<&Principal>,
        input: NewSubmission,
    ) -> Result<Receipt, Error> {
        if !self.switches.is_on(tenant, Part::Forms).await? {
            return Err(Error::conflict(
                "engage.forms_disabled",
                "This website does not take form submissions now.",
            ));
        }
        let form = self.form_by_key(tenant, key).await?;
        if !form.is_open() {
            return Err(form_closed());
        }
        check_origin(&form, client.origin.as_deref())?;
        if input.fields_version != form.row.version {
            // Không nhận bài điền theo form cũ: chữ đồng ý người xem đã đọc có thể khác chữ đang lưu.
            return Err(form_changed());
        }
        let locale = locale_of(&form, Some(&input.locale));
        let mut problems = Vec::new();
        let page_url = check_page_url(input.page_url.as_deref(), &mut problems);
        let answers = check_answers(&form.fields, &input.answers, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let receipt = Receipt {
            message: text(&form.success_message, &locale, &form.row.default_locale)
                .map(str::to_owned),
        };
        // Gửi lại bài đã nhận (bấm hai lần, mạng chập chờn): không tính vào trần, không ghi gì. Hai lần gửi CÙNG LÚC lọt
        // qua câu đọc này thì khoá duy nhất ở lệnh chèn chặn.
        if let Some(sent) = input.submission_key
            && self.is_received(tenant, form.row.id, sent).await?
        {
            return Ok(receipt);
        }
        let checked = self.check_sender(tenant, client, principal, &input).await?;
        let now = Timestamp::now();
        let data = to_json(&answers)?;
        let content_hash = sha256(&data);
        // Lượt đã đếm vào các trần mà người khác cùng chịu: trả lại nếu bài này rốt cuộc không được ghi.
        let mut counted = Vec::new();
        let spam_reason = match &checked.verdict {
            Verdict::Quarantine { reasons } => Some(reasons.first().copied().unwrap_or("held")),
            _ => {
                let content = (&answers, content_hash.as_str());
                self.spam_reason(tenant, &form, &input, content, now, &mut counted).await?
            }
        };
        let status = if spam_reason.is_some() { SPAM } else { NEW };
        // Hạn lưu nằm trong phiên bản form nên `store` kiểm phiên bản cũng là kiểm hạn này còn đúng.
        let kept_until = plus_days(now, form.row.retention_days);
        let expires_at = match spam_reason {
            Some(_) => kept_until.min(plus_days(now, SPAM_RETENTION_DAYS)),
            None => kept_until,
        };
        let row = SubmissionRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: form.row.org_id,
            form_id: form.row.id,
            form_version: form.row.version,
            status: status.to_owned(),
            spam_reason: spam_reason.map(str::to_owned),
            consents: to_json(&consents(&form, &answers, &locale, now))?,
            answers: data,
            locale,
            page_url,
            submission_key: input.submission_key,
            content_hash,
            user_id: account_of(principal, &form.fields),
            created_at: now,
            updated_at: now,
            kept_until,
            expires_at,
        };
        let mails = self.notifications(tenant, &form, &row, &answers, &mut counted).await?;
        let stored = self.store(tenant, &form, row, &answers, mails, &checked).await;
        if !matches!(stored, Ok(true)) {
            limits::refund(tenant, &counted, HOUR).await?;
        }
        stored?;
        Ok(receipt)
    }

    /// Người gửi có qua được lớp chống máy không: token form, câu đố, trần theo người gọi hay địa chỉ mạng.
    async fn check_sender(
        &self,
        tenant: &TenantContext,
        client: &ClientInfo,
        principal: Option<&Principal>,
        input: &NewSubmission,
    ) -> Result<Checked, Error> {
        let submission = Submission::new(SCOPE, client)
            .principal(principal)
            .form_token(input.form_token.as_deref())
            .challenge(input.challenge.as_deref());
        let checked = self.guard.check(tenant, &submission, &self.guard_limits).await?;
        // Máy chủ website gửi hộ bằng API key thì mọi khách chung một địa chỉ: chỉ tính trần theo key ở trên.
        if principal.is_none() {
            let sender = limits::by_network("forms.submit", client.ip);
            limits::check(tenant, &sender, PER_NETWORK, HOUR).await?;
        }
        Ok(checked)
    }

    /// Ghi bài gửi cùng thư báo `mails`. `false`: không ghi gì, vì bài cùng `submission_key`, hay đúng bài này cùng token form, đã có.
    async fn store(
        &self,
        tenant: &TenantContext,
        form: &Form,
        row: SubmissionRow,
        answers: &Answers,
        mails: Vec<Mail>,
        checked: &Checked,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Nút (website) đang khoá không nhận gì mới (`org_frozen`), như bình luận.
        OrgTree::ensure_writable(&transaction, tenant.id(), OrgId::from_uuid(row.org_id)).await?;
        // Giữ khoá đọc dòng form tới hết transaction: form đang bị xoá, đóng hay sửa thì chờ, rồi xét theo bản mới. Nhiều
        // bài gửi cùng lúc không chặn nhau (khoá đọc dùng chung).
        let current = transaction
            .find::<FormRow>()
            .for_share()
            .filter(FormRow::ID.eq(form.row.id))
            .one()
            .await?
            .ok_or_else(form_not_found)?;
        if current.status != form.row.status {
            return Err(form_closed());
        }
        if current.version != form.row.version {
            return Err(form_changed());
        }
        let inserted = transaction
            .insert(row.clone())
            .on_conflict_do_nothing([
                SubmissionRow::TENANT_ID.key(),
                SubmissionRow::FORM_ID.key(),
                SubmissionRow::SUBMISSION_KEY.key(),
            ])
            .exec()
            .await?;
        if inserted == 0 {
            transaction.rollback().await?;
            return Ok(false);
        }
        // Token form chỉ tạo được một bài: gửi lại cùng token (kể cả hai request cùng lúc) thì huỷ lượt sau.
        let print = sha256(&format!("{} {}", row.form_id, row.content_hash));
        if let Claim::Replay { result } = checked.claim(&transaction, Some(&print)).await? {
            transaction.rollback().await?;
            return limits::same_submission(result.as_deref(), &print).map(|()| false);
        }
        store_contacts(&transaction, &row, answers).await?;
        if row.status == NEW {
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::public(),
                    submission_subject(row.id),
                    &SubmissionReceived(Change::created((&row).into())),
                )
                .await?;
        }
        for mail in mails {
            self.notify(&transaction, tenant, row.id, mail).await?;
        }
        transaction.commit().await?;
        // Không ghi câu trả lời, email hay địa chỉ mạng vào log.
        tracing::info!(form_id = %row.form_id, submission_id = %row.id, status = row.status, "form submission stored");
        Ok(true)
    }

    /// Thư báo của bài `row`; rỗng khi bài bị giữ, form không khai người nhận, hay đã quá trần thư báo của form (bài vẫn vào hộp thư
    /// quản trị). Đếm bằng kết nối riêng nên gọi trước transaction ghi bài.
    async fn notifications(
        &self,
        tenant: &TenantContext,
        form: &Form,
        row: &SubmissionRow,
        answers: &Answers,
        counted: &mut Vec<(String, u32)>,
    ) -> Result<Vec<Mail>, Error> {
        if row.status != NEW || form.notify_emails.is_empty() {
            return Ok(Vec::new());
        }
        let key = format!("forms.notify:{}", form.row.id);
        if limits::hit(tenant, &key, MAILS_PER_FORM, HOUR).await?.is_some() {
            return Ok(Vec::new());
        }
        counted.push((key, MAILS_PER_FORM));
        Ok(notify::mails(&self.translations, form, row, answers))
    }

    /// Xếp thư báo cùng transaction với bài. Thư không bao giờ làm hỏng việc nhận bài.
    async fn notify(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        submission: Uuid,
        mail: Mail,
    ) -> Result<(), Error> {
        if try_send_in(&self.mailer, transaction, tenant, mail.clone()).await? {
            return Ok(());
        }
        // Bộ gửi thư không nhận địa chỉ của người gửi: vẫn báo, chỉ bỏ `Reply-To`.
        let mut plain = mail;
        plain.reply_to = None;
        if !try_send_in(&self.mailer, transaction, tenant, plain).await? {
            tracing::error!(submission_id = %submission, "a form notification could not be sent");
        }
        Ok(())
    }

    async fn form_by_key(&self, tenant: &TenantContext, key: &str) -> Result<Form, Error> {
        let read = tenant.db().read_latest();
        let row = read.find::<FormRow>().filter(FormRow::KEY.eq(key.to_owned())).one().await?;
        Form::of(row.ok_or_else(form_not_found)?)
    }

    async fn is_received(
        &self,
        tenant: &TenantContext,
        form: Uuid,
        key: Uuid,
    ) -> Result<bool, Error> {
        let read = tenant.db().read_latest();
        read.find::<SubmissionRow>()
            .filter(SubmissionRow::FORM_ID.eq(form))
            .filter(SubmissionRow::SUBMISSION_KEY.eq(Some(key)))
            .exists()
            .await
    }

    /// Vì sao bài đáng ngờ; `None`: bài thường. Bài đáng ngờ được giữ ở `spam` chứ không bỏ: đoán nhầm thì người phụ trách
    /// còn lấy lại được.
    async fn spam_reason(
        &self,
        tenant: &TenantContext,
        form: &Form,
        input: &NewSubmission,
        (answers, content_hash): (&Answers, &str),
        now: Timestamp,
        counted: &mut Vec<(String, u32)>,
    ) -> Result<Option<&'static str>, Error> {
        // Ô bẫy ẩn: người không thấy nên để trống, máy điền mọi ô.
        if input.trap.as_deref().is_some_and(|trap| !trap.trim().is_empty()) {
            return Ok(Some("trap"));
        }
        // Nhiều bài mang cùng một email trong một giờ. Không báo cho người gửi (nói ra là cho biết địa chỉ đang được dùng), và
        // giữ chứ không bỏ: người khác có thể lạm dụng địa chỉ của một khách thật để bài của họ bị chặn.
        if let Some(email) = sender_email(&form.fields, answers) {
            let key = format!("forms.email:{email}");
            if limits::hit(tenant, &key, PER_EMAIL, HOUR).await?.is_some() {
                return Ok(Some("email_limit"));
            }
            counted.push((key, PER_EMAIL));
        }
        if count_links(answers) > LINKS_MAX {
            return Ok(Some("links"));
        }
        // Form không hỏi gì riêng của từng người (chỉ chọn trong danh sách): nhiều người trả lời y hệt nhau là bình thường.
        if !asks_processing_consent(&form.fields) {
            return Ok(None);
        }
        let since = now.checked_sub(DUPLICATE_WINDOW).unwrap_or(now);
        let read = tenant.db().read_latest();
        let repeated = read
            .find::<SubmissionRow>()
            .filter(SubmissionRow::FORM_ID.eq(form.row.id))
            .filter(SubmissionRow::CONTENT_HASH.eq(content_hash.to_owned()))
            .filter(SubmissionRow::CREATED_AT.gt(since))
            .exists()
            .await?;
        Ok(repeated.then_some("duplicate"))
    }
}

/// Email và số điện thoại trong bài `row`, để tìm mọi bài của một người khi họ đòi xem hay xoá dữ liệu.
async fn store_contacts(
    transaction: &TenantTx,
    row: &SubmissionRow,
    answers: &Answers,
) -> Result<(), Error> {
    let emails: Vec<SubmissionEmailRow> = emails(answers)
        .into_iter()
        .map(|email| SubmissionEmailRow {
            id: Uuid::now_v7(),
            tenant_id: row.tenant_id,
            org_id: row.org_id,
            form_id: row.form_id,
            submission_id: row.id,
            email,
        })
        .collect();
    if !emails.is_empty() {
        transaction.insert_many(emails).exec().await?;
    }
    let phones = phone_rows(row, answers);
    if !phones.is_empty() {
        transaction.insert_many(phones).exec().await?;
    }
    Ok(())
}

/// Các dòng để tra bài `row` theo số điện thoại.
pub(crate) fn phone_rows(row: &SubmissionRow, answers: &Answers) -> Vec<SubmissionPhoneRow> {
    let rows = phones(answers).into_iter().map(|phone| SubmissionPhoneRow {
        id: Uuid::now_v7(),
        tenant_id: row.tenant_id,
        org_id: row.org_id,
        form_id: row.form_id,
        submission_id: row.id,
        phone,
    });
    rows.collect()
}

/// Ngôn ngữ form hiện ra khi được hỏi bằng `asked`.
fn locale_of(form: &Form, asked: Option<&str>) -> String {
    let default = form.row.default_locale.as_str();
    shown_locale(&locales(&form.fields, default), asked, default)
}

/// Bằng chứng của từng ô đồng ý ĐÃ đánh dấu; ô không đánh dấu thì không có dòng nào.
fn consents(form: &Form, answers: &Answers, locale: &str, at: Timestamp) -> Vec<Consent> {
    let ticked = form.fields.iter().filter(|field| answers.contains_key(&field.key));
    ticked
        .filter_map(|field| {
            Some(Consent {
                field: field.key.clone(),
                purpose: field.consent()?,
                text: text(&field.label, locale, &form.row.default_locale)?.to_owned(),
                locale: locale.to_owned(),
                fields_version: form.row.version,
                at,
            })
        })
        .collect()
}

/// Tài khoản gắn với bài gửi, để người đó xuất / xoá được bài của mình. Chỉ khi chính họ đăng nhập (API key của máy chủ
/// website gửi hộ mọi khách thì không gắn vào chủ key), và form đã xin đồng ý xử lý dữ liệu (khảo sát ẩn danh thì không
/// âm thầm gắn tên người trả lời).
fn account_of(principal: Option<&Principal>, fields: &[Field]) -> Option<Uuid> {
    let person = principal.and_then(own_session)?;
    asks_processing_consent(fields).then_some(person)
}

/// Trang gửi form phải thuộc danh sách của form (khi có danh sách). Header `Origin` do trình duyệt đặt; máy gọi thẳng API
/// không gửi nó và đi qua — bước này chặn website khác nhúng form, không phải chặn máy.
fn check_origin(form: &Form, origin: Option<&str>) -> Result<(), Error> {
    let Some(origin) = origin.filter(|_| !form.allowed_origins.is_empty()) else { return Ok(()) };
    if normalize_origin(origin).is_some_and(|origin| form.allowed_origins.contains(&origin)) {
        return Ok(());
    }
    Err(Error::forbidden(
        "engage.form_origin_not_allowed",
        "This form cannot be sent from this website.",
    ))
}

/// Nút của form đang khoá không: website biết trước mà không hiện form. Chỉ để báo; lúc ghi kiểm lại trong transaction.
async fn is_frozen(tenant: &TenantContext, org: Uuid) -> Result<bool, Error> {
    let read = tenant.db().read_latest();
    match OrgTree::ensure_writable_unlocked(&read, tenant.id(), OrgId::from_uuid(org)).await {
        Ok(()) => Ok(false),
        Err(error) if error.code() == "org_frozen" => Ok(true),
        Err(error) => Err(error),
    }
}

fn form_changed() -> Error {
    Error::conflict(
        "engage.form_changed",
        "This form changed since it was shown. Load it again, then send it.",
    )
}

/// Trang chứa form: địa chỉ `http(s)`. Bỏ phần sau `?` và `#`: chúng hay mang mã theo dõi, token, email — không cần cho việc
/// biết bài gửi từ trang nào.
fn check_page_url(raw: Option<&str>, problems: &mut Vec<FieldError>) -> Option<String> {
    let raw = raw.map(str::trim).filter(|raw| !raw.is_empty())?;
    let bare = raw.split(['?', '#']).next().unwrap_or_default();
    let (scheme, rest) = bare.split_once("://").unwrap_or_default();
    let host = rest.split('/').next().unwrap_or_default();
    let valid = matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
        && is_plain_host(host)
        && bare.len() <= URL_MAX
        && !bare.chars().any(|c| {
            c.is_whitespace() || c.is_control() || crate::forms::texts::is_hidden_control(c)
        });
    if !valid {
        problems.push(FieldError::new(
            "page_url",
            "invalid",
            "must be an `https://` (or `http://`) URL",
        ));
        return None;
    }
    Some(bare.to_owned())
}

/// Tên máy (và cổng) viết bằng ASCII, như trình duyệt gửi. `\`, `@` hay ký tự lạ làm người đọc và trình duyệt hiểu ra hai máy
/// khác nhau.
fn is_plain_host(host: &str) -> bool {
    !host.is_empty()
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dia_chi_trang_bo_phan_sau_dau_hoi() {
        let check = |raw: &str| {
            let mut problems = Vec::new();
            (check_page_url(Some(raw), &mut problems), problems.len())
        };
        let page = Some("https://www.example.com/lien-he".to_owned());
        assert_eq!(check("https://www.example.com/lien-he?email=a@example.com#x"), (page, 0));
        assert_eq!(check("  "), (None, 0));
        for bad in [
            "javascript:alert(1)",
            "https://u:p@example.com/",
            "//example.com",
            "https://",
            "https://a b",
            r"https://evil.example\.good.example/",
            "https://xấu.example/",
        ] {
            assert_eq!(check(bad), (None, 1), "{bad}");
        }
    }
}
