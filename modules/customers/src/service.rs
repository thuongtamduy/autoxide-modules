//! Hồ sơ khách: tạo, xem, tìm, sửa, xoá. Luật nằm ở đây; REST (`http/`) và tool MCP (`tools/`) chỉ gọi vào. Việc khác của cùng service ở
//! `addresses.rs`, `groups.rs`, `labels.rs`, `notes.rs`, `merge.rs`, `files.rs`; phần của chính người mua ở `own.rs`.
//!
//! **Thứ tự khoá** (mọi lệnh ghi): dòng khách (nhiều dòng thì theo ID) → nhóm / nhãn → dòng con. Lệnh nào đổi dòng con của một khách cũng khoá dòng
//! khách trước, nên xoá hay gộp một khách không để lại dòng mồ côi.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use autoxide_address::api::AdministrativeUnits;
use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{AcceptedBy, Cond, Handle, Queries as _, Tenant, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Event, Outbox};
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::privacy::SensitiveReads;
use autoxide_kernel::search::TextSearch;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use modules_common::caller;
use uuid::Uuid;

use crate::api::Purchases;
use crate::contacts::{self, SelfTyped};
use crate::entity::{Address, Customer, CustomerLabel, Merged, Note, source, status};
use crate::events::{self, CustomerCreated, CustomerDeleted, CustomerUpdated};
use crate::loyalty::entity::{Bucket, Entry, Fact, Member, PointsOrder, TierChange};
use crate::loyalty::joining::follow_birth_date;
use crate::loyalty::orders::Plan;
use crate::loyalty::stake::nothing_to_lose;
use crate::merge::merged_into;
use crate::permissions::{CUSTOMERS_DELETE, CUSTOMERS_READ, CUSTOMERS_WRITE};
use crate::scope;
use crate::settings::Settings;
use crate::text::{self, Exact, Profile, ProfileInput, finish, next_version, search_text};

pub(crate) const SEARCH: TextSearch<Customer> =
    TextSearch::new(Customer::SEARCH_TEXT, Customer::ID);

/// Lọc danh sách khách. Không có ô tìm: chữ tìm là dữ liệu cá nhân nên đi trong thân request (`search`).
#[derive(Debug, Clone, Default)]
pub(crate) struct CustomerFilter {
    pub org_id: Option<Uuid>,
    pub status: Option<String>,
    pub group_id: Option<Uuid>,
    pub label_id: Option<Uuid>,
    /// Chỉ hồ sơ nghi trùng.
    pub duplicates: bool,
}

/// Một khách kèm nhãn. Nhóm, nhãn chỉ trả ID: đổi tên một nhóm không đổi phiên bản của từng khách, nên kèm tên thì `ETag` cũ sẽ nói sai.
#[derive(Debug, Clone)]
pub(crate) struct CustomerView {
    pub customer: Customer,
    pub label_ids: Vec<Uuid>,
    /// Email, số chưa ai kiểm (`contacts::unchecked`).
    pub unchecked: SelfTyped,
}

/// Điều nhân viên đổi ở một hồ sơ.
#[derive(Clone)]
pub(crate) struct Change {
    pub profile: ProfileInput,
    pub status: Option<String>,
    /// Email, số nhân viên đã kiểm là của người này (`contacts::EMAIL`, `PHONE`).
    pub checked: Vec<String>,
}

pub(crate) struct CustomerService {
    pub(crate) outbox: Outbox,
    /// Khoá mã hoá số giấy tờ của hội viên.
    pub(crate) secrets: Arc<SecretKey>,
    pub(crate) reads: SensitiveReads,
    pub(crate) settings: Settings,
    pub(crate) units: Arc<dyn AdministrativeUnits>,
    pub(crate) jobs: JobQueue,
    /// Đơn hàng: `orders` cắm vào lúc khởi động (`api::Loyalty::plug_purchases`). Chưa cắm thì không đơn nào tích điểm.
    pub(crate) purchases: OnceLock<Arc<dyn Purchases>>,
    pub(crate) plan: Plan,
}

impl CustomerService {
    /// Nhân viên thêm một khách. Email hay số đã có người giữ thì 409.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        input: ProfileInput,
    ) -> Result<CustomerView, Error> {
        let allowed = self.settings.optional(tenant).await?;
        let mut problems = Vec::new();
        let profile = Profile::default().changed(&input, allowed, "", &mut problems);
        finish(problems)?;
        let attempt = || self.create_once(tenant, principal, org, &profile);
        let customer = tenant.db().write_with_retry(attempt).await?;
        Ok(CustomerView { customer, label_ids: Vec::new(), unchecked: SelfTyped::NO })
    }

    async fn create_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        profile: &Profile,
    ) -> Result<Customer, Error> {
        let transaction = tenant.db().begin_write().await?;
        let org = match org {
            Some(org) => org,
            None => principal.default_unit(&transaction, &CUSTOMERS_WRITE).await?.as_uuid(),
        };
        principal.require_write_at(&transaction, &CUSTOMERS_WRITE, scope::target(org)).await?;
        let customer = new_customer(tenant, org, profile, source::STAFF, by_person(principal));
        let (email, phone) = (customer.email.as_ref(), customer.phone.as_ref());
        let typed = SelfTyped::NO;
        let taken = contacts::hold(&transaction, tenant, customer.id, email, phone, typed).await?;
        if !taken.is_empty() {
            return Err(contacts::taken(&taken));
        }
        transaction.insert(customer.clone()).exec().await?;
        self.record_created(&transaction, tenant, Actor::from(principal), &customer).await?;
        transaction.commit().await?;
        Ok(customer)
    }

    pub(crate) async fn record_created(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        customer: &Customer,
    ) -> Result<(), Error> {
        let event = CustomerCreated {
            org_id: customer.org_id,
            customer_id: customer.id,
            source: customer.source.clone(),
        };
        self.record(transaction, tenant, actor, customer.id, &event).await
    }

    /// Một trang khách, mới nhất trước.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &CustomerFilter,
        page: &PageRequest,
    ) -> Result<Page<CustomerView>, Error> {
        let scope = scope::within(principal, &CUSTOMERS_READ, Customer::ORG_ID)?;
        let read = tenant.db().read();
        let mut find = read.find::<Customer>().filter(scope);
        if let Some(org) = filter.org_id {
            find = find.filter(Customer::ORG_ID.eq(org));
        }
        if let Some(status) = &filter.status {
            find = find.filter(Customer::STATUS.eq(checked_status(status)?));
        }
        if let Some(group) = filter.group_id {
            find = find.filter(Customer::GROUP_ID.eq(Some(group)));
        }
        if let Some(label) = filter.label_id {
            let marked =
                read.sub(CustomerLabel::CUSTOMER_ID).filter(CustomerLabel::LABEL_ID.eq(label));
            find = find.filter(Customer::ID.exists_in(marked, CustomerLabel::CUSTOMER_ID));
        }
        if filter.duplicates {
            find = find.filter(Customer::DUPLICATE_SINCE.is_not_null());
        }
        let found = find.page(Customer::ID, page).await?;
        self.shown(tenant, principal, &read, found).await
    }

    /// Tìm khách theo tên, email, số điện thoại. Gõ trọn một email hay một số thì tìm đúng nó, dù gõ dạng nào.
    pub(crate) async fn search(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        typed: &str,
        page: &PageRequest,
    ) -> Result<Page<CustomerView>, Error> {
        let scope = scope::within(principal, &CUSTOMERS_READ, Customer::ORG_ID)?;
        let mut problems = Vec::new();
        let typed = text::line("q", typed, 1, 200, &mut problems);
        finish(problems)?;
        let read = tenant.db().read();
        let find = read.find::<Customer>().filter(scope);
        let found = match text::exact(&typed) {
            Some(Exact::Email(email)) => {
                find.filter(Customer::EMAIL.eq(Some(email))).page(Customer::ID, page).await?
            }
            Some(Exact::Phone(phone)) => {
                find.filter(Customer::PHONE.eq(Some(phone))).page(Customer::ID, page).await?
            }
            None => SEARCH.page(find, Some(&typed), page).await?,
        };
        self.shown(tenant, principal, &read, found).await
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<CustomerView, Error> {
        let read = tenant.db().read();
        let customer = readable(&read, principal, &CUSTOMERS_READ, id).await?;
        self.note_read(tenant, principal, "customers.customer", &[id], &PERSONAL).await?;
        views(&read, vec![customer]).await?.pop().ok_or_else(|| not_found(id))
    }

    /// Các hồ sơ khác cùng email hay số điện thoại với hồ sơ `id`, trong phạm vi người gọi thấy được.
    pub(crate) async fn duplicates(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<CustomerView>, Error> {
        let read = tenant.db().read();
        let customer = readable(&read, principal, &CUSTOMERS_READ, id).await?;
        let mut same = Cond::any();
        if let Some(email) = customer.email {
            same = same.with(Customer::EMAIL.eq(Some(email)));
        }
        if let Some(phone) = customer.phone {
            same = same.with(Customer::PHONE.eq(Some(phone)));
        }
        let find = read
            .find::<Customer>()
            .filter(scope::within(principal, &CUSTOMERS_READ, Customer::ORG_ID)?)
            .filter(same)
            .filter(Customer::ID.ne(id));
        let found = find.page(Customer::ID, page).await?;
        self.shown(tenant, principal, &read, found).await
    }

    /// Ghi nhật ký đọc dữ liệu cá nhân rồi kèm nhãn cho cả trang.
    async fn shown<D>(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        db: &D,
        page: Page<Customer>,
    ) -> Result<Page<CustomerView>, Error>
    where
        D: Handle,
        Tenant: AcceptedBy<D::Access>,
    {
        let ids: Vec<Uuid> = page.data.iter().map(|customer| customer.id).collect();
        self.note_read(tenant, principal, "customers.customer", &ids, &PERSONAL).await?;
        let data = views(db, page.data).await?;
        Ok(Page { data, pagination: page.pagination })
    }

    pub(crate) async fn note_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        ids: &[Uuid],
        fields: &[&str],
    ) -> Result<(), Error> {
        self.reads.record(tenant, principal, "customers", kind, ids, fields).await
    }

    /// Nhân viên sửa hồ sơ. Email hay số mới đã có người giữ thì 409; giữ nguyên email đang nghi trùng thì vẫn sửa được phần khác.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        change: Change,
        expected: Option<Timestamp>,
    ) -> Result<CustomerView, Error> {
        let allowed = self.settings.optional(tenant).await?;
        let Change { profile: input, status, checked } = change;
        let new_status = status.as_deref().map(checked_status).transpose()?;
        self.open(tenant, principal, id).await?;
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let before =
                lock_for_write(&transaction, principal, &CUSTOMERS_WRITE, id, expected).await?;
            let mut problems = Vec::new();
            let was = Profile::of(&before);
            let profile = was.changed(&input, allowed, "", &mut problems);
            let person = by_person(principal);
            // Lời xác nhận nói về giá trị người đó đã đọc: không nêu phiên bản thì có thể đang xác nhận email người mua vừa đổi xong.
            if !checked.is_empty() && !person {
                problems.push(FieldError::new(
                    "checked",
                    "person",
                    "must come from a person: an AI agent or another system cannot make sure \
                     whose email or phone it is",
                ));
            } else if !checked.is_empty() && expected.is_none() {
                problems.push(FieldError::new(
                    "checked",
                    "version",
                    "needs the version of the profile you read, not `*`: its owner \
                     may have changed the email or phone since",
                ));
            }
            for (at, kind) in checked.iter().enumerate() {
                let value = match kind.as_str() {
                    contacts::EMAIL => Some(&profile.email),
                    contacts::PHONE => Some(&profile.phone),
                    _ => None,
                };
                let field = format!("checked.{at}");
                problems.extend(match value {
                    None => Some(FieldError::new(field, "choice", "must be `email` or `phone`")),
                    Some(None) => Some(FieldError::new(
                        field,
                        "missing",
                        "is empty in the profile: there is nothing to check",
                    )),
                    Some(Some(_)) => None,
                });
            }
            finish(problems)?;
            let mut fields = was.differences(&profile);
            // Nhân viên xác nhận thứ người mua từng tự gõ: như họ tự tay ghi lại đúng giá trị đó, nên người khác đang giữ nó thì cũng 409.
            let one = std::slice::from_ref(&before);
            let typed = contacts::unchecked(&transaction, one).await?.remove(&id);
            let mut machine = before.machine_typed(&profile, !person);
            for (kind, typed) in typed.iter().flat_map(|typed| typed.kinds()) {
                let confirmed = checked.iter().any(|one| one == kind);
                let doubt =
                    if kind == contacts::EMAIL { &mut machine.email } else { &mut machine.phone };
                let doubted = typed || *doubt;
                *doubt &= !confirmed;
                if doubted
                    && checked.iter().any(|one| one == kind)
                    && !fields.iter().any(|one| one == kind)
                {
                    fields.push(kind.to_owned());
                }
            }
            let status = new_status.clone().unwrap_or_else(|| before.status.clone());
            if status != before.status {
                fields.push("status".to_owned());
            }
            if fields.is_empty() {
                let mut shown = views(&transaction, vec![before]).await?;
                return shown.pop().ok_or_else(|| not_found(id));
            }
            // Người mua tự gõ email, nhân viên chỉ sửa tên thì email ấy vẫn chưa ai kiểm. AI agent ghi email mới vào hồ sơ mà chủ tài khoản từng
            // tự gõ thì cũng chưa người nào kiểm.
            let kept = |field: &str| !fields.iter().any(|changed| changed == field);
            let typed = before.typed();
            let own = !person && before.of_account();
            let typed = SelfTyped {
                email: if kept(contacts::EMAIL) { typed.email } else { own },
                phone: if kept(contacts::PHONE) { typed.phone } else { own },
            };
            let (after, taken) =
                save_profile(&transaction, tenant, &before, &profile, status, typed, machine)
                    .await?;
            // Chỉ chặn điều lệnh này làm: email vốn đã trùng từ trước thì không cản việc sửa tên.
            let new: Vec<&'static str> =
                taken.into_iter().filter(|kind| fields.iter().any(|field| field == kind)).collect();
            if !new.is_empty() {
                return Err(contacts::taken(&new));
            }
            if before.birth_date != after.birth_date {
                follow_birth_date(&transaction, id, after.birth_date, person).await?;
            }
            self.record_updated(&transaction, tenant, Actor::from(principal), &after, fields)
                .await?;
            let mut shown = views(&transaction, vec![after]).await?;
            transaction.commit().await?;
            shown.pop().ok_or_else(|| not_found(id))
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Trước một lệnh mà câu trả lời mang dữ liệu của khách `id`: đòi quyền đọc, và ghi nhật ký như một lần đọc. Không thì quyền ghi (hay gộp) một mình
    /// cũng đọc được hồ sơ mà không để lại dấu.
    pub(crate) async fn open(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        // Không có quyền đọc ở đâu cả thì nói thẳng là thiếu quyền, như lúc mở khách.
        principal.may_attempt(&CUSTOMERS_READ)?;
        let read = tenant.db().read_latest();
        readable(&read, principal, &CUSTOMERS_READ, id).await?;
        self.note_read(tenant, principal, "customers.customer", &[id], &PERSONAL).await
    }

    /// Ghi event "hồ sơ đổi", trừ khi không có gì đổi.
    pub(crate) async fn record_updated(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        customer: &Customer,
        fields: Vec<String>,
    ) -> Result<(), Error> {
        if fields.is_empty() {
            return Ok(());
        }
        let event = CustomerUpdated { org_id: customer.org_id, customer_id: customer.id, fields };
        self.record(transaction, tenant, actor, customer.id, &event).await
    }

    /// Xoá hẳn một khách cùng mọi thứ module giữ về họ. `lose_loyalty`: người xoá chấp nhận mất cả điểm, hạng.
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
        lose_loyalty: bool,
    ) -> Result<(), Error> {
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let customer =
                lock_for_write(&transaction, principal, &CUSTOMERS_DELETE, id, expected).await?;
            if !lose_loyalty {
                nothing_to_lose(&transaction, id).await?;
            }
            let mut merged = merged_into(&transaction, &[customer.id]).await?;
            delete_rows(&transaction, &[customer.id]).await?;
            let event = CustomerDeleted {
                org_id: customer.org_id,
                customer_id: customer.id,
                erased: false,
                merged_ids: merged.remove(&customer.id).unwrap_or_default(),
            };
            self.record(&transaction, tenant, Actor::from(principal), id, &event).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }

    pub(crate) async fn record<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        customer: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let subject = events::customer_subject(customer);
        self.outbox.record(transaction, tenant, actor, subject, event).await
    }
}

/// Trường nào của hồ sơ được ghi trong nhật ký đọc.
const PERSONAL: [&str; 5] = ["name", "email", "phone", "birth_date", "gender"];

pub(crate) fn new_customer(
    tenant: &TenantContext,
    org: Uuid,
    profile: &Profile,
    source: &str,
    person: bool,
) -> Customer {
    let now = Timestamp::now();
    Customer {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: org,
        user_id: None,
        search_text: search_text(profile),
        name: profile.name.clone(),
        email: profile.email.clone(),
        phone: profile.phone.clone(),
        birth_date: profile.birth_date,
        gender: profile.gender.clone(),
        locale: profile.locale.clone(),
        status: status::ACTIVE.to_owned(),
        group_id: None,
        source: source.to_owned(),
        source_note: None,
        duplicate_since: None,
        email_unchecked: false,
        phone_unchecked: false,
        had_account: false,
        email_by_machine: !person && profile.email.is_some(),
        phone_by_machine: !person && profile.phone.is_some(),
        created_at: now,
        updated_at: now,
        profile_updated_at: now,
    }
}

/// Ghi `profile` vào hồ sơ `before` (dòng đã khoá), giữ email và số mới. Trả hồ sơ sau khi ghi, và loại nào đang do hồ sơ khác giữ (khi đó hồ sơ
/// mang dấu nghi trùng); bên gọi quyết có chấp nhận không.
pub(crate) async fn save_profile(
    transaction: &TenantTx,
    tenant: &TenantContext,
    before: &Customer,
    profile: &Profile,
    status: String,
    typed: SelfTyped,
    machine: SelfTyped,
) -> Result<(Customer, Vec<&'static str>), Error> {
    let (email, phone) = (profile.email.as_ref(), profile.phone.as_ref());
    let taken = contacts::hold(transaction, tenant, before.id, email, phone, typed).await?;
    let now = next_version(before.updated_at);
    let same = *profile == Profile::of(before);
    let seen =
        if same { before.profile_updated_at } else { next_version(before.profile_updated_at) };
    // Đang nghi trùng từ trước thì giữ mốc cũ: thông báo chỉ nói về hồ sơ MỚI nghi trùng.
    let duplicate = (!taken.is_empty()).then(|| before.duplicate_since.unwrap_or(now));
    // Còn tài khoản thì dấu nằm ở `customers_contact`. Dấu ở lại cả khi email vừa bị bỏ: AI agent bỏ rồi ghi lại đúng email đó không làm nó thành đã kiểm; người ghi thì mới gỡ dấu.
    let alone = before.user_id.is_none();
    let saved = transaction
        .update::<Customer>()
        .set(Customer::NAME, profile.name.clone())
        .set(Customer::EMAIL, profile.email.clone())
        .set(Customer::PHONE, profile.phone.clone())
        .set(Customer::BIRTH_DATE, profile.birth_date)
        .set(Customer::GENDER, profile.gender.clone())
        .set(Customer::LOCALE, profile.locale.clone())
        .set(Customer::STATUS, status)
        .set(Customer::SEARCH_TEXT, search_text(profile))
        .set(Customer::DUPLICATE_SINCE, duplicate)
        .set(Customer::EMAIL_UNCHECKED, alone && typed.email)
        .set(Customer::PHONE_UNCHECKED, alone && typed.phone)
        .set(Customer::EMAIL_BY_MACHINE, machine.email)
        .set(Customer::PHONE_BY_MACHINE, machine.phone)
        .set(Customer::UPDATED_AT, now)
        .set(Customer::PROFILE_UPDATED_AT, seen)
        .filter(Customer::ID.eq(before.id))
        .returning()
        .await?;
    let saved = saved.into_iter().next().ok_or_else(|| not_found(before.id))?;
    Ok((saved, taken))
}

/// Xoá các hồ sơ `ids` (dòng đã khoá) và mọi dòng con.
pub(crate) async fn delete_rows(transaction: &TenantTx, ids: &[Uuid]) -> Result<(), Error> {
    let ids = || ids.iter().copied();
    transaction.delete::<Note>().filter(Note::CUSTOMER_ID.is_in(ids())).exec().await?;
    transaction.delete::<Address>().filter(Address::CUSTOMER_ID.is_in(ids())).exec().await?;
    let labels = transaction.delete::<CustomerLabel>();
    labels.filter(CustomerLabel::CUSTOMER_ID.is_in(ids())).exec().await?;
    transaction.delete::<Merged>().filter(Merged::CUSTOMER_ID.is_in(ids())).exec().await?;
    transaction.delete::<Member>().filter(Member::CUSTOMER_ID.is_in(ids())).exec().await?;
    transaction.delete::<Bucket>().filter(Bucket::CUSTOMER_ID.is_in(ids())).exec().await?;
    transaction.delete::<Entry>().filter(Entry::CUSTOMER_ID.is_in(ids())).exec().await?;
    let orders = transaction.delete::<PointsOrder>();
    orders.filter(PointsOrder::CUSTOMER_ID.is_in(ids())).exec().await?;
    transaction.delete::<Fact>().filter(Fact::CUSTOMER_ID.is_in(ids())).exec().await?;
    let tiers = transaction.delete::<TierChange>();
    tiers.filter(TierChange::CUSTOMER_ID.is_in(ids())).exec().await?;
    for id in ids() {
        contacts::release(transaction, id).await?;
    }
    transaction.delete::<Customer>().filter(Customer::ID.is_in(ids())).exec().await?;
    Ok(())
}

/// Lời khai này của một người, không phải của AI agent hay hệ thống khác: máy chỉ chép lại lời người khác, nên về tuổi thì xét như lời tự khai, và nó không xác nhận được email là của ai.
pub(crate) fn by_person(principal: &Principal) -> bool {
    caller::is_person(principal)
}

/// Kèm nhãn và dấu "chưa kiểm" cho các khách, mỗi thứ một câu cho cả trang.
pub(crate) async fn views<D>(db: &D, customers: Vec<Customer>) -> Result<Vec<CustomerView>, Error>
where
    D: Handle,
    Tenant: AcceptedBy<D::Access>,
{
    let ids = customers.iter().map(|customer| customer.id);
    let links = db.find::<CustomerLabel>().filter(CustomerLabel::CUSTOMER_ID.is_in(ids));
    let mut labels: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for link in links.order_asc(CustomerLabel::LABEL_ID).all().await? {
        labels.entry(link.customer_id).or_default().push(link.label_id);
    }
    let unchecked = contacts::unchecked(db, &customers).await?;
    let shown = customers.into_iter().map(|customer| CustomerView {
        unchecked: unchecked.get(&customer.id).copied().unwrap_or(SelfTyped::YES),
        label_ids: labels.remove(&customer.id).unwrap_or_default(),
        customer,
    });
    Ok(shown.collect())
}

/// Khách `id` mà người gọi có `permission`; không thì 404.
pub(crate) async fn readable<D>(
    db: &D,
    principal: &Principal,
    permission: &ScopedPermission,
    id: Uuid,
) -> Result<Customer, Error>
where
    D: Handle + autoxide_kernel::db::Executor,
    Tenant: AcceptedBy<D::Access>,
{
    let found = db.find::<Customer>().filter(Customer::ID.eq(id)).one().await?;
    let customer = found.ok_or_else(|| not_found(id))?;
    scope::read(principal, db, permission, customer.org_id, || not_found(id)).await?;
    Ok(customer)
}

/// Khoá dòng khách, kiểm quyền ở nút của nó, rồi phiên bản.
pub(crate) async fn lock_for_write(
    transaction: &TenantTx,
    principal: &Principal,
    permission: &ScopedPermission,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<Customer, Error> {
    let found = transaction.find::<Customer>().filter(Customer::ID.eq(id)).for_update();
    let customer = found.one().await?.ok_or_else(|| not_found(id))?;
    let org = customer.org_id;
    scope::write(principal, transaction, permission, org, || not_found(id)).await?;
    if expected.is_some_and(|expected| expected != customer.updated_at) {
        return Err(version::changed());
    }
    Ok(customer)
}

pub(crate) fn checked_status(raw: &str) -> Result<String, Error> {
    if status::ALL.contains(&raw) {
        return Ok(raw.to_owned());
    }
    Err(Error::validation(vec![FieldError::new(
        "status",
        "choice",
        "must be `active` or `blocked`",
    )]))
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("customers.customer_not_found", "There is no customer `{id}`.")
        .with_param("id", id)
}
