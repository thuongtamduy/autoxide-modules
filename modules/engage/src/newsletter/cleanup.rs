//! Job dọn hằng ngày: xoá thứ hết hạn lưu (`settings.rs`). Chạy cả khi module bị tắt; chạy lại vô hại.

use std::time::Duration as StdDuration;

use autoxide_kernel::db::{AllTenantsTx, Cond, Queries as _, max};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::CrossTenant;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use super::entity::{
    Blocked, Consent, Delivery, PENDING, Request, SUBSCRIBED, Subscriber, Subscription,
    UNSUBSCRIBED,
};
use super::homes::copied;
use super::settings::{PROOF_KEPT, REQUEST_KEPT, UNCONFIRMED_KEPT};

pub(crate) const CLEANUP: &str = "engage.cleanup_newsletter";

/// Lý do job rời bộ lọc khách: kernel chỉ nhận lý do khai trong manifest.
pub(crate) const SWEEP: CrossTenant = CrossTenant::new(
    "engage.cleanup_newsletter",
    "Delete newsletter data past its retention period, and addresses copied with a do-not-send entry, of every tenant.",
);

pub(crate) fn schedule() -> Schedule {
    Schedule::new(CLEANUP, CLEANUP, StdDuration::from_secs(24 * 3_600))
}

/// Số đăng ký xét mỗi lượt khi dọn nhật ký: giữ câu lệnh và thời gian khoá nhỏ.
const BATCH: u64 = 500;

pub(crate) struct Cleanup;

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let now = Timestamp::now();
        let before = |kept: Duration| {
            now.checked_sub(kept)
                .ok_or_else(|| Error::internal("a newsletter retention date is out of range"))
        };
        let everyone = job.sweep_all_tenants(&SWEEP)?;

        let transaction = everyone.begin_write().await?;
        transaction
            .delete::<Request>()
            .filter(Request::REQUESTED_AT.lt(before(REQUEST_KEPT)?))
            .exec()
            .await?;
        drop_old_subscriptions(&transaction, before(UNCONFIRMED_KEPT)?, before(PROOF_KEPT)?)
            .await?;
        transaction.commit().await?;

        // Transaction riêng: đăng ký khoá người trước đăng ký sau, ở đây mà gộp thì ngược thứ tự.
        let transaction = everyone.begin_write().await?;
        // Người không còn đăng ký nào (danh sách đã xoá, chưa từng xác nhận): hết mục đích thì xoá. Bỏ qua người vừa đụng tới
        // trong ngày: đăng ký của họ có thể đang được ghi ở transaction khác.
        let in_use = transaction.sub(Subscription::SUBSCRIBER_ID);
        transaction
            .delete::<Subscriber>()
            .filter(Subscriber::UPDATED_AT.lt(before(Duration::from_days(1))?))
            .filter(!Subscriber::ID.exists_in(in_use, Subscription::SUBSCRIBER_ID))
            .exec()
            .await?;
        transaction.commit().await?;

        // Bản chép của một dòng không gửi chỉ giữ HMAC. Bình thường `homes.rs` bỏ email ngay sau khi tách; gói của khách mới chưa có module này thì event đó
        // không tới, và ở đây là chỗ duy nhất còn chạy.
        let transaction = everyone.begin_write().await?;
        transaction
            .update::<Blocked>()
            .set(Blocked::EMAIL, None)
            .set(Blocked::NOTE, None)
            .set(Blocked::CREATED_BY, None)
            .filter(copied())
            .filter(
                Cond::any().with(Blocked::EMAIL.is_not_null()).with(Blocked::NOTE.is_not_null()),
            )
            .exec()
            .await?;
        transaction.commit().await?;

        let expired = before(PROOF_KEPT)?;
        // Hai vòng riêng: câu chọn nhật ký gom nhóm cả bảng, không chạy lại nó cho từng lô giao thư.
        loop {
            let transaction = everyone.begin_write().await?;
            let removed = drop_old_deliveries(&transaction, expired).await?;
            transaction.commit().await?;
            if removed == 0 {
                break;
            }
        }
        loop {
            let transaction = everyone.begin_write().await?;
            let removed = drop_old_proofs(&transaction, expired).await?;
            transaction.commit().await?;
            if removed == 0 {
                return Ok(());
            }
        }
    }
}

/// Xoá tối đa [`BATCH`] dòng giao thư cũ hơn hạn giữ bằng chứng, của người không còn nhận danh sách đó. Còn nhận thì giữ dòng: link huỷ
/// trong thư không bao giờ hết hạn.
async fn drop_old_deliveries(transaction: &AllTenantsTx, expired: Timestamp) -> Result<u64, Error> {
    let active =
        transaction.sub(Subscription::ID).filter(Subscription::STATUS.eq(SUBSCRIBED.to_owned()));
    let old: Vec<(Uuid,)> = transaction
        .find::<Delivery>()
        .filter(Delivery::CREATED_AT.lt(expired))
        .filter(!Delivery::SUBSCRIPTION_ID.exists_in(active, Subscription::ID))
        .select((Delivery::ID,))
        .limit(BATCH)
        .all()
        .await?;
    if old.is_empty() {
        return Ok(0);
    }
    let old = old.into_iter().map(|(id,)| id);
    transaction.delete::<Delivery>().filter(Delivery::ID.is_in(old)).exec().await
}

async fn drop_old_subscriptions(
    transaction: &AllTenantsTx,
    unconfirmed: Timestamp,
    refused: Timestamp,
) -> Result<(), Error> {
    transaction
        .delete::<Subscription>()
        .filter(Subscription::STATUS.eq(PENDING.to_owned()))
        .filter(Subscription::UPDATED_AT.lt(unconfirmed))
        .exec()
        .await?;
    // Người đã từ chối mà có ai gửi lại email của họ, không ai xác nhận: bỏ dấu vết của lần gửi lại đó.
    transaction
        .update::<Subscription>()
        .set(Subscription::CONFIRM_HASH, None)
        .set(Subscription::CONFIRM_EXPIRES_AT, None)
        .set(Subscription::REQUESTED_AT, None)
        .set(Subscription::SOURCE, None)
        .filter(Subscription::STATUS.eq(UNSUBSCRIBED.to_owned()))
        .filter(Subscription::CONFIRM_HASH.is_not_null())
        .filter(Subscription::UPDATED_AT.lt(unconfirmed))
        .exec()
        .await?;
    transaction
        .delete::<Subscription>()
        .filter(Subscription::STATUS.eq(UNSUBSCRIBED.to_owned()))
        .filter(Subscription::UPDATED_AT.lt(refused))
        .exec()
        .await?;
    Ok(())
}

/// Xoá nhật ký của tối đa [`BATCH`] đăng ký có lần đổi cuối trước `expired` và người đó không còn nhận. Còn nhận thì giữ, dù đồng ý
/// đã lâu: đó là bằng chứng cho thư đang gửi.
async fn drop_old_proofs(transaction: &AllTenantsTx, expired: Timestamp) -> Result<u64, Error> {
    let active =
        transaction.sub(Subscription::ID).filter(Subscription::STATUS.eq(SUBSCRIBED.to_owned()));
    let old: Vec<(Uuid,)> = transaction
        .find::<Consent>()
        .filter(!Consent::SUBSCRIPTION_ID.exists_in(active, Subscription::ID))
        .select((Consent::SUBSCRIPTION_ID,))
        .group_by(Consent::SUBSCRIPTION_ID)
        .having(max(Consent::AT).lt(Some(expired)))
        .limit(BATCH)
        .all()
        .await?;
    if old.is_empty() {
        return Ok(0);
    }
    transaction
        .delete::<Consent>()
        .filter(Consent::SUBSCRIPTION_ID.is_in(old.into_iter().map(|(id,)| id)))
        // Dòng vừa ghi sau câu chọn ở trên (người đó vừa đăng ký lại) thì giữ.
        .filter(Consent::AT.lt(expired))
        .exec()
        .await
}
