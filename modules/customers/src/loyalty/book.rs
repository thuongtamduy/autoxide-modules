//! Sổ điểm: CHỖ DUY NHẤT đổi số điểm của một khách. Mỗi thay đổi là một dòng `customers_points_entry` cộng vào sổ, cùng transaction với các ngăn điểm (`customers_points_bucket`)
//! và số dư ở `customers_member`. Luôn đúng: tổng sổ = tổng các ngăn = số dư.
//!
//! - **Bên gọi khoá dòng khách trước** (thứ tự khoá của module). Hai đơn tranh cùng số điểm vì vậy xếp hàng, và mọi con số đọc sau khi đã khoá.
//! - **Điểm giữ giá trị và hạn của lúc nhận:** một ngăn là các điểm cùng giá trị, cùng ngày hết hạn. Đổi quy tắc không chạm tới điểm đã có.
//! - **Đòi lại điểm đã tiêu** thì số dư âm; điểm tích sau đó bù trước. **Điểm đã hết hạn thì không đòi lại**: `gone` nhớ ngăn đã mất bao nhiêu.

use std::collections::BTreeSet;

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use super::entity::{Bucket, Entry, Member, PointsUse, kind, never};
use super::plan::{POINTS_MAX, Redeemed};
use crate::text::next_version;

/// Điểm trả lại khi đơn huỷ mà đã sắp hay đã hết hạn thì dùng được thêm chừng này ngày: đơn huỷ không phải lỗi của người mua.
pub(crate) const GRACE_DAYS: i64 = 30;

/// Ngăn điểm: giá trị một điểm, tiền tệ, ngày cuối còn dùng được.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Slot {
    pub value_minor: i64,
    pub currency: String,
    pub expires_on: Date,
}

impl Slot {
    fn holds(&self, bucket: &Bucket) -> bool {
        self.value_minor == bucket.value_minor
            && self.currency == bucket.currency
            && self.expires_on == bucket.expires_on
    }
}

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
    pub member: Member,
    pub buckets: Vec<Bucket>,
    /// Ngăn đã đổi (theo vị trí), để chỉ ghi chúng.
    touched: Vec<usize>,
    entries: Vec<Entry>,
}

/// Người làm, để ghi vào dòng sổ.
pub(crate) fn doer(actor: &Actor) -> (Option<Uuid>, String) {
    (actor.user_id, modules_common::caller::kind_of(actor).as_str().to_owned())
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
        let buckets = find.order_asc(Bucket::EXPIRES_ON).order_asc(Bucket::VALUE_MINOR).all();
        let buckets = buckets.await?;
        let (by, touched, entries) = (doer(actor), Vec::new(), Vec::new());
        let mut book = Book { transaction, tenant, by, member, buckets, touched, entries };
        book.expire(today);
        Ok(Some(book))
    }

    /// Vị trí của ngăn `slot`; chưa có thì thêm ngăn trống.
    fn slot(&mut self, slot: &Slot) -> usize {
        let at = self.buckets.iter().position(|bucket| slot.holds(bucket));
        let at = at.unwrap_or_else(|| {
            self.buckets.push(Bucket {
                tenant_id: TenantKey::new(self.tenant.id()),
                customer_id: self.member.customer_id,
                value_minor: slot.value_minor,
                currency: slot.currency.clone(),
                expires_on: slot.expires_on,
                points: 0,
                gone: 0,
            });
            self.buckets.len() - 1
        });
        if !self.touched.contains(&at) {
            self.touched.push(at);
        }
        at
    }

    fn touch(&mut self, at: usize) -> &mut Bucket {
        if !self.touched.contains(&at) {
            self.touched.push(at);
        }
        &mut self.buckets[at]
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

    /// Tổng số điểm đang có, trừ nợ.
    pub(crate) fn balance(&self) -> i64 {
        self.buckets.iter().map(|bucket| bucket.points).sum()
    }

    /// Cộng `points` điểm vào ngăn `slot`.
    pub(crate) fn grant(&mut self, kind: &str, slot: &Slot, points: i64, about: &Note) {
        let points = points.clamp(0, POINTS_MAX);
        let at = self.slot(slot);
        self.buckets[at].points += points;
        self.write(kind, points, Some(slot.expires_on), about);
    }

    /// Lấy điểm theo `plan` (tính trên chính [`buckets`](Self::buckets)) cho một việc `kind`. Trả từng phần đã lấy.
    pub(crate) fn take(&mut self, kind: &str, plan: &Redeemed, about: &Note) -> Vec<(Slot, i64)> {
        let mut taken = Vec::with_capacity(plan.taken.len());
        for (at, points) in &plan.taken {
            let bucket = self.touch(*at);
            bucket.points -= points;
            let slot = Slot {
                value_minor: bucket.value_minor,
                currency: bucket.currency.clone(),
                expires_on: bucket.expires_on,
            };
            taken.push((slot, *points));
        }
        self.write(kind, -plan.points, None, about);
        taken
    }

    /// Đòi lại `points` điểm từng cộng vào ngăn `slot`. Phần còn trong ngăn thì lấy, phần đã hết hạn thì bỏ qua, phần còn lại (đã tiêu) thành nợ. Trả số điểm đã bỏ qua.
    pub(crate) fn claw(&mut self, slot: &Slot, points: i64, about: &Note) -> i64 {
        let at = self.slot(slot);
        let bucket = &mut self.buckets[at];
        let there = points.min(bucket.points.max(0));
        let gone = (points - there).min(bucket.gone);
        bucket.gone -= gone;
        self.demand(slot, points - gone, about);
        gone
    }

    /// Lấy đúng `points` điểm giá trị như ngăn `slot`, thiếu bao nhiêu thành nợ bấy nhiêu.
    pub(crate) fn demand(&mut self, slot: &Slot, points: i64, about: &Note) {
        let at = self.slot(slot);
        self.buckets[at].points -= points;
        self.write(kind::REVERSE, -points, None, about);
    }

    /// Đòi lại rồi lại được hưởng: phần từng bỏ qua vì hết hạn thì vẫn là đã hết hạn.
    pub(crate) fn regain(&mut self, slot: &Slot, points: i64) {
        let at = self.slot(slot);
        self.buckets[at].gone += points;
    }

    /// Trả điểm về các ngăn đã lấy, để tổng TIỀN mà mọi điểm đã trả bớt được lên tới `minor`; ngăn hết hạn muộn nhất trước. Theo tiền chứ không theo số điểm, vì một đơn có thể dùng điểm
    /// của hai giá trị. Phần không đủ một điểm chờ lần trả sau: trả hết đơn thì về đủ. `uses` được sửa theo.
    pub(crate) fn give_back(
        &mut self,
        uses: &mut [PointsUse],
        minor: i64,
        today: Date,
        about: &Note,
    ) {
        let soonest = today.checked_add_days(GRACE_DAYS).unwrap_or(today);
        // Không tràn: tổng của cả đơn là `spent_minor`.
        let mut left = minor - uses.iter().map(|one| one.returned * one.value_minor).sum::<i64>();
        uses.sort_by_key(|one| std::cmp::Reverse((one.expires_on, one.value_minor)));
        for one in uses {
            let back = (left / one.value_minor.max(1)).min(one.points - one.returned);
            if back <= 0 {
                continue;
            }
            left -= back * one.value_minor;
            one.returned += back;
            let slot = Slot {
                value_minor: one.value_minor,
                currency: one.currency.clone(),
                expires_on: one.expires_on.max(soonest),
            };
            self.grant(kind::REFUND, &slot, back, about);
        }
    }

    /// Bỏ mọi điểm đã quá hạn.
    fn expire(&mut self, today: Date) {
        self.lose(kind::EXPIRE, |bucket| bucket.expires_on < today);
    }

    /// Khách rời chương trình: bỏ mọi điểm đang có. Nợ thì ở lại.
    pub(crate) fn forfeit(&mut self) {
        self.lose(kind::FORFEIT, |_| true);
    }

    fn lose(&mut self, kind: &str, which: impl Fn(&Bucket) -> bool) {
        for at in 0..self.buckets.len() {
            if self.buckets[at].points > 0 && which(&self.buckets[at]) {
                let bucket = self.touch(at);
                let lost = std::mem::take(&mut bucket.points);
                bucket.gone += lost;
                let day = bucket.expires_on;
                self.write(kind, -lost, Some(day), &Note::default());
            }
        }
    }

    /// Lấy điểm đang có bù vào nợ. Cùng giá trị thì một đổi một; khác giá trị (quy tắc đã đổi, hay hai khách thuê gộp lại) thì theo tiền, lẻ có lợi cho khách.
    pub(crate) fn settle(&mut self) {
        for debt in 0..self.buckets.len() {
            for from in 0..self.buckets.len() {
                let (owed, held) = (&self.buckets[debt], &self.buckets[from]);
                if owed.points >= 0 {
                    break;
                }
                if held.points <= 0 || held.currency != owed.currency {
                    continue;
                }
                let (missing, value, own) = (-owed.points, owed.value_minor, held.value_minor);
                let money = i128::from(missing) * i128::from(value);
                let fits = i64::try_from(money / i128::from(own.max(1))).unwrap_or(i64::MAX);
                let pay = held.points.min(fits);
                if pay == 0 {
                    continue;
                }
                let paid = i128::from(pay) * i128::from(own);
                // Tròn lên: phần lẻ của lần đổi là của khách.
                let value = i128::from(value.max(1));
                let covered = i64::try_from((paid + value - 1) / value).unwrap_or(missing);
                let covered = covered.min(missing);
                self.touch(from).points -= pay;
                self.touch(debt).points += covered;
                self.write(kind::CONVERT, covered - pay, None, &Note::default());
            }
        }
    }

    /// Dòng sổ `kind` vừa viết trong lần mở này.
    pub(crate) fn written(&self, kind: &str) -> Option<Entry> {
        self.entries.iter().rev().find(|entry| entry.kind == kind).cloned()
    }

    /// Ghi mọi thay đổi. Trả số điểm số dư đã đổi so với lúc mở, và hội viên sau khi ghi.
    pub(crate) async fn close(mut self) -> Result<(i64, Member), Error> {
        self.settle();
        for at in std::mem::take(&mut self.touched) {
            let bucket = self.buckets[at].clone();
            let key = [
                Bucket::TENANT_ID.key(),
                Bucket::CUSTOMER_ID.key(),
                Bucket::VALUE_MINOR.key(),
                Bucket::CURRENCY.key(),
                Bucket::EXPIRES_ON.key(),
            ];
            let insert = self.transaction.insert(bucket);
            let set = [Bucket::POINTS.updated(), Bucket::GONE.updated()];
            insert.on_conflict_update(key, set).exec().await?;
        }
        let balance = self.balance();
        let change = balance - self.member.points;
        if !self.entries.is_empty() {
            self.transaction.insert_many(std::mem::take(&mut self.entries)).exec().await?;
        }
        if change != 0 {
            self.member.points = balance;
            self.member.updated_at = next_version(self.member.updated_at);
            let update = self.transaction.update::<Member>();
            let update =
                update.set(Member::POINTS, balance).set(Member::UPDATED_AT, self.member.updated_at);
            update.filter(Member::CUSTOMER_ID.eq(self.member.customer_id)).exec().await?;
        }
        Ok((change, self.member))
    }
}

/// Dồn các ngăn và dòng sổ của `source` sang `target`, hai dòng khách đã khoá. Số dư của `target` tính lại ở [`Book::close`] của lần mở sau.
pub(crate) async fn join(transaction: &TenantTx, source: Uuid, target: Uuid) -> Result<(), Error> {
    let find = transaction.find::<Bucket>().filter(Bucket::CUSTOMER_ID.eq(source));
    for bucket in find.all().await? {
        let (points, gone) = (bucket.points, bucket.gone);
        let key = [
            Bucket::TENANT_ID.key(),
            Bucket::CUSTOMER_ID.key(),
            Bucket::VALUE_MINOR.key(),
            Bucket::CURRENCY.key(),
            Bucket::EXPIRES_ON.key(),
        ];
        let set = [
            Bucket::POINTS.set_to(Bucket::POINTS.expr() + autoxide_kernel::db::Expr::value(points)),
            Bucket::GONE.set_to(Bucket::GONE.expr() + autoxide_kernel::db::Expr::value(gone)),
        ];
        let moved = Bucket { customer_id: target, ..bucket };
        transaction.insert(moved).on_conflict_set(key, set).exec().await?;
    }
    transaction.delete::<Bucket>().filter(Bucket::CUSTOMER_ID.eq(source)).exec().await?;
    // Khoá của lệnh điều chỉnh, của file nhập đi theo, để gửi lại vẫn không cộng hai lần. Khoá mà hai bên cùng có (hai dòng của một file) thì của đích ở lại.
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
