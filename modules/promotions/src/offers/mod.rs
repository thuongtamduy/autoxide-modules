//! Khuyến mại cho một giỏ hàng thật: nạp chương trình ([`load`]), biết gì về hàng ([`goods`]), rồi để `engine` tính.
//!
//! [`plug`] là phần cắm vào `orders`; nhân viên thử giỏ ([`trial`]) và giá sau khuyến mại ở website ([`shop`]) đi cùng đường này nên nói đúng điều đơn hàng sẽ được.

pub(crate) mod goods;
pub(crate) mod load;
pub(crate) mod plug;
pub(crate) mod shop;
pub(crate) mod trial;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_money::RuleBook;
use uuid::Uuid;

use crate::engine::{self, Basket, Rule, Step};
use crate::entity::Program;
use crate::law;
use crate::offers::load::Opened;
use crate::service::{PromotionService, day_of};
use crate::settings::Sharing;

/// Ai mua.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Buyer {
    pub customer_id: Option<Uuid>,
    pub user_id: Option<Uuid>,
    /// `None`: khách vãng lai, không biết.
    pub first_order: Option<bool>,
}

/// Một dòng như bên gọi nêu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub variant_id: Uuid,
    pub product_id: Uuid,
    pub quantity: i64,
    pub amount: i64,
    pub before: Option<i64>,
    /// `engine::Item::market`.
    pub everyone: Option<i64>,
    pub from_price_list: bool,
    pub tax_category: Option<String>,
}

/// Mọi thứ cần để tính, đã nạp xong.
#[derive(Debug, Clone)]
pub(crate) struct Ready {
    pub basket: Basket,
    pub rules: Vec<Rule>,
    /// Mã gõ vào mà không mở được chương trình nào, như đã gõ.
    pub unknown: Vec<String>,
    /// Cùng thứ tự `rules`: lý do không được dùng nói ra được.
    pub open: Vec<bool>,
    /// Cùng thứ tự `rules`: mã khác của cùng chương trình (`load::Judged`).
    pub spare: Vec<Vec<load::Spare>>,
}

impl Ready {
    pub(crate) fn goods(&self) -> Result<Vec<Step>, Error> {
        engine::goods(&self.basket, &self.rules)
    }
}

impl PromotionService {
    /// Nạp mọi thứ cho giỏ `lines` bán ở nút `org`; `also`: xét thêm chương trình này dù nó chưa chạy. Không chương trình nào thì không hỏi gì về hàng.
    // Mỗi tham số là một điều khác nhau của lần mua; gói thành struct chỉ để chuyển qua đúng một tầng.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn ready(
        &self,
        tenant: &TenantContext,
        org: Uuid,
        currency: Currency,
        buyer: Buyer,
        lines: &[Line],
        codes: &[String],
        also: Option<Program>,
    ) -> Result<Ready, Error> {
        let now = Timestamp::now();
        let mut found = self.live_programs(tenant, org, currency, codes, now).await?;
        if let Some(program) = also
            && !found.programs.iter().any(|one| one.program.id == program.id)
        {
            found.programs.push(Opened { program, codes: Vec::new() });
        }
        let day = day_of(now);
        let policy = RuleBook::vietnam().and_then(|book| book.policy_on(day));
        let policy = policy.map_err(Error::internal)?;
        // Có gõ mã thì nạp hàng như thường: mã không có không được trả lời nhanh hơn mã có thật mà không dùng được.
        if found.programs.is_empty() && codes.is_empty() {
            let basket = Basket::new(currency, policy, Vec::new());
            return Ok(Ready {
                basket,
                rules: Vec::new(),
                unknown: found.unknown,
                open: Vec::new(),
                spare: Vec::new(),
            });
        }
        // Có gõ mã thì luôn hỏi: số câu hỏi database không được nói mã nào có thật.
        let excluding = |one: &load::Opened| one.program.exclude != "[]";
        let with_parts = !codes.is_empty() || found.programs.iter().any(excluding);
        let customer = self.buyer_of(tenant, buyer).await?;
        let young: &[String] = customer.as_ref().map_or(&[], |one| &one.no_promotion_groups);
        let mut items = self.items(tenant, org, lines, young, with_parts, day).await?;
        let by_cost = |one: &load::Opened| one.program.exemption == law::GIFT_AT_COST;
        if self.config.law && (!codes.is_empty() || found.programs.iter().any(by_cost)) {
            self.put_costs(tenant, org, currency, day, &mut items).await?;
        }
        let mut basket = Basket::new(currency, policy, items);
        let Sharing { max_percent, max_codes } = found.sharing;
        (basket.order_cap, basket.max_codes) = (max_percent, max_codes);
        let mut ready = Ready {
            basket,
            rules: Vec::new(),
            unknown: found.unknown,
            open: Vec::new(),
            spare: Vec::new(),
        };
        let groups = load::groups_of(customer.as_ref());
        let typed = !codes.is_empty();
        for one in self.rules(tenant, buyer, &groups, found.programs, typed, day).await? {
            ready.rules.push(one.rule);
            ready.open.push(one.open);
            ready.spare.push(one.spare);
        }
        Ok(ready)
    }
}
