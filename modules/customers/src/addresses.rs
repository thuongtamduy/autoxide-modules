//! Sổ địa chỉ của một khách. Tỉnh, xã do module `address` của core kiểm và cho tên; ở đây chỉ lưu mã và tên lúc ghi.
//!
//! Nhân viên và chính người mua dùng CHUNG các hàm ghi dưới đây (`add`, `change`, `remove`); khác nhau ở cách tìm ra dòng khách và kiểm quyền, xong
//! trước khi gọi. Mọi hàm ghi cần dòng khách đã khoá: số địa chỉ tối đa và "chỉ một địa chỉ mặc định" đúng cả khi hai lệnh tới cùng lúc.

use autoxide_address::api::AddressInput;
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::entity::{Address, Customer};
use crate::permissions::{CUSTOMERS_READ, CUSTOMERS_WRITE};
use crate::service::{CustomerService, lock_for_write, readable};
use crate::text::{self, NAME_MAX, finish, next_version};

/// Số địa chỉ tối đa của một khách.
pub(crate) const ADDRESSES_MAX: usize = 50;
const LINE_MAX: usize = 300;

/// Thứ gửi lên về một địa chỉ. Khi sửa: `None` là không đổi.
#[derive(Clone, Default)]
pub(crate) struct AddressChanges {
    pub recipient_name: Option<String>,
    /// Chữ trống: bỏ số.
    pub recipient_phone: Option<String>,
    pub country: Option<String>,
    pub province_code: Option<String>,
    pub commune_code: Option<String>,
    pub line: Option<String>,
    pub default_shipping: Option<bool>,
    pub default_billing: Option<bool>,
}

text::hides_personal_data!(AddressChanges);

/// Thay đổi đã kiểm.
pub(crate) struct Checked {
    recipient_name: Option<String>,
    recipient_phone: Option<Option<String>>,
    place: Option<autoxide_address::api::Address>,
    default_shipping: Option<bool>,
    default_billing: Option<bool>,
}

impl CustomerService {
    /// Kiểm `input`, TRƯỚC transaction ghi (module `address` đọc database của nó). `whole`: địa chỉ mới, phải đủ mọi thứ.
    pub(crate) async fn check_address(
        &self,
        input: AddressChanges,
        whole: bool,
    ) -> Result<Checked, Error> {
        let mut problems = Vec::new();
        let recipient_name = match input.recipient_name {
            Some(name) => Some(text::line("recipient_name", &name, 1, NAME_MAX, &mut problems)),
            None if whole => {
                problems.push(FieldError::new("recipient_name", "required", "is required"));
                None
            }
            None => None,
        };
        let recipient_phone =
            input.recipient_phone.map(|raw| text::phone("recipient_phone", &raw, &mut problems));
        // Nơi giao là một khối: đổi mã xã mà giữ số nhà cũ là một địa chỉ không có thật.
        let parts = [
            ("province_code", &input.province_code),
            ("commune_code", &input.commune_code),
            ("line", &input.line),
        ];
        let moved =
            whole || input.country.is_some() || parts.iter().any(|(_, part)| part.is_some());
        let mut place = None;
        if moved {
            for (field, _) in parts.iter().filter(|(_, part)| part.is_none()) {
                problems.push(FieldError::new(
                    *field,
                    "required",
                    "is required: send `province_code`, `commune_code` and `line` together",
                ));
            }
            if let (Some(province), Some(commune), Some(line)) =
                (input.province_code, input.commune_code, input.line)
            {
                let line = text::line("line", &line, 1, LINE_MAX, &mut problems);
                let country = input.country.unwrap_or_else(|| "VN".to_owned());
                let asked = AddressInput::new(country, province, commune, line);
                match self.units.validate(asked, "", None).await? {
                    Ok(found) => place = Some(found),
                    // Độ dài của `line` đã có lỗi của module này.
                    Err(more) => {
                        problems.extend(more.into_iter().filter(|one| one.field != "line"))
                    }
                }
            }
        }
        finish(problems)?;
        Ok(Checked {
            recipient_name,
            recipient_phone,
            place,
            default_shipping: input.default_shipping,
            default_billing: input.default_billing,
        })
    }

    pub(crate) async fn list_addresses(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        customer: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Address>, Error> {
        let read = tenant.db().read();
        readable(&read, principal, &CUSTOMERS_READ, customer).await?;
        let own = read.find::<Address>().filter(Address::CUSTOMER_ID.eq(customer));
        let found = own.page(Address::ID, page).await?;
        self.note_addresses(tenant, principal, &found.data).await?;
        Ok(found)
    }

    pub(crate) async fn get_address(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        customer: Uuid,
        id: Uuid,
    ) -> Result<Address, Error> {
        let read = tenant.db().read_latest();
        readable(&read, principal, &CUSTOMERS_READ, customer).await?;
        let own = read.find::<Address>().filter(Address::CUSTOMER_ID.eq(customer));
        let found = own.filter(Address::ID.eq(id)).one().await?.ok_or_else(|| not_found(id))?;
        self.note_addresses(tenant, principal, std::slice::from_ref(&found)).await?;
        Ok(found)
    }

    async fn note_addresses(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        rows: &[Address],
    ) -> Result<(), Error> {
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let fields = ["recipient_name", "recipient_phone", "line"];
        self.note_read(tenant, principal, "customers.address", &ids, &fields).await
    }

    pub(crate) async fn add_address(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        customer: Uuid,
        input: AddressChanges,
    ) -> Result<Address, Error> {
        let checked = self.check_address(input, true).await?;
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let customer =
                lock_for_write(&transaction, principal, &CUSTOMERS_WRITE, customer, None).await?;
            let made = add(&transaction, tenant, &customer, &checked).await?;
            self.record_addresses(&transaction, tenant, principal, &customer).await?;
            transaction.commit().await?;
            Ok(made)
        };
        tenant.db().write_with_retry(attempt).await
    }

    pub(crate) async fn update_address(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        customer: Uuid,
        id: Uuid,
        input: AddressChanges,
        expected: Option<Timestamp>,
    ) -> Result<Address, Error> {
        // Câu trả lời mang cả phần không sửa của địa chỉ, nên lệnh này cũng là một lần đọc: đòi quyền đọc và ghi nhật ký.
        principal.may_attempt(&CUSTOMERS_READ)?;
        self.get_address(tenant, principal, customer, id).await?;
        let checked = self.check_address(input, false).await?;
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let customer =
                lock_for_write(&transaction, principal, &CUSTOMERS_WRITE, customer, None).await?;
            let (changed, differs) =
                change(&transaction, &customer, id, &checked, expected).await?;
            if differs {
                self.record_addresses(&transaction, tenant, principal, &customer).await?;
            }
            transaction.commit().await?;
            Ok(changed)
        };
        tenant.db().write_with_retry(attempt).await
    }

    pub(crate) async fn delete_address(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        customer: Uuid,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let customer =
                lock_for_write(&transaction, principal, &CUSTOMERS_WRITE, customer, None).await?;
            remove(&transaction, &customer, id, expected).await?;
            self.record_addresses(&transaction, tenant, principal, &customer).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Event "sổ địa chỉ đổi". Phiên bản của hồ sơ không đổi: địa chỉ có phiên bản riêng, người đang sửa tên khách không bị báo 412.
    pub(crate) async fn record_addresses(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        customer: &Customer,
    ) -> Result<(), Error> {
        let fields = vec!["addresses".to_owned()];
        self.record_updated(transaction, tenant, Actor::from(principal), customer, fields).await
    }
}

/// Thêm địa chỉ cho `customer` (dòng đã khoá). Địa chỉ đầu tiên là mặc định cho cả giao hàng và hoá đơn, trừ khi nói khác.
pub(crate) async fn add(
    transaction: &TenantTx,
    tenant: &TenantContext,
    customer: &Customer,
    checked: &Checked,
) -> Result<Address, Error> {
    let own = Address::CUSTOMER_ID.eq(customer.id);
    let count = transaction.find::<Address>().filter(own).count().await?;
    if usize::try_from(count).unwrap_or(usize::MAX) >= ADDRESSES_MAX {
        return Err(Error::conflict(
            "customers.too_many_addresses",
            "A customer has at most {max} addresses; delete one first.",
        )
        .with_param("max", ADDRESSES_MAX));
    }
    let (Some(name), Some(place)) = (&checked.recipient_name, &checked.place) else {
        return Err(Error::internal("a new address was not checked as a whole"));
    };
    let first = count == 0;
    let now = Timestamp::now();
    let address = Address {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        customer_id: customer.id,
        recipient_name: name.clone(),
        recipient_phone: checked.recipient_phone.clone().flatten(),
        country: place.country.clone(),
        province_code: place.province_code.clone(),
        province_name: place.province_name.clone(),
        commune_code: place.commune_code.clone(),
        commune_name: place.commune_name.clone(),
        line: place.line.clone(),
        default_shipping: checked.default_shipping.unwrap_or(first),
        default_billing: checked.default_billing.unwrap_or(first),
        created_at: now,
        updated_at: now,
    };
    take_defaults(transaction, &address).await?;
    transaction.insert(address.clone()).exec().await?;
    Ok(address)
}

/// Sửa địa chỉ `id` của `customer` (dòng đã khoá). Trả thêm: có gì đổi không.
pub(crate) async fn change(
    transaction: &TenantTx,
    customer: &Customer,
    id: Uuid,
    checked: &Checked,
    expected: Option<Timestamp>,
) -> Result<(Address, bool), Error> {
    let before = locked(transaction, customer, id, expected).await?;
    let mut after = before.clone();
    if let Some(name) = &checked.recipient_name {
        after.recipient_name = name.clone();
    }
    if let Some(phone) = &checked.recipient_phone {
        after.recipient_phone = phone.clone();
    }
    if let Some(place) = &checked.place {
        after.country = place.country.clone();
        after.province_code = place.province_code.clone();
        after.province_name = place.province_name.clone();
        after.commune_code = place.commune_code.clone();
        after.commune_name = place.commune_name.clone();
        after.line = place.line.clone();
    }
    after.default_shipping = checked.default_shipping.unwrap_or(before.default_shipping);
    after.default_billing = checked.default_billing.unwrap_or(before.default_billing);
    if after == before {
        return Ok((before, false));
    }
    after.updated_at = next_version(before.updated_at);
    take_defaults(transaction, &after).await?;
    transaction
        .update::<Address>()
        .set(Address::RECIPIENT_NAME, after.recipient_name.clone())
        .set(Address::RECIPIENT_PHONE, after.recipient_phone.clone())
        .set(Address::COUNTRY, after.country.clone())
        .set(Address::PROVINCE_CODE, after.province_code.clone())
        .set(Address::PROVINCE_NAME, after.province_name.clone())
        .set(Address::COMMUNE_CODE, after.commune_code.clone())
        .set(Address::COMMUNE_NAME, after.commune_name.clone())
        .set(Address::LINE, after.line.clone())
        .set(Address::DEFAULT_SHIPPING, after.default_shipping)
        .set(Address::DEFAULT_BILLING, after.default_billing)
        .set(Address::UPDATED_AT, after.updated_at)
        .filter(Address::ID.eq(id))
        .exec()
        .await?;
    Ok((after, true))
}

/// Xoá địa chỉ `id` của `customer` (dòng đã khoá). Xoá địa chỉ mặc định thì khách không còn địa chỉ mặc định: không tự chọn thay họ nơi giao hàng.
pub(crate) async fn remove(
    transaction: &TenantTx,
    customer: &Customer,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<(), Error> {
    locked(transaction, customer, id, expected).await?;
    transaction.delete::<Address>().filter(Address::ID.eq(id)).exec().await?;
    Ok(())
}

async fn locked(
    transaction: &TenantTx,
    customer: &Customer,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<Address, Error> {
    let own = transaction.find::<Address>().filter(Address::CUSTOMER_ID.eq(customer.id));
    let found = own.filter(Address::ID.eq(id)).for_update().one().await?;
    let address = found.ok_or_else(|| not_found(id))?;
    if expected.is_some_and(|expected| expected != address.updated_at) {
        return Err(version::changed());
    }
    Ok(address)
}

/// `address` nhận cờ mặc định nào thì các địa chỉ khác của khách đó thôi mang cờ ấy (và đổi phiên bản, vì nội dung trả ra đã khác).
async fn take_defaults(transaction: &TenantTx, address: &Address) -> Result<(), Error> {
    let flags = [
        (address.default_shipping, Address::DEFAULT_SHIPPING),
        (address.default_billing, Address::DEFAULT_BILLING),
    ];
    for (_, flag) in flags.into_iter().filter(|(taken, _)| *taken) {
        let others = transaction
            .find::<Address>()
            .filter(Address::CUSTOMER_ID.eq(address.customer_id))
            .filter(flag.eq(true))
            .filter(Address::ID.ne(address.id))
            .all()
            .await?;
        for other in others {
            transaction
                .update::<Address>()
                .set(flag, false)
                .set(Address::UPDATED_AT, next_version(other.updated_at))
                .filter(Address::ID.eq(other.id))
                .exec()
                .await?;
        }
    }
    Ok(())
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("customers.address_not_found", "This customer has no address `{id}`.")
        .with_param("id", id)
}
