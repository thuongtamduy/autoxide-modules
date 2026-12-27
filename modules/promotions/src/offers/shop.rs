//! Cho người mua ở website: chương trình đang công khai, và giá sau khuyến mại của từng món.

use std::collections::BTreeMap;

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use content::api::{SiteChoice, SiteScope};
use modules_common::scope;
use uuid::Uuid;

use super::load::{switched_off, usable};
use super::{Buyer, Line};
use crate::engine::{self, Basket};
use crate::entity::{Code, Program, status, trigger};
use crate::errors::program_not_found;
use crate::service::PromotionService;
use crate::settings::{Seller, sellers};
use crate::sums::less;

/// Số mã dùng chung hiện cho mỗi chương trình.
const CODES_SHOWN: u64 = 10;

/// Nơi bán của website: nút, và các nút có hàng hiện ở đó (`None`: mọi nút).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shop {
    pub org_id: Uuid,
    pub units: Option<Vec<Uuid>>,
}

/// Một chương trình như người mua thấy.
#[derive(Debug, Clone)]
pub(crate) struct Shown {
    pub program: Program,
    /// Mã dùng chung của nó. Mã sinh hàng loạt hay chỉ dùng được vài lần thì không bao giờ có ở đây.
    pub codes: Vec<String>,
    pub seller: Seller,
}

/// Giá một món mua riêng lẻ, sau các chương trình tự áp dụng.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShownPrice {
    pub variant_id: Uuid,
    pub amount: i64,
    pub price: i64,
    /// Các chương trình đã trừ vào giá.
    pub programs: Vec<Uuid>,
    /// Lúc chương trình đầu tiên trong đó hết hạn, hay giá tạm thời của hàng hết.
    pub until: Option<Timestamp>,
}

impl PromotionService {
    pub(crate) async fn shop(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
    ) -> Result<Shop, Error> {
        match self.content.site(tenant, site).await? {
            SiteScope::Tenant(_) => Ok(Shop { org_id: scope::root(tenant), units: None }),
            SiteScope::Units(site) => Ok(Shop { org_id: site.org_id, units: Some(site.units) }),
            SiteScope::Unknown => {
                Err(Error::not_found("promotions.site_not_found", "There is no such website."))
            }
        }
    }

    /// Chương trình công khai đang chạy ở `shop`, sắp hết hạn trước.
    pub(crate) async fn shown_programs(
        &self,
        tenant: &TenantContext,
        shop: &Shop,
        only: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<Shown>, Error> {
        let (read, now) = (tenant.db().read_latest(), Timestamp::now());
        let chain = scope::chain(&read, tenant, shop.org_id).await?;
        let open = || {
            let find = read.find::<Program>().filter(Program::STATUS.eq(status::ACTIVE.to_owned()));
            let find = find.filter(Program::ORG_ID.is_in(chain.iter().copied()));
            let find = find.filter(Program::LISTED.eq(true)).filter(Program::STARTS_AT.lte(now));
            let find = find.filter(Program::ENDS_AT.gt(now));
            match only {
                Some(id) => find.filter(Program::ID.eq(id)),
                None => find,
            }
        };
        let ids = open().select((Program::ID,)).all().await?;
        let off = switched_off(&read, &chain, ids.into_iter().map(|(id,)| id)).await?;
        let find = off.into_iter().fold(open(), |find, id| find.filter(Program::ID.ne(id)));
        let page = find.page(Program::ID, page).await?;
        let sellers = sellers(&read, tenant, page.data.iter().map(|one| one.org_id)).await?;
        let mut codes: BTreeMap<Uuid, Vec<String>> = BTreeMap::new();
        for program in page.data.iter().filter(|one| one.trigger == trigger::CODE) {
            let find = read.find::<Code>().filter(Code::PROGRAM_ID.eq(program.id));
            let find = find.filter(Code::BATCH_ID.is_null()).filter(Code::MAX_USES.is_null());
            // Lọc hạn trong câu hỏi: mã cũ đã hết hạn không được chiếm chỗ của mã đang dùng được.
            let open =
                Cond::any().with(Code::EXPIRES_AT.is_null()).with(Code::EXPIRES_AT.gt(Some(now)));
            let find = find.filter(Code::ACTIVE.eq(true)).filter(open);
            let rows = find.order_asc(Code::ID).limit(CODES_SHOWN).all().await?;
            let rows = rows.into_iter().filter(|row| usable(row, now)).map(|row| row.code);
            codes.insert(program.id, rows.collect());
        }
        Ok(page.map(|program| Shown {
            codes: codes.remove(&program.id).unwrap_or_default(),
            seller: sellers.get(&program.org_id).cloned().unwrap_or_default(),
            program,
        }))
    }

    pub(crate) async fn shown_program(
        &self,
        tenant: &TenantContext,
        shop: &Shop,
        id: Uuid,
    ) -> Result<Shown, Error> {
        let page = PageRequest::first(1, autoxide_kernel::pagination::Order::Asc);
        let found = self.shown_programs(tenant, shop, Some(id), &page).await?;
        found.data.into_iter().next().ok_or_else(program_not_found)
    }

    /// Giá của các món `ids`, mỗi món tính như một giỏ chỉ có một cái của nó, cho người chưa đăng nhập. Món website này không bán thì vắng mặt.
    pub(crate) async fn shown_prices(
        &self,
        tenant: &TenantContext,
        shop: &Shop,
        ids: &[Uuid],
    ) -> Result<(autoxide_kernel::currency::Currency, Vec<ShownPrice>), Error> {
        let currency = self.catalog.currency(tenant).await?;
        let wanted: Vec<(Uuid, i64)> = ids.iter().map(|id| (*id, 1)).collect();
        let mut priced = self.priced(tenant, shop.org_id, currency, None, &wanted).await?;
        priced.retain(|(info, ..)| {
            shop.units.as_ref().is_none_or(|units| units.contains(&info.org_id))
        });
        let lines: Vec<Line> = priced.iter().map(|(_, _, line)| line.clone()).collect();
        let buyer = Buyer::default();
        let ready = self.ready(tenant, shop.org_id, currency, buyer, &lines, &[], None).await?;
        let ends = self.ends_of(tenant, ready.rules.iter().map(|rule| rule.id)).await?;
        let mut shown = Vec::with_capacity(lines.len());
        for (_, list, line) in &priced {
            let item = ready.basket.items.iter().find(|item| item.variant_id == line.variant_id);
            let mut one = ShownPrice {
                variant_id: line.variant_id,
                amount: line.amount,
                price: line.amount,
                programs: Vec::new(),
                until: list.ends_at,
            };
            if let Some(item) = item {
                let (order_cap, max_codes) = (ready.basket.order_cap, ready.basket.max_codes);
                let basket = Basket::new(currency, ready.basket.policy, vec![item.clone()]);
                let work = (basket.work / lines.len().max(1)).max(1);
                let basket = Basket { order_cap, max_codes, work, ..basket };
                for step in engine::goods(&basket, &ready.rules)? {
                    let Ok(cut) = step.result else { continue };
                    let id = ready.rules[step.rule].id;
                    one.price = less(currency, one.price, cut.amount)?;
                    one.programs.push(id);
                    one.until = one.until.into_iter().chain(ends.get(&id).copied()).min();
                }
            }
            shown.push(one);
        }
        Ok((currency, shown))
    }

    async fn ends_of(
        &self,
        tenant: &TenantContext,
        programs: impl Iterator<Item = Uuid>,
    ) -> Result<BTreeMap<Uuid, Timestamp>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Program>().filter(Program::ID.is_in(programs));
        Ok(find.select((Program::ID, Program::ENDS_AT)).all().await?.into_iter().collect())
    }
}
