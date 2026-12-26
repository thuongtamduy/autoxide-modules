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
use modules_common::scope;
use orders::api::{ShippingQuery, ShippingRate, ShippingRates};
use uuid::Uuid;

use crate::api::{ParcelSender, ParcelSize, QuoteRequest};
use crate::entity::{Rate, Service, Tariff, kind};
use crate::fees::{self, Load, Match};
use crate::senders;
use crate::service::ShippingService;
use crate::services::offered;
use crate::tariffs::{in_force, rates_of};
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
        let tariffs = in_force(&read, &ids, Timestamp::now()).await?;
        let ids: Vec<Uuid> = tariffs.values().map(|tariff| tariff.id).collect();
        let rates = rates_of(&read, &ids).await?;
        let zones: Vec<Uuid> = rates.values().flatten().filter_map(|rate| rate.zone_id).collect();
        let areas = areas_of(&read, &zones).await?;
        let book = Book { tariffs, rates, areas };
        let live = services.iter().any(|service| service.live_fee);
        let from = if live { senders::effective(&read, tenant, ask.org_id).await? } else { None };
        let from = from.map(ParcelSender::from);
        let mut offers = Vec::with_capacity(services.len());
        for service in services {
            let result = self.price(tenant, &ask, &service, load, &book, from.as_ref()).await?;
            offers.push(Offer { service, result });
        }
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
    ) -> Result<Result<Priced, Refusal>, Error> {
        let tariff = book.tariffs.get(&service.id);
        // Bảng phí lập khi cửa hàng còn bán bằng tiền tệ khác thì không dùng được cho đơn này.
        let tariff = tariff.filter(|tariff| tariff.currency == ask.currency.code());
        let grams = load.chargeable(tariff.and_then(|tariff| tariff.volume_divisor));
        if service.max_weight_grams.is_some_and(|most| grams > most) {
            return Ok(Err(Refusal::TooHeavy));
        }
        if service.max_length_mm.is_some_and(|most| load.longest_mm > most) {
            return Ok(Err(Refusal::TooLong));
        }
        if service.max_goods_minor.is_some_and(|most| ask.goods_minor > most) {
            return Ok(Err(Refusal::TooDear));
        }
        if service.live_fee {
            return Ok(self.ask_carrier(tenant, ask, service, load, from).await);
        }
        let Some(tariff) = tariff else { return Ok(Err(Refusal::NoTariff)) };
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
            return Ok(Err(match rates.iter().any(anywhere) {
                true => Refusal::TooHeavy,
                false if nowhere => Refusal::NoAddress,
                false => Refusal::NotThere,
            }));
        };
        Ok(Ok(Priced {
            fee_minor: fees::fee(rate, ask.currency, grams, ask.goods_minor)?,
            days: rate.min_days.zip(rate.max_days),
        }))
    }

    /// Hãng hỏng hay chậm không làm hỏng việc mua hàng: người mua chọn cách giao khác.
    async fn ask_carrier(
        &self,
        tenant: &TenantContext,
        ask: &Ask<'_>,
        service: &Service,
        load: Load,
        from: Option<&ParcelSender>,
    ) -> Result<Priced, Refusal> {
        let to_province_code = ask.province_code.ok_or(Refusal::NoAddress)?;
        let name = service.carrier.as_deref().unwrap_or_default();
        let carrier = self.carriers.get(name).ok_or(Refusal::CarrierSilent)?;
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
            Ok(Ok(Some(quote))) if quote.fee_minor >= 0 => {
                Ok(Priced { fee_minor: quote.fee_minor, days: quote.days })
            }
            Ok(Ok(None)) => Err(Refusal::NotThere),
            Ok(Ok(Some(_))) => {
                tracing::warn!(carrier = name, "a carrier answered a negative delivery fee");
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

/// Phần cắm vào `orders`.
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
            let (id, name) = (offer.service.id.to_string(), offer.service.name);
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
