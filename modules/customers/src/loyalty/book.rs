//! Sổ điểm: CHỖ DUY NHẤT đổi số điểm của một khách. Ba thứ ghi cùng một transaction:
//!
//! - **Sổ cái** (`customers_points_entry`): cho người đọc, chỉ ghi thêm, cộng lại là số dư.
//! - **Các việc đã xảy ra** (`customers_points_fact`, và điểm tích ở `customers_points_order`): cho máy, để tính lại từ đầu.
//! - **Túi điểm** (`customers_points_bucket`, `customers_member.points`): kết quả, đọc nhanh.
//!
//! **Bên gọi khoá dòng khách trước** (thứ tự khoá của module): hai đơn tranh cùng số điểm vì vậy xếp hàng, và mọi con số đọc sau khi đã khoá.
//!
//! **Việc mới** (đặt đơn, tích lần đầu, nhân viên sửa, rời) làm thẳng trên túi. **Việc cũ đổi** (trả hàng, huỷ, đảo tiền, gộp hồ sơ) thì [`Book::close`] tính lại cả túi từ các việc rồi ghi phần chênh:
//! số dư chỉ tuỳ vào dữ kiện, không tuỳ các lần ĐỔI đó tới theo thứ tự nào (`purse.rs`). Điểm vào sổ lúc nào thì mang lúc đó.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Duration, Timestamp};
use uuid::Uuid;

use super::entity::{Bucket, Entry, Fact, Member, PointsOrder, fact, kind, never};
use super::plan::{POINTS_MAX, Redeemed};
use super::purse::{Event, Held, Lost, Purse, Slot, What, replay};
use crate::text::next_version;

/// Điểm trả lại khi đơn huỷ thì dùng được thêm nhiều nhất chừng này ngày tính từ lúc về, dù hạn cũ đã qua ([`Book::give_back`]).
pub(crate) const GRACE_DAYS: i64 = 30;
/// Cùng những điểm đó được dời hạn nhiều nhất chừng này lần.
const PUT_OFF_MAX: usize = 3;

/// Điều ghi cùng một dòng sổ.
#[derive(Debug, Clone, Default)]
pub(crate) struct Note {
    pub order_id: Option<Uuid>,
    pub reason: Option<String>,
    pub note: Option<String>,
    pub request_key: Option<String>,
}

impl Note {
    pub(crate) fn order(id: Uuid) -> Self {
        Note { order_id: Some(id), ..Note::default() }
    }
}

pub(crate) struct Book<'a> {
    transaction: &'a TenantTx,
    tenant: &'a TenantContext,
    by: (Option<Uuid>, String),
    today: Date,
    pub member: Member,
    pub purse: Purse,
    before: Vec<Held>,
    entries: Vec<Entry>,
    facts: Vec<Fact>,
    /// Một việc cũ đã đổi: tính lại từ đầu khi đóng.
    again: bool,
}

/// Người làm, để ghi vào dòng sổ.
pub(crate) fn doer(actor: &Actor) -> (Option<Uuid>, String) {
    (actor.user_id, modules_common::caller::kind_of(actor).as_str().to_owned())
}

pub(crate) fn held(bucket: Bucket) -> Held {
    let Bucket { era, value_minor, currency, expires_on, points, credit_minor, .. } = bucket;
    Held { slot: Slot { era, value_minor, currency, expires_on }, points, credit_minor }
}

fn slot_of(fact: &Fact) -> Slot {
    Slot {
        era: fact.era,
        value_minor: fact.value_minor,
        currency: fact.currency.clone(),
        expires_on: fact.expires_on,
    }
}

impl<'a> Book<'a> {
    /// Mở sổ của khách `customer`, dòng khách đã khoá; điểm quá hạn mất ngay ở đây, không chờ lượt đầu ngày. `None`: chưa từng tham gia.
    pub(crate) async fn open(
        transaction: &'a TenantTx,
        tenant: &'a TenantContext,
        actor: &Actor,
        customer: Uuid,
        today: Date,
    ) -> Result<Option<Book<'a>>, Error> {
        let find = transaction.find::<Member>().filter(Member::CUSTOMER_ID.eq(customer));
        let Some(member) = find.for_update().one().await? else { return Ok(None) };
        // Mỗi khách vài chục ngăn: mỗi tháng nhận điểm một ngăn.
        let find = transaction.find::<Bucket>().filter(Bucket::CUSTOMER_ID.eq(customer));
        let before: Vec<Held> = find.all().await?.into_iter().map(held).collect();
        let gone = |era: &Uuid| member.left_at.is_some() || *era != member.era;
        let closed = before.iter().map(|one| one.slot.era).filter(gone).collect();
        let purse = Purse { held: before.clone(), closed, lost: Lost::default() };
        let mut book = Book {
            transaction,
            tenant,
            by: doer(actor),
            today,
            member,
            purse,
            before,
            entries: Vec::new(),
            facts: Vec::new(),
            again: false,
        };
        book.purse.expire(today);
        book.write_lost(Lost::default());
        Ok(Some(book))
    }

    /// Lúc của việc đang ghi: luôn sau việc trước.
    fn tick(&mut self) -> Timestamp {
        let at = Timestamp::now().max(self.member.facts_at + Duration::from_micros(1));
        self.member.facts_at = at;
        at
    }

    fn fact(&mut self, kind: &str, slot: &Slot, points: i64, order_id: Option<Uuid>) -> Fact {
        Fact {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(self.tenant.id()),
            customer_id: self.member.customer_id,
            line: self.member.customer_id,
            kind: kind.to_owned(),
            happened_at: self.tick(),
            on_day: self.today,
            order_id,
            parent: None,
            to_line: None,
            era: slot.era,
            value_minor: slot.value_minor,
            currency: slot.currency.clone(),
            expires_on: slot.expires_on,
            points,
            returned: 0,
        }
    }

    /// Việc không chạm ngăn nào: rời, gộp.
    fn mark(&mut self, kind: &str) -> Fact {
        let slot = Slot {
            era: self.member.era,
            value_minor: 0,
            currency: String::new(),
            expires_on: never(),
        };
        self.fact(kind, &slot, 0, None)
    }

    fn write(&mut self, kind: &str, points: i64, expires_on: Option<Date>, about: &Note) {
        if points == 0 {
            return;
        }
        self.entries.push(Entry {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(self.tenant.id()),
            customer_id: self.member.customer_id,
            kind: kind.to_owned(),
            points,
            order_id: about.order_id,
            expires_on: expires_on.filter(|day| *day != never()),
            reason: about.reason.clone(),
            note: about.note.clone(),
            request_key: about.request_key.clone(),
            created_by: self.by.0,
            created_by_kind: self.by.1.clone(),
            created_at: Timestamp::now(),
        });
    }

    /// Ghi phần điểm mất, đổi ra mà sổ cái chưa có; `known`: phần đã có.
    fn write_lost(&mut self, known: Lost) {
        let lost = std::mem::take(&mut self.purse.lost);
        let nobody = Note::default();
        self.write(kind::CONVERT, lost.converted - known.converted, None, &nobody);
        self.write(kind::EXPIRE, lost.expired - known.expired, None, &nobody);
        self.write(kind::FORFEIT, lost.forfeited - known.forfeited, None, &nobody);
    }

    /// Lần tham gia `era` còn đang chạy.
    pub(crate) fn lives(&self, era: Uuid) -> bool {
        self.member.left_at.is_none() && self.member.era == era
    }

    /// Nhân viên, hay số dư mang sang, cộng `points` điểm vào ngăn `slot`.
    pub(crate) fn give(&mut self, kind: &str, slot: &Slot, points: i64, about: &Note) {
        let points = points.clamp(0, POINTS_MAX);
        let fact = self.fact(fact::GIVE, slot, points, None);
        self.facts.push(fact);
        self.purse.add(slot, points);
        self.write(kind, points, Some(slot.expires_on), about);
    }

    /// Lấy điểm theo `plan` (tính trên chính [`Self::purse`]): cho đơn `about.order_id`, hay nhân viên bớt.
    pub(crate) fn take(&mut self, kind: &str, plan: &Redeemed, about: &Note) {
        let taken: Vec<(Slot, i64)> = plan
            .taken
            .iter()
            .map(|(at, points)| (self.purse.held[*at].slot.clone(), *points))
            .collect();
        for (slot, points) in taken {
            let fact = match about.order_id {
                Some(order) => self.fact(fact::SPEND, &slot, points, Some(order)),
                None => self.fact(fact::GIVE, &slot, -points, None),
            };
            self.facts.push(fact);
            self.purse.add(&slot, -points);
        }
        self.write(kind, -plan.points, None, about);
    }

    /// Đơn được điểm lần đầu. Trả lúc ghi, để đơn nhớ.
    pub(crate) fn earn(&mut self, slot: &Slot, points: i64, about: &Note) -> Timestamp {
        self.purse.add(slot, points);
        self.write(kind::EARN, points, Some(slot.expires_on), about);
        self.tick()
    }

    /// Đơn đã được điểm (hết hạn `expires_on`) mà nay đổi `change`. Bên gọi ghi số mới vào dòng của đơn trước khi đóng sổ.
    pub(crate) fn earn_again(&mut self, change: i64, expires_on: Option<Date>, about: &Note) {
        if change < 0 {
            self.write(kind::REVERSE, change, None, about);
        } else {
            self.write(kind::EARN, change, expires_on, about);
        }
        self.again |= change != 0;
    }

    /// Trả điểm đơn đã dùng, để tổng TIỀN mà mọi điểm đã trả bớt được lên tới `minor`; ngăn hết hạn muộn nhất trước. Theo tiền chứ không theo số điểm, vì một đơn có thể dùng điểm của hai giá trị.
    /// Phần không đủ một điểm chờ lần trả sau: trả hết đơn thì về đủ. `spends` được sửa theo.
    ///
    /// Điểm về như thể chưa từng được dùng. Thời gian bị đơn giữ không tính vào hạn: hạn cũ đã qua, hay sắp qua, thì còn đúng số ngày nó còn lúc đặt, nhiều nhất [`GRACE_DAYS`]. Cùng những điểm đó chỉ
    /// được dời hạn [`PUT_OFF_MAX`] lần: không có mức này thì đặt hôm nay, mai huỷ rồi đặt lại, điểm sắp hết hạn sống mãi.
    pub(crate) async fn give_back(
        &mut self,
        spends: &mut [Fact],
        minor: i64,
        about: &Note,
    ) -> Result<(), Error> {
        // Không tràn: tổng của cả đơn là `spent_minor`.
        let mut left = minor - spends.iter().map(|one| one.returned * one.value_minor).sum::<i64>();
        // Mỗi ngày hết hạn một dòng sổ, để người mua thấy phần nào phải dùng sớm.
        let mut lines: BTreeMap<Date, i64> = BTreeMap::new();
        spends.sort_by_key(|one| std::cmp::Reverse((one.expires_on, one.value_minor)));
        let mut moves: Option<Vec<(Slot, Date)>> = None;
        for one in spends {
            let back = (left / one.value_minor.max(1)).min(one.points - one.returned);
            if back <= 0 {
                continue;
            }
            left -= back * one.value_minor;
            one.returned += back;
            let update = self.transaction.update::<Fact>().set(Fact::RETURNED, one.returned);
            update.filter(Fact::ID.eq(one.id)).exec().await?;
            let had = one.expires_on.days_since(one.on_day).clamp(0, GRACE_DAYS);
            let held_until = self.today.checked_add_days(had).unwrap_or(one.expires_on);
            let mut expires_on = one.expires_on.max(held_until);
            if expires_on > one.expires_on {
                if moves.is_none() {
                    moves = Some(self.put_off().await?);
                }
                if times_put_off(&slot_of(one), moves.as_deref().unwrap_or_default(), PUT_OFF_MAX)
                    >= PUT_OFF_MAX
                {
                    expires_on = one.expires_on;
                }
            }
            *lines.entry(expires_on).or_default() += back;
            let slot = Slot { expires_on, ..slot_of(one) };
            let mut fact = self.fact(fact::BACK, &slot, back, one.order_id);
            fact.parent = Some(one.id);
            fact.line = one.line;
            self.facts.push(fact);
        }
        self.again |= !lines.is_empty();
        for (expires_on, points) in lines {
            self.write(kind::REFUND, points, Some(expires_on), about);
        }
        Ok(())
    }

    /// Mọi lần điểm của khách này được dời hạn: (ngăn sau khi dời, hạn trước khi dời).
    async fn put_off(&self) -> Result<Vec<(Slot, Date)>, Error> {
        let find = self.transaction.find::<Fact>();
        let find = find.filter(Fact::CUSTOMER_ID.eq(self.member.customer_id));
        let kinds = [fact::SPEND.to_owned(), fact::BACK.to_owned()];
        let facts = find.filter(Fact::KIND.is_in(kinds)).all().await?;
        let (backs, spends): (Vec<Fact>, Vec<Fact>) =
            facts.into_iter().partition(|one| one.kind == fact::BACK);
        let had: HashMap<Uuid, Date> = spends.iter().map(|one| (one.id, one.expires_on)).collect();
        let moved = |back: &Fact| {
            let before = *had.get(&back.parent?)?;
            (before < back.expires_on).then(|| (slot_of(back), before))
        };
        Ok(backs.iter().filter_map(moved).collect())
    }

    /// Đơn thành thật mà điểm của nó đã trả: lấy lại, dù số dư thành âm.
    pub(crate) async fn spend_again(
        &mut self,
        spends: &mut [Fact],
        about: &Note,
    ) -> Result<(), Error> {
        let mut total = 0;
        for one in spends.iter_mut().filter(|one| one.returned > 0) {
            total += std::mem::take(&mut one.returned);
            let update = self.transaction.update::<Fact>().set(Fact::RETURNED, 0);
            update.filter(Fact::ID.eq(one.id)).exec().await?;
            let delete = self.transaction.delete::<Fact>();
            delete.filter(Fact::PARENT.eq(Some(one.id))).exec().await?;
        }
        self.write(kind::SPEND, -total, None, about);
        self.again |= total > 0;
        Ok(())
    }

    /// Khách rời chương trình: bỏ mọi điểm đang có. Nợ thì ở lại.
    pub(crate) fn leave(&mut self) {
        let fact = self.mark(fact::CLOSE);
        self.facts.push(fact);
        self.purse.close(self.member.era);
    }

    /// Hồ sơ `source` vừa gộp vào khách này ([`join`] đã chuyển mọi dòng của nó sang).
    pub(crate) fn joined(&mut self, source: Uuid) {
        let fact = self.mark(fact::JOIN);
        self.facts.push(Fact { line: source, to_line: Some(self.member.customer_id), ..fact });
        self.again = true;
    }

    /// Dòng sổ `kind` vừa viết trong lần mở này.
    pub(crate) fn written(&self, kind: &str) -> Option<Entry> {
        self.entries.iter().rev().find(|entry| entry.kind == kind).cloned()
    }

    /// Phần điểm mất, đổi ra mà sổ cái đã có, kể cả dòng vừa viết.
    async fn known_lost(&self) -> Result<Lost, Error> {
        let find = self.transaction.find::<Entry>();
        let find = find.filter(Entry::CUSTOMER_ID.eq(self.member.customer_id));
        let find = find.select((Entry::KIND, sum::<Entry>(Entry::POINTS))).group_by(Entry::KIND);
        let written = self.entries.iter().map(|entry| (entry.kind.clone(), entry.points));
        let mut known = Lost::default();
        for (kind, points) in find.all().await?.into_iter().chain(written) {
            match kind.as_str() {
                kind::EXPIRE => known.expired += points,
                kind::FORFEIT => known.forfeited += points,
                kind::CONVERT => known.converted += points,
                _ => {}
            }
        }
        Ok(known)
    }

    /// Ghi mọi thay đổi. Trả số điểm số dư đã đổi so với lúc mở, và hội viên sau khi ghi.
    pub(crate) async fn close(mut self) -> Result<(i64, Member), Error> {
        let customer = self.member.customer_id;
        if !self.facts.is_empty() {
            self.transaction.insert_many(std::mem::take(&mut self.facts)).exec().await?;
        }
        if self.again {
            let events = events_of(self.transaction, customer).await?;
            self.purse = replay(events, self.today);
            let known = self.known_lost().await?;
            self.write_lost(known);
        } else {
            self.write_lost(Lost::default());
        }
        let balance = self.purse.balance();
        let after = std::mem::take(&mut self.purse).sorted();
        let before = Purse { held: std::mem::take(&mut self.before), ..Purse::default() }.sorted();
        if after != before {
            let delete = self.transaction.delete::<Bucket>();
            delete.filter(Bucket::CUSTOMER_ID.eq(customer)).exec().await?;
            let rows: Vec<Bucket> = after.into_iter().map(|one| self.bucket(one)).collect();
            if !rows.is_empty() {
                self.transaction.insert_many(rows).exec().await?;
            }
        }
        if !self.entries.is_empty() {
            self.transaction.insert_many(std::mem::take(&mut self.entries)).exec().await?;
        }
        let change = balance - self.member.points;
        if change != 0 {
            self.member.points = balance;
            self.member.updated_at = next_version(self.member.updated_at);
        }
        let update = self.transaction.update::<Member>();
        let update = update
            .set(Member::POINTS, balance)
            .set(Member::FACTS_AT, self.member.facts_at)
            .set(Member::UPDATED_AT, self.member.updated_at);
        update.filter(Member::CUSTOMER_ID.eq(customer)).exec().await?;
        Ok((change, self.member))
    }

    fn bucket(&self, held: Held) -> Bucket {
        let Held { slot, points, credit_minor } = held;
        Bucket {
            tenant_id: TenantKey::new(self.tenant.id()),
            customer_id: self.member.customer_id,
            era: slot.era,
            value_minor: slot.value_minor,
            currency: slot.currency,
            expires_on: slot.expires_on,
            points,
            credit_minor,
        }
    }
}

/// Điểm trong ngăn `slot` đã được dời hạn mấy lần, theo `moves` ([`Book::put_off`]); đếm tới `enough` thì thôi. Hai phần điểm lẫn vào một ngăn thì tính theo phần đã dời nhiều hơn: phần kia chỉ không
/// được dời thêm, hạn đang có không ngắn đi.
fn times_put_off(slot: &Slot, moves: &[(Slot, Date)], enough: usize) -> usize {
    if enough == 0 {
        return 0;
    }
    // Mỗi bước lùi về một hạn sớm hơn hẳn, và nhiều nhất `enough` bước.
    let into = moves.iter().filter(|(after, _)| after == slot);
    let before: BTreeSet<Date> = into.map(|(_, before)| *before).collect();
    let earlier = |expires_on| Slot { expires_on, ..slot.clone() };
    let times = before.into_iter().map(|day| 1 + times_put_off(&earlier(day), moves, enough - 1));
    times.max().unwrap_or(0)
}

/// Mọi việc đã xảy ra với điểm của khách `customer`, với con số của lúc này.
pub(crate) async fn events_of(transaction: &TenantTx, customer: Uuid) -> Result<Vec<Event>, Error> {
    let find = transaction.find::<PointsOrder>().filter(PointsOrder::CUSTOMER_ID.eq(customer));
    let orders = find.filter(PointsOrder::EARNED_AT.is_not_null()).all().await?;
    let find = transaction.find::<Fact>().filter(Fact::CUSTOMER_ID.eq(customer));
    let (backs, facts): (Vec<Fact>, Vec<Fact>) =
        find.all().await?.into_iter().partition(|one| one.kind == fact::BACK);
    let mut events = Vec::with_capacity(orders.len() + facts.len());
    for row in orders {
        let (Some(at), Some(day)) = (row.earned_at, row.earned_on) else { continue };
        let Some(expires_on) = row.expires_on else { continue };
        let slot = Slot {
            era: row.era,
            value_minor: row.point_value_minor,
            currency: row.currency,
            expires_on,
        };
        let what = What::Move(vec![(slot, row.earned)]);
        events.push(Event { at, day, line: row.line, what });
    }
    for one in facts {
        let what = match one.kind.as_str() {
            fact::CLOSE => What::Close(one.era),
            fact::JOIN => match one.to_line {
                Some(into) => What::Join(into),
                None => return Err(Error::internal("a merge of customers names no customer")),
            },
            fact::GIVE => What::Move(vec![(slot_of(&one), one.points)]),
            _ => {
                // Điểm đã về thì như chưa từng dùng, chỉ khác hạn.
                let back = backs.iter().filter(|back| back.parent == Some(one.id));
                let back = back.map(|back| (slot_of(back), back.points));
                What::Move(std::iter::once((slot_of(&one), -one.points)).chain(back).collect())
            }
        };
        events.push(Event { at: one.happened_at, day: one.on_day, line: one.line, what });
    }
    Ok(events)
}

/// Đầu khoá của dòng sổ do một file nhập ghi.
pub(crate) const IMPORTED: &str = "import:";

/// Khoá của dòng sổ mà file `key` từng ghi cho hồ sơ `from`, sau khi hồ sơ đó gộp vào người khác. Gộp tiếp thì giữ nguyên.
pub(crate) fn carried(from: Uuid, key: &str) -> String {
    format!("from:{}:{key}", from.simple())
}

/// Chuyển mọi dòng sổ, việc và đơn của `source` sang `target`, hai dòng khách đã khoá; lần tham gia `eras.0` nay là lần `eras.1`. Sau đó mở sổ của `target` và gọi [`Book::joined`].
pub(crate) async fn join(
    transaction: &TenantTx,
    source: Uuid,
    target: Uuid,
    eras: (Uuid, Uuid),
) -> Result<(), Error> {
    // Túi thì tính lại ở `Book::joined`.
    transaction.delete::<Bucket>().filter(Bucket::CUSTOMER_ID.eq(source)).exec().await?;
    let update = transaction.update::<Fact>().set(Fact::ERA, eras.1);
    let update = update.filter(Fact::CUSTOMER_ID.eq(source)).filter(Fact::ERA.eq(eras.0));
    update.exec().await?;
    let update = transaction.update::<Fact>().set(Fact::CUSTOMER_ID, target);
    update.filter(Fact::CUSTOMER_ID.eq(source)).exec().await?;
    let update = transaction.update::<PointsOrder>().set(PointsOrder::ERA, eras.1);
    let update = update.filter(PointsOrder::CUSTOMER_ID.eq(source));
    update.filter(PointsOrder::ERA.eq(eras.0)).exec().await?;
    let update = transaction.update::<PointsOrder>().set(PointsOrder::CUSTOMER_ID, target);
    update.filter(PointsOrder::CUSTOMER_ID.eq(source)).exec().await?;
    // Dòng của một file nhập mang theo tên hồ sơ cũ: nó không nói hồ sơ này đã nhận dòng CỦA MÌNH trong file đó hay chưa (`balances.rs`).
    let find = transaction.find::<Entry>().filter(Entry::CUSTOMER_ID.eq(source));
    let find = find
        .filter(Entry::KIND.eq(kind::IMPORT.to_owned()))
        .filter(Entry::REQUEST_KEY.is_not_null());
    for (id, key) in find.select((Entry::ID, Entry::REQUEST_KEY)).all().await? {
        let Some(key) = key.filter(|key| key.starts_with(IMPORTED)) else { continue };
        let update = transaction.update::<Entry>().filter(Entry::ID.eq(id));
        update.set(Entry::REQUEST_KEY, Some(carried(source, &key))).exec().await?;
    }
    // Khoá của lệnh điều chỉnh đi theo, để gửi lại vẫn không cộng hai lần. Khoá mà hai bên cùng có thì của đích ở lại.
    let keys = async |of: Uuid| {
        let find = transaction.find::<Entry>().filter(Entry::CUSTOMER_ID.eq(of));
        let find = find.filter(Entry::REQUEST_KEY.is_not_null());
        find.select((Entry::ID, Entry::REQUEST_KEY)).all().await
    };
    let kept: BTreeSet<Option<String>> =
        keys(target).await?.into_iter().map(|(_, key)| key).collect();
    for (id, _) in keys(source).await?.into_iter().filter(|(_, key)| kept.contains(key)) {
        let update = transaction.update::<Entry>().set(Entry::REQUEST_KEY, None);
        update.filter(Entry::ID.eq(id)).exec().await?;
    }
    transaction
        .update::<Entry>()
        .set(Entry::CUSTOMER_ID, target)
        .filter(Entry::CUSTOMER_ID.eq(source))
        .exec()
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dem_so_lan_doi_han() {
        let day = |day| Date::new(2027, 9, day).unwrap();
        let slot = |era, on| Slot {
            era: Uuid::from_u128(era),
            value_minor: 100,
            currency: "VND".into(),
            expires_on: day(on),
        };
        let moves = [
            (slot(1, 2), day(1)),
            (slot(1, 4), day(2)),
            (slot(1, 4), day(3)),
            (slot(1, 5), day(4)),
            (slot(2, 9), day(8)),
        ];
        for (at, times) in [(1, 0), (2, 1), (3, 0), (4, 2), (5, 3), (9, 0)] {
            assert_eq!(times_put_off(&slot(1, at), &moves, 5), times, "{at}");
        }
        assert_eq!(times_put_off(&slot(1, 5), &moves, 2), 2);
    }
}
