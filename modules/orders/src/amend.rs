//! Đổi một đơn đã đặt: chốt thuế lúc giao, giảm thêm tiền, hạ phí giao, sửa người nhận và ghi chú nội bộ.
//!
//! Tổng tiền chỉ có thể GIẢM so với số người mua đã đồng ý (`Order::agreed_minor`, database cũng kiểm): bán cao hơn giá đã chốt là đơn phương đổi hợp đồng. Cần
//! thu thêm thì huỷ rồi đặt đơn khác.

use std::collections::HashMap;

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use modules_money::TaxMethod;
use uuid::Uuid;

use crate::entity::{Line, Order, OrderDiscount, Part, line_kind, status};
use crate::errors::{nothing_to_deliver, wrong_status};
use crate::history::Action;
use crate::lifecycle::{next, stop_waiting};
use crate::purchase::{Address, HandDiscount, hand_discount};
use crate::service::{OrderService, Right, Who, lock_order, save};
use crate::text::{self, NAME_MAX, NOTE_MAX};
use crate::totals::{self, Cut, Draft, DraftLine, PartTotal, Rules, Settled, Sums};
use crate::{balance, law, settings};

/// Thay đổi về tiền của một đơn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Lowering {
    /// Trừ thêm vào số còn lại của tiền hàng.
    pub discount: Option<HandDiscount>,
    /// Phí giao mới, đã gồm thuế; không cao hơn phí đang có.
    pub shipping_fee_minor: Option<i64>,
}

/// Thứ sửa được không động tới tiền. `None`: giữ nguyên; chữ rỗng: bỏ.
#[derive(Clone, Default)]
pub(crate) struct Correction {
    pub address: Option<NewAddress>,
    pub staff_note: Option<String>,
}

/// Người nhận mới, trọn khối: đổi mã xã mà giữ số nhà cũ là một địa chỉ không có thật.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct NewAddress {
    pub recipient_name: String,
    pub recipient_phone: Option<String>,
    pub province_code: String,
    pub commune_code: String,
    pub line: String,
}

text::hides_personal_data!(Correction);
text::hides_personal_data!(NewAddress);

async fn parts_of(transaction: &TenantTx, order: Uuid) -> Result<Vec<Part>, Error> {
    let find = transaction.find::<Part>().filter(Part::ORDER_ID.eq(order));
    find.order_asc(Part::POSITION).all().await
}

async fn lines_of(transaction: &TenantTx, order: Uuid) -> Result<Vec<Line>, Error> {
    let find = transaction.find::<Line>().filter(Line::ORDER_ID.eq(order));
    find.order_asc(Line::POSITION).all().await
}

fn sums(part: &Part) -> PartTotal {
    PartTotal {
        amount_minor: part.amount_minor,
        discount_minor: part.discount_minor,
        net_minor: part.net_minor,
        tax_minor: part.tax_minor,
        total_minor: part.total_minor,
        tax_rate: part.tax_rate.clone(),
    }
}

/// Ghi số của mọi phần, rồi cộng lên dòng và đơn. Chỗ duy nhất đổi tiền của một đơn đã đặt.
async fn write(transaction: &TenantTx, order: &mut Order, parts: &[Part]) -> Result<(), Error> {
    let currency = balance::currency(order)?;
    for part in parts {
        let update = transaction.update::<Part>();
        let update = update
            .set(Part::TAX_CATEGORY, part.tax_category.clone())
            .set(Part::TAX_RATE, part.tax_rate.clone())
            .set(Part::AMOUNT_MINOR, part.amount_minor)
            .set(Part::DISCOUNT_MINOR, part.discount_minor)
            .set(Part::NET_MINOR, part.net_minor)
            .set(Part::TAX_MINOR, part.tax_minor)
            .set(Part::TOTAL_MINOR, part.total_minor);
        update.filter(Part::ID.eq(part.id)).exec().await?;
    }
    for line in lines_of(transaction, order.id).await? {
        let own: Vec<PartTotal> =
            parts.iter().filter(|part| part.line_id == line.id).map(sums).collect();
        let sum = Sums::of(currency, &own)?;
        let update = transaction.update::<Line>();
        let update = update
            .set(Line::AMOUNT_MINOR, sum.amount_minor)
            .set(Line::DISCOUNT_MINOR, sum.discount_minor)
            .set(Line::NET_MINOR, sum.net_minor)
            .set(Line::TAX_MINOR, sum.tax_minor)
            .set(Line::TOTAL_MINOR, sum.total_minor);
        update.filter(Line::ID.eq(line.id)).exec().await?;
    }
    let (fee, goods): (Vec<&Part>, Vec<&Part>) =
        parts.iter().partition(|part| part.kind == line_kind::SHIPPING);
    let (fee, goods): (Vec<_>, Vec<_>) =
        (fee.into_iter().map(sums).collect(), goods.into_iter().map(sums).collect());
    let all = Sums::of(currency, goods.iter().chain(&fee))?;
    let goods = Sums::of(currency, &goods)?;
    order.goods_minor = goods.amount_minor;
    order.discount_minor = goods.discount_minor;
    order.shipping_minor = Sums::of(currency, &fee)?.total_minor;
    order.net_minor = all.net_minor;
    order.tax_minor = all.tax_minor;
    order.total_minor = all.total_minor;
    Ok(())
}

impl OrderService {
    /// Nhãn thuế hiện nay của những thứ chưa có nhãn lúc đặt.
    pub(crate) async fn missing_tax_labels(
        &self,
        tenant: &TenantContext,
        order: Uuid,
    ) -> Result<HashMap<Uuid, String>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Part>().filter(Part::ORDER_ID.eq(order));
        let parts = find.filter(Part::TAX_CATEGORY.is_null()).all().await?;
        let ids: Vec<Uuid> = parts.iter().filter_map(|part| part.variant_id).collect();
        let mut found = HashMap::new();
        for ids in ids.chunks(catalog::api::MAX_IDS) {
            for info in self.catalog.variants(tenant, ids, None).await? {
                found.extend(info.tax_category.map(|label| (info.id, label)));
            }
        }
        Ok(found)
    }

    /// Chốt thuế của `order` theo mức của ngày thuế phát sinh (`at`). Số người mua trả của từng phần không đổi; mức dự tính lúc đặt vẫn còn ở phần.
    pub(crate) async fn settle_tax(
        &self,
        transaction: &TenantTx,
        order: &mut Order,
        method: TaxMethod,
        at: Timestamp,
        labels: &HashMap<Uuid, String>,
    ) -> Result<(), Error> {
        let mut parts = parts_of(transaction, order.id).await?;
        for part in parts.iter_mut().filter(|part| part.tax_category.is_none()) {
            part.tax_category = part.variant_id.and_then(|id| labels.get(&id)).cloned();
        }
        let rules = Rules { day: law::today(at), method };
        let given: Vec<Settled> = parts
            .iter()
            .map(|part| Settled {
                total_minor: part.total_minor,
                tax_category: part.tax_category.clone(),
            })
            .collect();
        let taxed = totals::retax(balance::currency(order)?, &given, rules)?;
        for (part, (net, tax, rate)) in parts.iter_mut().zip(taxed) {
            (part.net_minor, part.tax_minor, part.tax_rate) = (net, tax, rate);
        }
        write(transaction, order, &parts).await?;
        order.taxed_on = rules.day;
        order.tax_final = true;
        order.tax_method = method.as_str().to_owned();
        Ok(())
    }

    /// Giảm tiền một đơn chưa giao.
    pub(crate) async fn lower(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        input: &Lowering,
        expected: Option<Timestamp>,
    ) -> Result<Order, Error> {
        if input.discount.is_none() && input.shipping_fee_minor.is_none() {
            let problem =
                FieldError::new("discount", "required", "or `shipping_fee_minor` is required");
            return Err(Error::validation(vec![problem]));
        }
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            unchanged(expected, &before)?;
            can_change(&before)?;
            let currency = balance::currency(&before)?;
            let mut parts = parts_of(&transaction, id).await?;
            let hand = input.discount.as_ref();
            let hand = hand.map(|hand| hand_discount(hand, currency)).transpose()?;
            let (fee, goods): (Vec<usize>, Vec<usize>) =
                (0..parts.len()).partition(|at| parts[*at].kind == line_kind::SHIPPING);
            let fee = fee.first().copied();
            if let Some(new) = input.shipping_fee_minor {
                let old = fee.map_or(0, |at| parts[at].total_minor);
                if new < 0 || new > old {
                    let problem = FieldError::new(
                        "shipping_fee_minor",
                        "range",
                        "must be between 0 and the present fee, {max}",
                    );
                    return Err(Error::validation(vec![problem.with_param("max", old)]));
                }
            }
            let draft = |part: &Part, amount: i64| Draft {
                amount_minor: amount,
                tax_category: part.tax_category.clone(),
            };
            // Tính trên số CÒN LẠI của từng phần: khoản giảm mới trừ sau mọi khoản cũ.
            let left = DraftLine {
                price_includes_tax: true,
                ceiling_minor: None,
                parts: goods.iter().map(|at| draft(&parts[*at], parts[*at].total_minor)).collect(),
            };
            let new_fee = fee.map(|at| {
                let amount = input.shipping_fee_minor.unwrap_or(parts[at].total_minor);
                draft(&parts[at], amount)
            });
            let cuts: Vec<Cut> = hand.iter().map(|(_, cut)| Cut::on_goods(cut.clone())).collect();
            let shop = settings::shop(&transaction, tenant, before.org_id).await?;
            let rules = Rules { day: law::today(Timestamp::now()), method: shop.tax_method };
            let answer = totals::total(currency, &[left], new_fee.as_ref(), &cuts, rules)?;
            let rows = answer.lines.into_iter().flatten();
            for (at, sum) in goods.into_iter().zip(rows) {
                let part = &mut parts[at];
                part.discount_minor =
                    totals::add(currency, [part.discount_minor, sum.discount_minor])?;
                (part.net_minor, part.tax_minor) = (sum.net_minor, sum.tax_minor);
                (part.total_minor, part.tax_rate) = (sum.total_minor, sum.tax_rate);
            }
            if let (Some(at), Some(sum)) = (fee, answer.shipping) {
                let part = &mut parts[at];
                // Phần khuyến mại đã trừ vào phí giao thì còn nguyên: phí mới là số người mua trả SAU nó.
                part.amount_minor = totals::add(currency, [sum.total_minor, part.discount_minor])?;
                (part.net_minor, part.tax_minor) = (sum.net_minor, sum.tax_minor);
                (part.total_minor, part.tax_rate) = (sum.total_minor, sum.tax_rate);
            }
            let mut after = next(&before);
            write(&transaction, &mut after, &parts).await?;
            after.taxed_on = rules.day;
            after.tax_method = rules.method.as_str().to_owned();
            balance::refresh(&mut after)?;
            // Giảm hết phần còn nợ cũng là trả đủ.
            stop_waiting(&mut after)?;
            save(&transaction, &after).await?;
            if let (Some((label, _)), Some(taken)) = (hand, answer.discounts.first()) {
                let find = transaction.find::<OrderDiscount>();
                let count = find.filter(OrderDiscount::ORDER_ID.eq(id)).count().await?;
                let row = OrderDiscount {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    order_id: id,
                    position: i32::try_from(count).map_err(Error::internal)?,
                    source: "manual".to_owned(),
                    code: None,
                    label,
                    amount_minor: *taken,
                    on_shipping: false,
                    reference: None,
                    base_minor: None,
                    explanation: None,
                    points: None,
                    lines: None,
                };
                transaction.insert(row).exec().await?;
            }
            let action = Action::Edited;
            self.moved(&transaction, tenant, who, action, Some(&before), &after, None).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let order = tenant.db().write_with_retry(work).await?;
        self.settle_later(tenant, who, order).await
    }

    pub(crate) async fn correct(
        &self,
        tenant: &TenantContext,
        who: &Who,
        right: Right<'_>,
        id: Uuid,
        input: Correction,
        expected: Option<Timestamp>,
    ) -> Result<Order, Error> {
        let mut problems = Vec::new();
        let staff_note = input.staff_note.as_ref();
        let staff_note =
            staff_note.map(|raw| text::note("staff_note", Some(raw), NOTE_MAX, &mut problems));
        let address = match &input.address {
            Some(new) => self.new_address(new, &mut problems).await?,
            None => None,
        };
        text::finish(problems)?;
        let (staff_note, address) = (&staff_note, &address);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, id).await?;
            right.check(&transaction, &before).await?;
            unchanged(expected, &before)?;
            let mut after = next(&before);
            if let Some(note) = staff_note {
                after.staff_note.clone_from(note);
            }
            if let Some(to) = address {
                can_change(&before)?;
                if before.address_line.is_none() {
                    return Err(nothing_to_deliver());
                }
                if !before.pickup && to.phone.is_none() {
                    return Err(Error::validation(vec![FieldError::new(
                        "address.recipient_phone",
                        "required",
                        "is required for delivery: the carrier calls it",
                    )]));
                }
                // Phí giao đã tính cho tỉnh cũ: sang tỉnh khác thì đặt đơn mới. Địa chỉ người mua khai khi tự đến nhận thì không có phí nào.
                if !before.pickup
                    && before.province_code.as_deref() != Some(to.province_code.as_str())
                {
                    return Err(Error::conflict(
                        "orders.other_province",
                        "The delivery fee was worked out for another province: cancel this order and place a new one.",
                    ));
                }
                after.recipient_name = Some(to.name.clone());
                after.recipient_phone.clone_from(&to.phone);
                after.province_code = Some(to.province_code.clone());
                after.province_name = Some(to.province_name.clone());
                after.commune_code = Some(to.commune_code.clone());
                after.commune_name = Some(to.commune_name.clone());
                after.address_line = Some(to.line.clone());
                // Màn hình gửi lại cả form: y như cũ thì không phải là sửa.
                let place = |order: &Order| {
                    let who = (order.recipient_name.clone(), order.recipient_phone.clone());
                    (who, order.commune_code.clone(), order.address_line.clone())
                };
                if place(&after) != place(&before) {
                    after.address_changed_at = Some(after.updated_at);
                }
            }
            save(&transaction, &after).await?;
            let action = Action::Edited;
            self.moved(&transaction, tenant, who, action, Some(&before), &after, None).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    async fn new_address(
        &self,
        new: &NewAddress,
        problems: &mut Vec<FieldError>,
    ) -> Result<Option<Address>, Error> {
        let name = text::line("address.recipient_name", &new.recipient_name, 1, NAME_MAX, problems);
        let phone =
            text::phone("address.recipient_phone", new.recipient_phone.as_deref(), problems);
        let line = text::line("address.line", &new.line, 1, 300, problems);
        let input = autoxide_address::api::AddressInput::new(
            "VN",
            new.province_code.clone(),
            new.commune_code.clone(),
            line,
        );
        self.checked_place(input, name, phone, problems).await
    }
}

/// Phiên bản bên gọi đã đọc phải còn là bản hiện tại; `None` (`*`): bản nào cũng được.
fn unchanged(expected: Option<Timestamp>, order: &Order) -> Result<(), Error> {
    if expected.is_some_and(|expected| expected != order.updated_at) {
        return Err(version::changed());
    }
    Ok(())
}

/// Hàng chưa rời kho thì còn sửa được.
fn can_change(order: &Order) -> Result<(), Error> {
    let open = [status::PENDING, status::CONFIRMED, status::PREPARING];
    if !open.contains(&order.status.as_str()) {
        return Err(wrong_status(order));
    }
    if order.stock == crate::entity::stock::TO_COMMIT {
        return Err(crate::errors::being_shipped());
    }
    Ok(())
}
