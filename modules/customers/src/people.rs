//! Dữ liệu cá nhân module giữ, cho module `privacy` và `auth` của core: xuất, xoá theo TÀI KHOẢN, và theo email / số điện thoại / ID hồ sơ của người
//! không có tài khoản. Chỉ dùng database của khách thuê nên chạy cả khi module bị tắt.
//!
//! Hai loại hồ sơ, hai cách xử lý khi có yêu cầu theo EMAIL hay SỐ ĐIỆN THOẠI:
//! - email, số do nhân viên ghi hay đã kiểm: hồ sơ LÀ người đó, xuất, xoá trọn, kể cả khi có tài khoản;
//! - email, số do chủ tài khoản tự gõ mà chưa ai kiểm (kể cả khi tài khoản đã gỡ): có thể là của người khác. Xuất chỉ nói hồ sơ nào đang ghi địa chỉ này; xoá chỉ gỡ đúng email hay
//!   số đó. Không vậy thì ai có email của một người (hay gõ nhầm) làm lộ hay xoá được sổ địa chỉ của họ. Phần còn lại xuất, xoá theo tài khoản.
//!
//! Địa chỉ giao hàng ghi số điện thoại này (người nhận quà) cũng là dữ liệu của người đó, dù nằm trong sổ của ai. Chữ của ghi chú nội bộ thì không dò
//! được: người xử lý yêu cầu tự tìm.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler, Outbox};
use autoxide_kernel::privacy::{PeoplePage, PersonalData, Subject, SubjectData, deleted_user};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::contacts::{self, SelfTyped};
use crate::entity::{Address, Customer, CustomerLabel, Group, Label, Merged, Note};
use crate::events::{CustomerDeleted, CustomerUpdated, customer_subject};
use crate::loyalty::people as loyalty;
use crate::merge::merged_into;
use crate::service::{delete_rows, save_profile};
use crate::text::Profile;

pub(crate) struct People {
    /// `None`: module đang tắt, không ai giao event của nó.
    pub outbox: Option<Outbox>,
    /// Khoá mở số giấy tờ của hội viên khi xuất; `None`: chương trình rút gọn không có khoá nào.
    pub secrets: Option<Arc<SecretKey>>,
}

#[autoxide_kernel::async_trait]
impl PersonalData for People {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let read = tenant.db().read_latest();
        let own = read.find::<Customer>().filter(Customer::USER_ID.eq(Some(user_id)));
        let profile = match own.one().await? {
            Some(customer) => self.whole(tenant, &customer, false).await?,
            None => Value::Null,
        };
        let wrote = read.find::<Note>().filter(Note::AUTHOR_ID.eq(Some(user_id))).count().await?;
        let adjusted = loyalty::written_by(tenant, user_id).await?;
        Ok(json!({ "profile": profile, "notes_written": wrote, "loyalty_changes_made": adjusted }))
    }

    /// Những tài khoản mà phần nhận `USER_DELETED` ở dưới còn thứ để xoá: chủ hồ sơ (gắn bằng phiên của chính họ, không ai gõ được), người viết ghi chú, và người từng sửa điểm, đặt hạng, soạn quy tắc. ID của hồ sơ thì không nêu: người không có tài khoản sẽ
    /// bị coi là tài khoản đã xoá.
    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        Ok(page.merge([
            page.read(read.find::<Customer>(), Customer::USER_ID).await?,
            page.read(read.find::<Note>(), Note::AUTHOR_ID).await?,
            loyalty::staff(tenant, page).await?,
        ]))
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for People {
    /// Tài khoản bị xoá: xoá trọn hồ sơ của họ, bỏ tên họ khỏi ghi chú họ từng viết.
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = deleted_user(event) else { return Ok(()) };
        let tenant = &event.tenant;
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let own = transaction.find::<Customer>().filter(Customer::USER_ID.eq(Some(user_id)));
            let own = own.for_update().all().await?;
            self.erase_whole(&transaction, tenant, &own).await?;
            transaction
                .update::<Note>()
                .set(Note::AUTHOR_ID, None)
                .set(Note::UPDATED_AT, Timestamp::now())
                .filter(Note::AUTHOR_ID.eq(Some(user_id)))
                .exec()
                .await?;
            loyalty::forget_staff(&transaction, user_id).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }
}

#[autoxide_kernel::async_trait]
impl SubjectData for People {
    async fn export(&self, tenant: &TenantContext, subject: &Subject) -> Result<Value, Error> {
        let read = tenant.db().read_latest();
        let Some(wanted) = matching(&read, subject).await? else { return Ok(Value::Null) };
        let found = read.find::<Customer>().filter(wanted).order_asc(Customer::ID).all().await?;
        let (mut profiles, mut named_in) = (Vec::new(), Vec::new());
        let unchecked = contacts::unchecked(&read, &found).await?;
        let whole = |customer: &Customer| whole_person(&unchecked, customer, subject);
        for customer in &found {
            if whole(customer) {
                profiles.push(self.whole(tenant, customer, true).await?);
            } else {
                named_in.push(json!({"customer_id": customer.id, "matched": field(subject)}));
            }
        }
        let mut received = Vec::new();
        if let Subject::Phone(phone) = subject {
            let sent = Address::RECIPIENT_PHONE.eq(Some(phone.clone()));
            let rows = read.find::<Address>().filter(sent).order_asc(Address::ID).all().await?;
            let own: BTreeSet<Uuid> = found
                .iter()
                .filter(|customer| whole(customer))
                .map(|customer| customer.id)
                .collect();
            let others = rows.iter().filter(|row| !own.contains(&row.customer_id));
            received.extend(others.map(address));
        }
        if profiles.is_empty() && named_in.is_empty() && received.is_empty() {
            return Ok(Value::Null);
        }
        Ok(json!({
            "profiles": profiles,
            // Hồ sơ mà chủ tài khoản (có khi đã gỡ) tự ghi email hay số này, và chưa ai kiểm: chưa chắc là của người đang hỏi.
            "named_in_accounts": named_in,
            // Địa chỉ nhận hàng mang số này trong sổ của khách khác.
            "recipient_of": received,
        }))
    }

    async fn erase(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let Some(wanted) = matching(&transaction, subject).await? else { return Ok(()) };
            let found = transaction.find::<Customer>().filter(wanted).for_update();
            let found = found.order_asc(Customer::ID).all().await?;
            let unchecked = contacts::unchecked(&transaction, &found).await?;
            let (own, named): (Vec<Customer>, Vec<Customer>) =
                found.into_iter().partition(|customer| whole_person(&unchecked, customer, subject));
            self.erase_whole(&transaction, tenant, &own).await?;
            for customer in &named {
                self.forget_contact(&transaction, tenant, customer, subject).await?;
            }
            if let Subject::Phone(phone) = subject {
                self.forget_recipient(&transaction, tenant, phone).await?;
            }
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await.inspect_err(|error| {
            // Chỉ mã lỗi: câu lỗi có thể nhắc lại địa chỉ.
            tracing::error!(code = error.code(), "a data subject is not erased yet");
        })
    }
}

impl People {
    async fn erase_whole(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        customers: &[Customer],
    ) -> Result<(), Error> {
        let ids: Vec<Uuid> = customers.iter().map(|customer| customer.id).collect();
        let mut merged = merged_into(transaction, &ids).await?;
        delete_rows(transaction, &ids).await?;
        for customer in customers {
            let event = CustomerDeleted {
                org_id: customer.org_id,
                customer_id: customer.id,
                erased: true,
                merged_ids: merged.remove(&customer.id).unwrap_or_default(),
            };
            self.tell(transaction, tenant, customer.id, &event).await?;
        }
        Ok(())
    }

    /// Gỡ đúng email hay số của `subject` khỏi hồ sơ mà nó chỉ là lời tự khai.
    async fn forget_contact(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        customer: &Customer,
        subject: &Subject,
    ) -> Result<(), Error> {
        let mut profile = Profile::of(customer);
        match subject {
            Subject::Email(_) => profile.email = None,
            Subject::Phone(_) => profile.phone = None,
            _ => return Ok(()),
        }
        let status = customer.status.clone();
        let (typed, machine) = (customer.typed(), customer.machine_typed(&profile, false));
        save_profile(transaction, tenant, customer, &profile, status, typed, machine).await?;
        self.tell_changed(transaction, tenant, customer, field(subject)).await
    }

    /// Xoá các địa chỉ nhận hàng mang số `phone` trong sổ của mọi khách.
    async fn forget_recipient(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        phone: &str,
    ) -> Result<(), Error> {
        let sent = || Address::RECIPIENT_PHONE.eq(Some(phone.to_owned()));
        let owners: Vec<(Uuid,)> = transaction
            .find::<Address>()
            .filter(sent())
            .select((Address::CUSTOMER_ID,))
            .all()
            .await?;
        let owners: BTreeSet<Uuid> = owners.into_iter().map(|(id,)| id).collect();
        // Khoá chủ sổ trước, như mọi lệnh ghi địa chỉ.
        let owners = transaction.find::<Customer>().filter(Customer::ID.is_in(owners)).for_update();
        let owners = owners.order_asc(Customer::ID).all().await?;
        transaction.delete::<Address>().filter(sent()).exec().await?;
        for owner in &owners {
            self.tell_changed(transaction, tenant, owner, "addresses").await?;
        }
        Ok(())
    }

    async fn tell_changed(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        customer: &Customer,
        field: &str,
    ) -> Result<(), Error> {
        let event = CustomerUpdated {
            org_id: customer.org_id,
            customer_id: customer.id,
            fields: vec![field.to_owned()],
        };
        self.tell(transaction, tenant, customer.id, &event).await
    }

    async fn tell<E: autoxide_kernel::event::Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        customer: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let Some(outbox) = &self.outbox else { return Ok(()) };
        outbox.record(transaction, tenant, Actor::system(), customer_subject(customer), event).await
    }
}

/// Hồ sơ này là chính người trong yêu cầu: được nêu bằng ID, hay email, số trong đó do nhân viên ghi hay đã kiểm, chứ không phải lời tự khai của chủ một tài khoản. Ai cũng gõ được email của người khác
/// vào hồ sơ của mình; gỡ tài khoản đi không làm email ấy thành của người gõ, nên người có email thật không được đọc hay xoá cả hồ sơ.
fn whole_person(
    unchecked: &HashMap<Uuid, SelfTyped>,
    customer: &Customer,
    subject: &Subject,
) -> bool {
    let typed = unchecked.get(&customer.id).copied().unwrap_or(SelfTyped::YES);
    match subject {
        Subject::Email(_) => !typed.email,
        Subject::Phone(_) => !typed.phone,
        _ => true,
    }
}

fn field(subject: &Subject) -> &'static str {
    match subject {
        Subject::Email(_) => "email",
        Subject::Phone(_) => "phone",
        _ => "id",
    }
}

/// Điều kiện "hồ sơ khớp người này"; `None`: loại người module không giữ. ID của hồ sơ đã gộp thì là hồ sơ đang còn.
async fn matching<D>(db: &D, subject: &Subject) -> Result<Option<Cond<Customer>>, Error>
where
    D: autoxide_kernel::db::Handle,
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<D::Access>,
{
    Ok(match subject {
        Subject::Email(email) => Some(Customer::EMAIL.eq(Some(email.clone()))),
        Subject::Phone(phone) => Some(Customer::PHONE.eq(Some(phone.clone()))),
        Subject::Contact(id) => {
            let merged = db.find::<Merged>().filter(Merged::ID.eq(*id)).one().await?;
            Some(Customer::ID.eq(merged.map_or(*id, |merged| merged.customer_id)))
        }
        _ => None,
    })
}

impl People {
    /// Mọi thứ giữ về một khách. `for_staff`: câu trả lời tới tay nhân viên xử lý yêu cầu trước, nên kèm phần nội bộ (trạng thái, nhóm,
    /// nhãn, chữ của ghi chú) để họ xét. Bản xuất theo tài khoản thì chính người mua tải ngay, nên chỉ nêu tên các phần đó (`left_out`), LÚC NÀO CŨNG đủ
    /// cả bốn: nêu theo việc có hay không thì đã là nói cho họ biết mình có bị ghi chú, bị chặn hay không.
    async fn whole(
        &self,
        tenant: &TenantContext,
        customer: &Customer,
        for_staff: bool,
    ) -> Result<Value, Error> {
        let read = tenant.db().read_latest();
        let own = Address::CUSTOMER_ID.eq(customer.id);
        let addresses = read.find::<Address>().filter(own).order_asc(Address::ID).all().await?;
        let mut data = json!({
            "id": customer.id,
            "name": customer.name,
            "email": customer.email,
            "phone": customer.phone,
            "birth_date": customer.birth_date.map(|date| date.format("%Y-%m-%d")),
            "gender": customer.gender,
            "locale": customer.locale,
            "source": customer.source,
            "source_note": customer.source_note,
            "created_at": customer.created_at,
            "updated_at": customer.updated_at,
            "addresses": addresses.iter().map(address).collect::<Vec<_>>(),
        });
        data["loyalty"] =
            loyalty::whole(tenant, customer.id, for_staff, self.secrets.as_deref()).await?;
        if !for_staff {
            data["updated_at"] = json!(customer.profile_updated_at);
            data["left_out"] = json!(["status", "group", "labels", "notes", "loyalty_notes"]);
            return Ok(data);
        }
        let group = match customer.group_id {
            Some(id) => read.find::<Group>().filter(Group::ID.eq(id)).one().await?,
            None => None,
        };
        let links =
            read.sub(CustomerLabel::LABEL_ID).filter(CustomerLabel::CUSTOMER_ID.eq(customer.id));
        let labels = read.find::<Label>().filter(Label::ID.in_sub(links)).order_asc(Label::ID);
        let labels: Vec<String> = labels.all().await?.into_iter().map(|label| label.name).collect();
        let notes =
            read.find::<Note>().filter(Note::CUSTOMER_ID.eq(customer.id)).order_asc(Note::ID);
        let notes = notes.all().await?;
        let written = |note: &Note| json!({"body": note.body, "created_at": note.created_at});
        data["status"] = json!(customer.status);
        data["group"] = json!(group.map(|group| group.name));
        data["labels"] = json!(labels);
        data["notes"] = notes.iter().map(written).collect();
        Ok(data)
    }
}

fn address(row: &Address) -> Value {
    json!({
        "id": row.id,
        "recipient_name": row.recipient_name,
        "recipient_phone": row.recipient_phone,
        "country": row.country,
        "province": row.province_name,
        "commune": row.commune_name,
        "line": row.line,
        "created_at": row.created_at,
    })
}
