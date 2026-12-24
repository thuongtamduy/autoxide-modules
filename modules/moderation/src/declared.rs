//! Trường nhập của chính module này, khai như mọi module khác. Không trường nào được quét: từ khoá là thứ để TÌM, quét nó thì từ nào cũng khớp
//! chính mình.

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::api::{Field, Kind, Record, Source, Want};

pub(crate) struct Declared;

const FIELDS: &[Field] = &[
    Field::skip(
        "The words to look for and their settings: each would find itself.",
        &[
            "CreateKeywordRequest.phrase",
            "CreateKeywordRequest.group",
            "CreateKeywordRequest.except",
            "UpdateKeywordRequest.group",
            "UpdateKeywordRequest.except",
            "ImportKeywordsRequest.csv",
        ],
    ),
    Field::skip(
        "Settings of the AI service: a code, the name of a model, the version of a notice.",
        &["SetAiRequest.provider", "SetAiRequest.model", "SetAiRequest.accept_notice"],
    ),
];

#[autoxide_kernel::async_trait]
impl Source for Declared {
    fn module(&self) -> &'static str {
        "moderation"
    }

    fn kinds(&self) -> &'static [Kind] {
        &[]
    }

    fn fields(&self) -> &'static [Field] {
        FIELDS
    }

    async fn load(
        &self,
        _: &TenantContext,
        _: &str,
        _: &[Uuid],
        _: Want,
    ) -> Result<Vec<Record>, Error> {
        Ok(Vec::new())
    }

    async fn ids_after(
        &self,
        _: &TenantContext,
        _: &str,
        _: Uuid,
        _: u64,
    ) -> Result<Vec<Uuid>, Error> {
        Ok(Vec::new())
    }
}
