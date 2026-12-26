//! Danh mục hành chính giả: hai tỉnh, hai xã còn hiệu lực, một xã đã hết. Không dùng `FakeAdministrativeUnits` của core: bật tính năng `testing` của
//! `autoxide-address` ở một module thì mọi module khác phải dựng lại phần lớn core (`scripts/same-features.py`).

use autoxide_address::api::{
    Address, AddressInput, AdministrativeUnit, AdministrativeUnits, UnitMapping,
};
use autoxide_kernel::error::{Error, FieldError};
use serde_json::json;

pub(super) struct Sample;

/// (tỉnh, tên tỉnh, xã, tên xã).
const COMMUNES: [(&str, &str, &str, &str); 2] = [
    ("01", "Thanh pho Ha Noi", "00004", "Phuong Ba Dinh"),
    ("79", "Thanh pho Ho Chi Minh", "26734", "Phuong Sai Gon"),
];
const EXPIRED: &str = "00001";

fn unused() -> Error {
    Error::internal("this module only validates addresses")
}

#[autoxide_kernel::async_trait]
impl AdministrativeUnits for Sample {
    async fn provinces(&self, _: &str, _: Option<&str>) -> Result<Vec<AdministrativeUnit>, Error> {
        Err(unused())
    }

    async fn communes(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
    ) -> Result<Vec<AdministrativeUnit>, Error> {
        Err(unused())
    }

    async fn replacements(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<Vec<UnitMapping>, Error> {
        Err(unused())
    }

    async fn validate(
        &self,
        input: AddressInput,
        field: &str,
        _: Option<&str>,
    ) -> Result<Result<Address, Vec<FieldError>>, Error> {
        let wrong = |code: &'static str| {
            Ok(Err(vec![FieldError::new(format!("{field}commune_code"), code, "is required")]))
        };
        if input.commune_code == EXPIRED {
            return wrong("address.unit_expired");
        }
        let found = COMMUNES.iter().find(|(province, _, commune, _)| {
            (*province, *commune) == (&input.province_code, &input.commune_code)
        });
        let Some((province, province_name, commune, commune_name)) = found else {
            return wrong("address.commune_not_in_province");
        };
        // Kiểu của core không dựng tay được từ ngoài (`non_exhaustive`), nhưng đọc từ JSON được.
        let address = json!({"country": input.country, "province_code": province, "province_name": province_name,
            "commune_code": commune, "commune_name": commune_name, "line": input.line});
        serde_json::from_value(address).map(Ok).map_err(Error::internal)
    }
}
