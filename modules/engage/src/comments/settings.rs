//! Cài đặt theo khách của phần bình luận (công tắc bật / tắt ở `switches.rs`).

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings, parsed_setting};

use super::text;

/// Số từ / cụm từ tối đa (giá trị cài đặt của core tối đa 4000 ký tự).
const WORDS_MAX: usize = 300;

pub(crate) const HELD_WORDS: TenantSetting = TenantSetting::new(
    "engage.comments_held_words",
    "Words or phrases, separated by commas or line breaks (at most 300): a comment that contains one, in its text or in \
     the name of its author, waits for a moderator. Upper and lower case are the same, accents are not; whole words only. \
     When unset, no word is held.",
)
.checked(check_words);

fn check_words(raw: &str) -> Result<(), FieldError> {
    parse_words(raw).map(drop)
}

fn parse_words(raw: &str) -> Result<Vec<String>, FieldError> {
    let mut words: Vec<String> =
        raw.split([',', '\n']).map(text::words_key).filter(|word| !word.is_empty()).collect();
    words.sort();
    words.dedup();
    if words.len() > WORDS_MAX {
        return Err(FieldError::new("value", "length", "must list at most {max} words")
            .with_param("max", WORDS_MAX));
    }
    Ok(words)
}

/// Từ nghi ngờ của khách, ở dạng đem so ([`text::words_key`]).
pub(crate) async fn held_words(
    settings: Option<&dyn TenantSettings>,
    tenant: &TenantContext,
) -> Result<Vec<String>, Error> {
    let Some(settings) = settings else { return Ok(Vec::new()) };
    Ok(parsed_setting(settings, tenant, &HELD_WORDS, parse_words).await?.unwrap_or_default())
}
