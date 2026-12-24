//! Cây mục của một menu, thuần bộ nhớ: không database, không async, nên test được từng luật riêng.
//!
//! Service đọc mọi mục của menu (tối đa [`MAX_ITEMS`]) vào [`Tree`], áp MỘT thay đổi, kiểm giới hạn, rồi ghi lại các
//! mục đổi chỗ (`parent_id` / `position`). Luật nằm ở đây, nên mọi đường sửa (thêm, chuyển, xoá, sắp lại) kiểm như
//! nhau.

use std::collections::HashMap;

use uuid::Uuid;

/// Số cấp tối đa (mục gốc là cấp 1).
pub(crate) const MAX_DEPTH: usize = 4;
/// Số mục tối đa của một menu.
pub(crate) const MAX_ITEMS: usize = 200;

/// Chỗ của một mục: cha và số thứ tự giữa các mục cùng cha.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Place {
    pub parent: Option<Uuid>,
    pub position: i32,
}

/// Vì sao một thay đổi cây bị từ chối.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Cha không có trong menu.
    ParentMissing,
    /// Chuyển mục vào chính nó hay vào mục con cháu của nó.
    Cycle,
    /// Quá [`MAX_DEPTH`] cấp.
    TooDeep,
    /// Quá [`MAX_ITEMS`] mục.
    TooMany,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Tree {
    parent: HashMap<Uuid, Option<Uuid>>,
    /// Mục con theo thứ tự, theo cha (`None` = mục gốc).
    children: HashMap<Option<Uuid>, Vec<Uuid>>,
}

impl Tree {
    /// Dựng từ các dòng `(id, parent_id, position)`. Dòng mồ côi (cha không có trong danh sách) coi là mục gốc, để
    /// một cây hỏng vẫn đọc và sửa được thay vì làm cả menu không mở nổi.
    pub(crate) fn from_rows(mut rows: Vec<(Uuid, Option<Uuid>, i32)>) -> Tree {
        rows.sort_by_key(|(id, _, position)| (*position, *id));
        let known: std::collections::HashSet<Uuid> = rows.iter().map(|(id, _, _)| *id).collect();
        let mut tree = Tree::default();
        for (id, parent, _) in rows {
            let parent = parent.filter(|parent| known.contains(parent) && *parent != id);
            tree.parent.insert(id, parent);
            tree.children.entry(parent).or_default().push(id);
        }
        tree
    }

    pub(crate) fn len(&self) -> usize {
        self.parent.len()
    }

    pub(crate) fn contains(&self, id: Uuid) -> bool {
        self.parent.contains_key(&id)
    }

    pub(crate) fn children_of(&self, parent: Option<Uuid>) -> &[Uuid] {
        self.children.get(&parent).map_or(&[], Vec::as_slice)
    }

    /// Cấp của mục: mục gốc là 1. Đi lên tối đa `len` bước, nên cây hỏng (vòng) không làm treo.
    fn depth(&self, id: Uuid) -> usize {
        let mut depth = 1;
        let mut current = id;
        while let Some(Some(parent)) = self.parent.get(&current) {
            depth += 1;
            current = *parent;
            if depth > self.len() + 1 {
                break;
            }
        }
        depth
    }

    /// Số cấp của cây con gốc `id` (một mục lẻ là 1).
    fn height(&self, id: Uuid) -> usize {
        let mut tallest = 1;
        let mut stack = vec![(id, 1usize)];
        while let Some((current, level)) = stack.pop() {
            tallest = tallest.max(level);
            // Giới hạn số lần duyệt phòng cây hỏng.
            if level > self.len() + 1 {
                break;
            }
            for child in self.children_of(Some(current)) {
                stack.push((*child, level + 1));
            }
        }
        tallest
    }

    /// `node` là `ancestor` hay nằm dưới `ancestor`.
    fn is_within(&self, node: Uuid, ancestor: Uuid) -> bool {
        let mut current = Some(node);
        let mut steps = 0;
        while let Some(id) = current {
            if id == ancestor {
                return true;
            }
            steps += 1;
            if steps > self.len() + 1 {
                return false;
            }
            current = self.parent.get(&id).copied().flatten();
        }
        false
    }

    /// `id` và mọi mục dưới nó.
    pub(crate) fn subtree(&self, id: Uuid) -> Vec<Uuid> {
        let mut found = Vec::new();
        let mut stack = vec![id];
        while let Some(current) = stack.pop() {
            if found.len() > self.len() {
                break;
            }
            found.push(current);
            stack.extend(self.children_of(Some(current)));
        }
        found
    }

    /// Thêm mục mới `id` dưới `parent`, ở vị trí `index` (hết cỡ hay `None`: cuối).
    pub(crate) fn add(
        &mut self,
        id: Uuid,
        parent: Option<Uuid>,
        index: Option<usize>,
    ) -> Result<(), Refusal> {
        if self.len() >= MAX_ITEMS {
            return Err(Refusal::TooMany);
        }
        if let Some(parent) = parent {
            if !self.contains(parent) {
                return Err(Refusal::ParentMissing);
            }
            if self.depth(parent) + 1 > MAX_DEPTH {
                return Err(Refusal::TooDeep);
            }
        }
        self.attach(id, parent, index);
        Ok(())
    }

    /// Chuyển mục `id` (cùng cây con của nó) tới `parent`, ở vị trí `index`. Không đổi gì nếu bị từ chối.
    pub(crate) fn relocate(
        &mut self,
        id: Uuid,
        parent: Option<Uuid>,
        index: Option<usize>,
    ) -> Result<(), Refusal> {
        if let Some(parent) = parent {
            if !self.contains(parent) {
                return Err(Refusal::ParentMissing);
            }
            if self.is_within(parent, id) {
                return Err(Refusal::Cycle);
            }
            if self.depth(parent) + self.height(id) > MAX_DEPTH {
                return Err(Refusal::TooDeep);
            }
        } else if self.height(id) > MAX_DEPTH {
            return Err(Refusal::TooDeep);
        }
        self.detach(id);
        self.attach(id, parent, index);
        Ok(())
    }

    /// Bỏ mục `id` và cả cây con; trả các id đã bỏ.
    pub(crate) fn remove(&mut self, id: Uuid) -> Vec<Uuid> {
        let removed = self.subtree(id);
        self.detach(id);
        for gone in &removed {
            self.parent.remove(gone);
            self.children.remove(&Some(*gone));
        }
        removed
    }

    /// Chỗ của mọi mục, thứ tự đánh số liên tục từ 0 giữa các mục cùng cha.
    pub(crate) fn places(&self) -> HashMap<Uuid, Place> {
        let mut places = HashMap::with_capacity(self.len());
        for (parent, ids) in &self.children {
            for (position, id) in ids.iter().enumerate() {
                let position = i32::try_from(position).unwrap_or(i32::MAX);
                places.insert(*id, Place { parent: *parent, position });
            }
        }
        places
    }

    fn detach(&mut self, id: Uuid) {
        let parent = self.parent.get(&id).copied().flatten();
        if let Some(siblings) = self.children.get_mut(&parent) {
            siblings.retain(|sibling| *sibling != id);
        }
    }

    fn attach(&mut self, id: Uuid, parent: Option<Uuid>, index: Option<usize>) {
        self.parent.insert(id, parent);
        let siblings = self.children.entry(parent).or_default();
        let index = index.map_or(siblings.len(), |index| index.min(siblings.len()));
        siblings.insert(index, id);
    }
}

/// Cây người dùng gửi để sắp lại: mỗi nút là một id kèm mục con.
#[derive(Debug, Clone)]
pub(crate) struct LayoutNode {
    pub id: Uuid,
    pub children: Vec<LayoutNode>,
}

/// Vì sao một cách sắp lại bị từ chối.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LayoutProblem {
    /// Một mục xuất hiện hai lần.
    Duplicate(Uuid),
    /// Mục không thuộc menu.
    Unknown(Uuid),
    /// Menu có mục mà cách sắp không nhắc tới (sắp lại không được làm mất mục).
    Missing(Uuid),
    TooDeep,
}

/// Dựng cây mới từ cách sắp `layout`; nó phải nhắc ĐÚNG MỖI mục của `current` một lần.
pub(crate) fn from_layout(current: &Tree, layout: &[LayoutNode]) -> Result<Tree, LayoutProblem> {
    let mut tree = Tree::default();
    let mut stack: Vec<(&LayoutNode, Option<Uuid>, usize)> =
        layout.iter().rev().map(|node| (node, None, 1)).collect();
    while let Some((node, parent, level)) = stack.pop() {
        if level > MAX_DEPTH {
            return Err(LayoutProblem::TooDeep);
        }
        if !current.contains(node.id) {
            return Err(LayoutProblem::Unknown(node.id));
        }
        if tree.contains(node.id) {
            return Err(LayoutProblem::Duplicate(node.id));
        }
        tree.attach(node.id, parent, None);
        stack.extend(node.children.iter().rev().map(|child| (child, Some(node.id), level + 1)));
    }
    let mut missing: Vec<Uuid> =
        current.parent.keys().copied().filter(|id| !tree.contains(*id)).collect();
    missing.sort();
    match missing.first() {
        Some(id) => Err(LayoutProblem::Missing(*id)),
        None => Ok(tree),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    /// 1 ─ 2 ─ 3 ─ 4 (bốn cấp), và 5 là mục gốc thứ hai.
    fn chain() -> Tree {
        Tree::from_rows(vec![
            (id(1), None, 0),
            (id(2), Some(id(1)), 0),
            (id(3), Some(id(2)), 0),
            (id(4), Some(id(3)), 0),
            (id(5), None, 1),
        ])
    }

    #[test]
    fn them_muc_vao_dung_cho_va_danh_so_lien_tuc() {
        let mut tree = Tree::default();
        tree.add(id(1), None, None).unwrap();
        tree.add(id(2), None, None).unwrap();
        tree.add(id(3), None, Some(0)).unwrap();
        assert_eq!(tree.children_of(None), [id(3), id(1), id(2)]);
        let places = tree.places();
        assert_eq!(places[&id(3)].position, 0);
        assert_eq!(places[&id(2)].position, 2);
        // Chỉ số quá lớn: xuống cuối.
        tree.add(id(4), None, Some(99)).unwrap();
        assert_eq!(tree.children_of(None).last(), Some(&id(4)));
    }

    #[test]
    fn chan_qua_bon_cap() {
        let mut tree = chain();
        assert_eq!(tree.add(id(9), Some(id(4)), None), Err(Refusal::TooDeep));
        assert_eq!(tree.add(id(9), Some(id(3)), None), Ok(()));
        // Chuyển cả cây con 1-2-3-4 (cao 4) xuống dưới mục 5: thành 5 cấp.
        assert_eq!(tree.relocate(id(1), Some(id(5)), None), Err(Refusal::TooDeep));
        // Chuyển mục 4 lên gốc thì được.
        assert_eq!(tree.relocate(id(4), None, None), Ok(()));
        assert_eq!(tree.children_of(Some(id(3))), [id(9)]);
    }

    #[test]
    fn chan_vong_khi_chuyen() {
        let mut tree = chain();
        assert_eq!(tree.relocate(id(1), Some(id(1)), None), Err(Refusal::Cycle));
        assert_eq!(tree.relocate(id(1), Some(id(3)), None), Err(Refusal::Cycle));
        assert_eq!(tree.relocate(id(2), Some(id(4)), None), Err(Refusal::Cycle));
        assert_eq!(tree.relocate(id(2), Some(id(77)), None), Err(Refusal::ParentMissing));
        // Bị từ chối thì cây không đổi.
        assert_eq!(tree.children_of(Some(id(1))), [id(2)]);
    }

    #[test]
    fn chuyen_trong_cung_cha_doi_thu_tu() {
        let mut tree = Tree::from_rows(vec![(id(1), None, 0), (id(2), None, 1), (id(3), None, 2)]);
        tree.relocate(id(3), None, Some(0)).unwrap();
        assert_eq!(tree.children_of(None), [id(3), id(1), id(2)]);
        tree.relocate(id(3), None, None).unwrap();
        assert_eq!(tree.children_of(None), [id(1), id(2), id(3)]);
    }

    #[test]
    fn chan_qua_hai_tram_muc() {
        let mut tree = Tree::default();
        for n in 0..MAX_ITEMS as u128 {
            tree.add(id(n + 1), None, None).unwrap();
        }
        assert_eq!(tree.add(id(999), None, None), Err(Refusal::TooMany));
    }

    #[test]
    fn xoa_muc_xoa_ca_cay_con_va_giu_so_thu_tu_lien_tuc() {
        let mut tree = chain();
        let mut gone = tree.remove(id(2));
        gone.sort();
        assert_eq!(gone, [id(2), id(3), id(4)]);
        assert_eq!(tree.len(), 2);
        assert!(tree.children_of(Some(id(1))).is_empty());
        let mut tree = Tree::from_rows(vec![(id(1), None, 0), (id(2), None, 1), (id(3), None, 2)]);
        tree.remove(id(1));
        let places = tree.places();
        assert_eq!((places[&id(2)].position, places[&id(3)].position), (0, 1));
    }

    #[test]
    fn cay_hong_van_doc_duoc() {
        // Cha không tồn tại, và một mục tự làm cha chính nó: coi là mục gốc, không treo.
        let tree = Tree::from_rows(vec![(id(1), Some(id(99)), 0), (id(2), Some(id(2)), 1)]);
        assert_eq!(tree.children_of(None), [id(1), id(2)]);
        // Vòng 1 → 2 → 1 (cả hai cha đều "tồn tại"): các phép đi lên vẫn dừng.
        let looped = Tree::from_rows(vec![(id(1), Some(id(2)), 0), (id(2), Some(id(1)), 0)]);
        assert!(looped.depth(id(1)) <= looped.len() + 2);
        assert!(looped.height(id(1)) <= looped.len() + 2);
        assert!(!looped.is_within(id(1), id(7)));
    }

    fn node(n: u128, children: Vec<LayoutNode>) -> LayoutNode {
        LayoutNode { id: id(n), children }
    }

    #[test]
    fn sap_lai_phai_nhac_dung_moi_muc_mot_lan() {
        let current = chain();
        let ok = [node(5, vec![node(4, vec![])]), node(1, vec![node(2, vec![node(3, vec![])])])];
        let tree = from_layout(&current, &ok).unwrap();
        assert_eq!(tree.children_of(None), [id(5), id(1)]);
        assert_eq!(tree.children_of(Some(id(5))), [id(4)]);

        let twice = [node(1, vec![node(1, vec![])])];
        assert_eq!(from_layout(&current, &twice).unwrap_err(), LayoutProblem::Duplicate(id(1)));
        let unknown = [node(77, vec![])];
        assert_eq!(from_layout(&current, &unknown).unwrap_err(), LayoutProblem::Unknown(id(77)));
        let partial = [node(1, vec![node(2, vec![node(3, vec![node(4, vec![])])])])];
        assert_eq!(from_layout(&current, &partial).unwrap_err(), LayoutProblem::Missing(id(5)));
        let deep = [node(1, vec![node(2, vec![node(3, vec![node(4, vec![node(5, vec![])])])])])];
        assert_eq!(from_layout(&current, &deep).unwrap_err(), LayoutProblem::TooDeep);
    }
}
