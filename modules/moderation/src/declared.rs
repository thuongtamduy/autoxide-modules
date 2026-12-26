//! Trường nhập của chính module này, khai như mọi module khác. Không trường nào được quét: từ khoá là thứ để TÌM, quét nó thì từ nào cũng khớp
//! chính mình.

use autoxide_kernel::unstable::content::ContentField;

pub(crate) const FIELDS: &[ContentField] = &[
    ContentField::never(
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
    ContentField::never(
        "Settings of the AI service: a code, the name of a model, the version of a notice.",
        &["SetAiRequest.provider", "SetAiRequest.model", "SetAiRequest.accept_notice"],
    ),
];
