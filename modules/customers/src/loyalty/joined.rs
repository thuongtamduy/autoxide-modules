//! Gộp phần chương trình của hai hồ sơ.

use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::secret::Sealer;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use super::book::{self, Book};
use super::entity::{Member, TierChange};
use super::joining::resealed;
use super::members::{member_of, replace_member};
use super::program::rules_on;
use super::tiers::Occasion;
use crate::entity::Customer;
use crate::law::today;
use crate::service::CustomerService;
use crate::text::next_version;

impl CustomerService {
    /// Gộp phần chương trình của `source` vào `target` (hai dòng khách đã khoá, trước khi xoá nguồn): điểm cộng lại, nợ bù trừ, giữ hạng cao hơn, đơn và lịch sử theo sang.
    pub(crate) async fn merge_members(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: &Actor,
        source: Uuid,
        target: &Customer,
        sealer: &Sealer,
    ) -> Result<(), Error> {
        let theirs = member_of(transaction, source).await?;
        let own = member_of(transaction, target.id).await?;
        // Từ nay đơn của cả hai mang một ID khách, nên không còn biết đơn cũ nào chưa có trong sổ là của người lúc đó chưa tham gia.
        // Cộng một tích tắc: đơn đặt cùng lúc với lượt gộp cũng là đơn cũ.
        let now = Timestamp::now() + Duration::from_micros(1);
        let Some(theirs) = theirs else {
            if own.is_some() {
                let update = transaction.update::<Member>().set(Member::COUNTS_FROM, now);
                update.filter(Member::CUSTOMER_ID.eq(target.id)).exec().await?;
            }
            return Ok(());
        };
        let today = today();
        let rules = rules_on(transaction, today).await?;
        // Cả hai đang tham gia thì điểm của hai bên là một: phần của nguồn sang lần tham gia của đích. Bên đã rời thì giữ lần của nó: điểm ở đó đã mất.
        let both = own.as_ref().filter(|own| own.left_at.is_none() && theirs.left_at.is_none());
        let eras = (theirs.era, both.map_or(theirs.era, |own| own.era));
        book::join(transaction, source, target.id, eras).await?;
        transaction
            .update::<TierChange>()
            .set(TierChange::CUSTOMER_ID, target.id)
            .filter(TierChange::CUSTOMER_ID.eq(source))
            .exec()
            .await?;
        transaction.delete::<Member>().filter(Member::CUSTOMER_ID.eq(source)).exec().await?;
        let Some(own) = own else {
            // Chỉ nguồn là hội viên: dòng của nó sang nguyên vẹn.
            let identity_number = resealed(sealer, tenant.id(), &theirs, target.id)?;
            let moved =
                Member { customer_id: target.id, counts_from: now, identity_number, ..theirs };
            transaction.insert(moved).exec().await?;
            let book = Book::open(transaction, tenant, actor, target.id, today).await?;
            let mut book = book.ok_or_else(|| Error::internal("a merged member is missing"))?;
            book.joined(source);
            book.close().await?;
            return Ok(());
        };
        // Số giấy tờ của đích, không có thì của nguồn: mã hoá lại cho dòng của đích.
        let (identity_number, identity_end) = match &own.identity_number {
            Some(sealed) => (Some(sealed.clone()), own.identity_end.clone()),
            None => {
                (resealed(sealer, tenant.id(), &theirs, target.id)?, theirs.identity_end.clone())
            }
        };
        // Chưa quy tắc nào chạy (vừa gộp khách thuê, quy tắc bên nhận bắt đầu ngày sau) thì chưa so được hạng nào cao hơn: giữ hạng đặt tay của đích, không có thì của nguồn,
        // để lượt xét ở ngày quy tắc chạy còn thấy nó. Hạng tự đạt thì lượt đó đo lại từ chi tiêu.
        let given = match (&rules, own.given_tier) {
            (None, None) => (theirs.given_tier, theirs.given_until),
            _ => (own.given_tier, own.given_until),
        };
        let merged = Member {
            given_tier: given.0,
            given_until: given.1,
            joined_at: own.joined_at.min(theirs.joined_at),
            // Người đã rời mà mua hàng thì đơn đó không tính, và cũng không có trong sổ.
            counts_from: match own.left_at.is_none() && theirs.left_at.is_none() {
                true => own.counts_from.max(theirs.counts_from),
                false => now,
            },
            era: if own.left_at.is_some() { theirs.era } else { own.era },
            facts_at: own.facts_at.max(theirs.facts_at),
            left_at: own.left_at.and(theirs.left_at),
            identity_number,
            identity_end,
            // Hai bên khai khác nhau thì tin bên nói còn nhỏ tuổi hơn.
            adult_on: own.adult_on.max(theirs.adult_on),
            reviewed_version: None,
            updated_at: next_version(own.updated_at.max(theirs.updated_at)),
            ..own.clone()
        };
        replace_member(transaction, &merged).await?;
        let book = Book::open(transaction, tenant, actor, target.id, today).await?;
        let mut book = book.ok_or_else(|| Error::internal("a merged member is missing"))?;
        book.joined(source);
        let (_, member) = book.close().await?;
        let Some(rules) = rules else { return Ok(()) };
        // Mỗi loại hạng giữ cái cao hơn của hai bên. Chi tiêu của hai hồ sơ cộng lại có thể đủ một hạng cao hơn cả hai.
        let (now, why) = ((&rules, today), Occasion::Merge { theirs: &theirs });
        self.settle_tier(transaction, tenant, actor, target, member, now, why).await.map(drop)
    }
}
