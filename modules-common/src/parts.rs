//! Chia một lần gửi tới nhiều nút thành các phần nhỏ dần.
//!
//! Core giới hạn số người nhận của cả một lần gửi, và chỉ nó biết mỗi nút có bao nhiêu người. Nên module gửi cả phần, bị từ chối vì quá đông
//! thì chia đôi rồi gửi lại từng nửa. Người với tới nhiều phần nhận mỗi phần một tin: chỉ xảy ra ở chuỗi rất lớn.

/// Một phần chưa gửi.
#[derive(Debug, PartialEq, Eq)]
pub struct Part<T> {
    /// Tên của phần, để đặt khoá chống trùng: cùng danh sách thì chạy lại vẫn ra cùng tên.
    pub name: String,
    pub items: Vec<T>,
}

/// Các phần còn phải gửi.
#[derive(Debug)]
pub struct Parts<T>(Vec<Part<T>>);

impl<T: Clone> Parts<T> {
    /// Chia `items` thành các phần tối đa `max` thứ.
    pub fn new(items: &[T], max: usize) -> Self {
        let parts = items.chunks(max.max(1)).enumerate();
        let part =
            |(at, items): (usize, &[T])| Part { name: at.to_string(), items: items.to_vec() };
        Parts(parts.map(part).rev().collect())
    }

    /// Phần kế tiếp.
    pub fn next_part(&mut self) -> Option<Part<T>> {
        self.0.pop()
    }

    /// Phần `part` quá đông: xếp hai nửa của nó vào chỗ. `false`: chỉ còn một thứ, không chia được nữa.
    pub fn halve(&mut self, part: &Part<T>) -> bool {
        if part.items.len() < 2 {
            return false;
        }
        let (first, second) = part.items.split_at(part.items.len() / 2);
        for (at, items) in [(1, second), (0, first)] {
            self.0.push(Part { name: format!("{}.{at}", part.name), items: items.to_vec() });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chia_doi_toi_khi_vua() {
        let mut parts = Parts::new(&[1, 2, 3, 4, 5, 6, 7], 5);
        let mut sent = Vec::new();
        while let Some(part) = parts.next_part() {
            // Mỗi lần gửi chỉ được hai thứ; số 4 một mình cũng quá đông.
            let fits = part.items.len() <= 2 && !part.items.contains(&4);
            if fits || !parts.halve(&part) {
                sent.push((part.name, part.items));
            }
        }
        let expected = [
            ("0.0", vec![1, 2]),
            ("0.1.0", vec![3]),
            ("0.1.1.0", vec![4]),
            ("0.1.1.1", vec![5]),
            ("1", vec![6, 7]),
        ];
        assert_eq!(sent, expected.map(|(name, items)| (name.to_owned(), items)));
        assert!(Parts::<u8>::new(&[], 5).next_part().is_none());
    }
}
