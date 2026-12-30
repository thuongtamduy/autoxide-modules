//! Migration của module, theo thứ tự chạy. Migration đã phát hành không sửa: thêm file mới và một dòng cuối [`all`].

mod m0001_create_entry;
mod m0002_entry_body;
mod m0003_publish;
mod m0004_page_tree;
mod m0005_create_redirect;
mod m0006_create_term;
mod m0007_create_author;
mod m0008_revisions;
mod m0009_schedule;
mod m0010_translations;
mod m0011_seo;
mod m0012_ai_label;
mod m0013_org;
mod m0014_placements;
mod m0015_redirect_source;
mod m0016_public_list;
mod m0017_sitemap;
mod m0018_revision_seo;
mod m0019_search;
mod m0020_revision_ai_label;
mod m0021_live_ai_label;
mod m0022_term_root_index;
mod m0023_banner_ai_label;
mod m0024_restriction;
mod m0025_seo_noindex_index;
mod m0026_term_seo;
mod m0027_banner_mobile_image;
mod m0030_term_address;
mod m0031_shared_keys;
mod m0032_find;
mod m0033_author_erased;
mod m0034_split_mark;
mod m0035_drop_relocation;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_entry::Migration),
        Box::new(m0002_entry_body::Migration),
        Box::new(m0006_create_term::Migration),
        Box::new(m0007_create_author::Migration),
        Box::new(m0005_create_redirect::Migration),
        // Số m0003 chia trước trong lộ trình nhưng ghép sau m0005 / m0006 / m0007 đã phát hành: thứ tự chạy là thứ tự
        // ở đây.
        Box::new(m0003_publish::Migration),
        Box::new(m0004_page_tree::Migration),
        Box::new(m0008_revisions::Migration),
        Box::new(m0015_redirect_source::Migration),
        Box::new(m0010_translations::Migration),
        Box::new(m0011_seo::Migration),
        Box::new(m0009_schedule::Migration),
        Box::new(m0016_public_list::Migration),
        Box::new(m0018_revision_seo::Migration),
        // Số m0014 chia trước trong lộ trình nhưng ghép sau m0018 đã có trên `main`.
        Box::new(m0014_placements::Migration),
        // m0017 (C12b) ghép sau m0018 và m0014 đã lên `main`: thứ tự chạy là thứ tự ở đây.
        Box::new(m0017_sitemap::Migration),
        // m0012 (C15) ghép sau m0014 / m0017 đã lên `main`.
        Box::new(m0012_ai_label::Migration),
        Box::new(m0019_search::Migration),
        // m0013 (C16) chia trước trong lộ trình, ghép sau m0019 đã lên `main`.
        Box::new(m0013_org::Migration),
        Box::new(m0020_revision_ai_label::Migration),
        Box::new(m0021_live_ai_label::Migration),
        Box::new(m0022_term_root_index::Migration),
        Box::new(m0023_banner_ai_label::Migration),
        Box::new(m0024_restriction::Migration),
        Box::new(m0025_seo_noindex_index::Migration),
        Box::new(m0026_term_seo::Migration),
        Box::new(m0027_banner_mobile_image::Migration),
        Box::new(m0030_term_address::Migration),
        Box::new(m0031_shared_keys::Migration),
        Box::new(m0032_find::Migration),
        Box::new(m0033_author_erased::Migration),
        Box::new(m0034_split_mark::Migration),
        Box::new(m0035_drop_relocation::Migration),
    ]
}
