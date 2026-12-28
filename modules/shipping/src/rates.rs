//! Phí giao lúc đặt hàng: cài `orders::api::ShippingRates`, và phép thử của nhân viên trả thêm vì sao một cách giao không dùng được.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use catalog::api::MAX_IDS;
use futures_util::future::join_all;
use modules_common::scope;
use orders::api::{ShippingQuery, ShippingRate, ShippingRates};
use uuid::Uuid;

use crate::api::{Carrier, ParcelSender, ParcelSize, QuoteRequest};
use crate::entity::{Rate, Service, Tariff, Zone, kind};
use crate::fees::{self, Load, Match};
use crate::senders;
use crate::service::ShippingService;
use crate::services::offered;
use crate::tariffs::{in_force, rates_of};
use crate::text::AMOUNT_MAX;
use crate::zones::{Area, areas_of};

/// Người mua đang chờ: hãng trả lời chậm hơn chừng này thì lần này coi như không có cách giao đó.
const QUOTE_WAIT: Duration = Duration::from_secs(4);

/// Hỏi phí cho một lô hàng tới một nơi.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ask<'a> {
    pub org_id: Uuid,
    pub currency: Currency,
    pub province_code: Option<&'a str>,
    pub commune_code: Option<&'a str>,
    pub goods: &'a [(Uuid, i64)],
    pub goods_minor: i64,
}

/// Vì sao một cách giao không dùng được cho lô hàng này.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    NoAddress,
    NotThere,
    TooHeavy,
    TooLong,
    TooCheap,
    TooDear,
    NoTariff,
    CarrierSilent,
}

impl Refusal {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Refusal::NoAddress => "address_missing",
            Refusal::NotThere => "not_served",
            Refusal::TooHeavy => "too_heavy",
            Refusal::TooLong => "too_long",
            Refusal::TooCheap => "goods_too_cheap",
            Refusal::TooDear => "goods_too_valuable",
            Refusal::NoTariff => "no_fee_table",
            Refusal::CarrierSilent => "carrier_unavailable",
        }
    }
}

/// Phí và số ngày của một cách giao.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Priced {
    pub fee_minor: i64,
    pub days: Option<(i32, i32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Offer {
    pub service: Service,
    pub result: Result<Priced, Refusal>,
}

pub(crate) struct Quoted {
    pub load: Load,
    /// Hàng mà `catalog` chưa có cân nặng: đang tính là 0 gam.
    pub without_weight: Vec<Uuid>,
    pub offers: Vec<Offer>,
}

/// Vùng `areas` khớp với địa chỉ tới đâu.
fn matched(areas: &[Area], province: &str, commune: Option<&str>) -> Option<Match> {
    let here = || areas.iter().filter(|area| area.province_code == province);
    if commune.is_some() && here().any(|area| area.commune_code.as_deref() == commune) {
        return Some(Match::Commune);
    }
    here().any(|area| area.commune_code.is_none()).then_some(Match::Province)
}

/// Mọi thứ đọc một lần cho cả lượt hỏi.
struct Book {
    tariffs: HashMap<Uuid, Tariff>,
    rates: HashMap<Uuid, Vec<Rate>>,
    areas: HashMap<Uuid, Vec<Area>>,
    /// Các hãng gói của khách đang có.
    carriers: Vec<Arc<dyn Carrier>>,
}

impl Book {
    fn carrier(&self, name: &str) -> Option<&Arc<dyn Carrier>> {
        self.carriers.iter().find(|one| one.name() == name)
    }
}

impl ShippingService {
    /// Cân nặng, thể tích của `goods`, và những hàng chưa có cân nặng.
    pub(crate) async fn load_of(
        &self,
        tenant: &TenantContext,
        goods: &[(Uuid, i64)],
    ) -> Result<(Load, Vec<Uuid>), Error> {
        let mut counts: BTreeMap<Uuid, i64> = BTreeMap::new();
        for (variant, quantity) in goods {
            let count = counts.entry(*variant).or_default();
            *count = count.saturating_add(*quantity);
        }
        let ids: Vec<Uuid> = counts.keys().copied().collect();
        let (mut load, mut unknown) = (Load::default(), ids.clone());
        for ids in ids.chunks(MAX_IDS) {
            for info in self.catalog.variants(tenant, ids, None).await? {
                if info.weight_grams.is_some() {
                    unknown.retain(|id| *id != info.id);
                }
                let sides = (info.length_mm, info.width_mm, info.height_mm);
                load.add(counts.get(&info.id).copied().unwrap_or(0), info.weight_grams, sides);
            }
        }
        Ok((load, unknown))
    }

    /// Phí của từng cách giao đang bật ở nút bán.
    pub(crate) async fn quote(
        &self,
        tenant: &TenantContext,
        ask: Ask<'_>,
    ) -> Result<Quoted, Error> {
        let services = offered(&tenant.db().read_latest(), tenant, ask.org_id).await?;
        self.quote_services(tenant, ask, services).await
    }

    async fn quote_services(
        &self,
        tenant: &TenantContext,
        ask: Ask<'_>,
        services: Vec<Service>,
    ) -> Result<Quoted, Error> {
        let read = tenant.db().read_latest();
        let (load, without_weight) = self.load_of(tenant, ask.goods).await?;
        let ids: Vec<Uuid> = services.iter().map(|service| service.id).collect();
        let tariffs = in_force(&read, &ids, ask.currency, Timestamp::now()).await?;
        let ids: Vec<Uuid> = tariffs.values().map(|tariff| tariff.id).collect();
        let rates = rates_of(&read, &ids).await?;
        let zones: Vec<Uuid> = rates.values().flatten().filter_map(|rate| rate.zone_id).collect();
        let find = read.find::<Zone>().filter(Zone::ID.is_in(zones));
        let mut areas: HashMap<Uuid, Vec<Area>> = HashMap::new();
        for zone in find.all().await? {
            let mut here = areas_of(&zone);
            here.retain(|area| Some(area.province_code.as_str()) == ask.province_code);
            areas.insert(zone.id, here);
        }
        let carriers = self.carriers.offered(tenant).await?;
        let book = Book { tariffs, rates, areas, carriers };
        let live = services.iter().any(|service| service.live_fee);
        let from = if live { senders::effective(&read, tenant, ask.org_id).await? } else { None };
        let from = from.map(ParcelSender::from);
        // Hỏi cùng lúc: một hãng treo ở ba cách giao vẫn chỉ mất một lần chờ. `join_all` chạy mọi việc trên cùng một task, nên không phải `'static`.
        let (ask, book, from) = (&ask, &book, from.as_ref());
        let priced = services.into_iter().map(|service| async move {
            let result = self.price(tenant, ask, &service, load, book, from).await;
            Offer { service, result }
        });
        let offers = join_all(priced).await;
        Ok(Quoted { load, without_weight, offers })
    }

    async fn price(
        &self,
        tenant: &TenantContext,
        ask: &Ask<'_>,
        service: &Service,
        load: Load,
        book: &Book,
        from: Option<&ParcelSender>,
    ) -> Result<Priced, Refusal> {
        let tariff = book.tariffs.get(&service.id);
        let grams = load.chargeable(tariff.and_then(|tariff| tariff.volume_divisor));
        if service.max_weight_grams.is_some_and(|most| grams > most) {
            return Err(Refusal::TooHeavy);
        }
        if service.max_length_mm.is_some_and(|most| load.longest_mm > most) {
            return Err(Refusal::TooLong);
        }
        if service.max_goods_minor.is_some_and(|most| ask.goods_minor > most) {
            return Err(Refusal::TooDear);
        }
        // Bộ nối của hãng đã gỡ, hay không còn trong gói của khách: phí cố định cũng không bán được, vì không ai chở.
        let carrier = service.carrier.as_deref().map(|name| book.carrier(name));
        if matches!(carrier, Some(None)) {
            return Err(Refusal::CarrierSilent);
        }
        if service.live_fee {
            let carrier = carrier.flatten().ok_or(Refusal::CarrierSilent)?;
            return self.ask_carrier(tenant, ask, service, carrier.as_ref(), load, from).await;
        }
        let Some(tariff) = tariff else { return Err(Refusal::NoTariff) };
        let rates = book.rates.get(&tariff.id).map(Vec::as_slice).unwrap_or_default();
        let places = |zone: Uuid| {
            let areas = book.areas.get(&zone)?;
            matched(areas, ask.province_code?, ask.commune_code)
        };
        let Some(rate) = fees::pick(rates, places, grams, ask.goods_minor) else {
            let anywhere = |rate: &Rate| match rate.zone_id {
                None => true,
                Some(zone) => places(zone).is_some(),
            };
            let nowhere = service.kind != kind::PICKUP && ask.province_code.is_none();
            // Vừa cân nặng mà vẫn không có dòng nào: tiền hàng chưa đạt mốc thấp nhất.
            let light = fees::pick(rates, places, grams, i64::MAX).is_some();
            return Err(match rates.iter().any(anywhere) {
                true if light => Refusal::TooCheap,
                true => Refusal::TooHeavy,
                false if nowhere => Refusal::NoAddress,
                false => Refusal::NotThere,
            });
        };
        match fees::fee(rate, ask.currency, grams, ask.goods_minor) {
            Ok(fee_minor) if fee_minor <= AMOUNT_MAX => {
                Ok(Priced { fee_minor, days: rate.min_days.zip(rate.max_days) })
            }
            // Nặng tới mức phí không còn viết được bằng một con số thật (hay nấc phí gõ nhầm): chỉ mất cách giao này.
            _ => {
                tracing::warn!(service = %service.id, "a delivery fee is too large");
                Err(Refusal::TooHeavy)
            }
        }
    }

    /// Hãng hỏng hay chậm không làm hỏng việc mua hàng: người mua chọn cách giao khác.
    async fn ask_carrier(
        &self,
        tenant: &TenantContext,
        ask: &Ask<'_>,
        service: &Service,
        carrier: &dyn Carrier,
        load: Load,
        from: Option<&ParcelSender>,
    ) -> Result<Priced, Refusal> {
        let to_province_code = ask.province_code.ok_or(Refusal::NoAddress)?;
        let name = carrier.name();
        let request = QuoteRequest {
            org_id: OrgId::from_uuid(ask.org_id),
            service: service.carrier_service.as_deref(),
            from,
            to_province_code,
            to_commune_code: ask.commune_code,
            size: ParcelSize { weight_grams: load.grams, ..ParcelSize::default() },
            currency: ask.currency,
            goods_minor: ask.goods_minor,
        };
        let answer = tokio::time::timeout(QUOTE_WAIT, carrier.quote(tenant, request)).await;
        match answer {
            Ok(Ok(Some(quote))) if (0..=AMOUNT_MAX).contains(&quote.fee_minor) => {
                // Số ngày vô lý của bộ nối thì coi như không nói, còn hơn hẹn người mua một điều sai.
                let sound =
                    |(fewest, most): &(i32, i32)| (0..=*most).contains(fewest) && *most <= 90;
                Ok(Priced { fee_minor: quote.fee_minor, days: quote.days.filter(sound) })
            }
            Ok(Ok(None)) => Err(Refusal::NotThere),
            Ok(Ok(Some(_))) => {
                tracing::warn!(carrier = name, "a carrier answered a delivery fee that cannot be");
                Err(Refusal::CarrierSilent)
            }
            Ok(Err(error)) => {
                tracing::warn!(
                    carrier = name,
                    code = error.code(),
                    "a carrier gave no delivery fee"
                );
                Err(Refusal::CarrierSilent)
            }
            Err(_) => {
                tracing::warn!(carrier = name, "a carrier took too long to give a delivery fee");
                Err(Refusal::CarrierSilent)
            }
        }
    }
}

/// Mã cách giao mà người mua gửi và đơn giữ. Có tiền tố, để không lẫn với mã của bảng phí đơn giản ở `orders`: đơn giữ mã của module này mà cách giao không còn thì phải nói ra, không
/// lặng lẽ thành tự giao.
const CODE: &str = "shipping:";

fn code_of(service: Uuid) -> String {
    format!("{CODE}{service}")
}

/// Cách giao đơn đã chọn; `None`: đơn không chọn cách nào của module này.
pub(crate) fn chosen(code: Option<&str>) -> Option<Uuid> {
    Uuid::parse_str(code?.strip_prefix(CODE)?).ok()
}

/// Phần cắm vào `orders`. `Arc` không thành vòng: `orders` chỉ giữ tay cầm yếu (`Later`) tới nó, chủ của nó là sổ module của core. Khách mà gói không có `shipping` thì core không đưa phần này ra, và
/// đơn mới dùng bảng phí của `orders`.
pub(crate) struct Fees(pub(crate) Arc<ShippingService>);

#[autoxide_kernel::async_trait]
impl ShippingRates for Fees {
    /// Nơi bán chưa có cách giao nào, kể cả cách đang tắt, thì `orders` dùng bảng phí của nó. Đã có mà tắt hết thì là không giao, không phải là quay về bảng cũ.
    async fn ready(&self, tenant: &TenantContext, org_id: OrgId) -> Result<bool, Error> {
        let read = tenant.db().read_latest();
        let chain = scope::chain(&read, tenant, org_id.as_uuid()).await?;
        read.find::<Service>().filter(Service::ORG_ID.is_in(chain)).exists().await
    }

    async fn rates(
        &self,
        tenant: &TenantContext,
        query: ShippingQuery<'_>,
    ) -> Result<Vec<ShippingRate>, Error> {
        let ask = Ask {
            org_id: query.org_id.as_uuid(),
            currency: query.currency,
            province_code: query.province_code,
            commune_code: query.commune_code,
            goods: query.goods,
            goods_minor: query.goods_minor,
        };
        let quoted = self.0.quote(tenant, ask).await?;
        let rates = quoted.offers.into_iter().filter_map(|offer| {
            let priced = offer.result.ok()?;
            let (id, name) = (code_of(offer.service.id), offer.service.name);
            let mut rate = ShippingRate::new(id, name, priced.fee_minor);
            if offer.service.kind == kind::PICKUP {
                rate = rate.pickup();
            }
            if let Some((fewest, most)) = priced.days {
                rate = rate.within_days(fewest, most);
            }
            Some(rate)
        });
        Ok(rates.collect())
    }
}

impl ShippingService {
    /// Số ngày giao của một cách giao tới nơi này; `None`: không nói, hay cách đó không tới đó.
    pub(crate) async fn days_of(
        &self,
        tenant: &TenantContext,
        ask: &Ask<'_>,
        service: &Service,
    ) -> Result<Option<(i32, i32)>, Error> {
        let quoted = self.quote_services(tenant, *ask, vec![service.clone()]).await?;
        let offer = quoted.offers.into_iter().next();
        Ok(offer.and_then(|offer| offer.result.ok()).and_then(|priced| priced.days))
    }
}
