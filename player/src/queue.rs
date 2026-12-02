//! Which song comes next, in order or shuffled. Both orders wrap around

use crate::types::QueueItem;

#[derive(Debug, Default)]
pub struct Queue {
    items: Vec<QueueItem>,
    /// Made once per queue, so toggling shuffle keeps its order
    shuffled: Vec<usize>,
}

impl Queue {
    pub fn new(items: Vec<QueueItem>) -> Self {
        let mut shuffled: Vec<usize> = (0..items.len()).collect();
        fastrand::shuffle(&mut shuffled);
        Self { items, shuffled }
    }

    pub fn get(&self, index: usize) -> Option<&QueueItem> {
        self.items.get(index)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// `by` steps from `index` in the chosen order
    pub fn step(&self, index: usize, shuffle: bool, by: isize) -> Option<usize> {
        if self.items.is_empty() {
            return None;
        }
        let position = if shuffle {
            self.shuffled.iter().position(|&i| i == index)
        } else {
            (index < self.items.len()).then_some(index)
        }
        .unwrap_or(0) as isize;
        let len = self.items.len() as isize;
        let next = (position + by).rem_euclid(len) as usize;
        Some(if shuffle { self.shuffled[next] } else { next })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Sources;

    fn queue(len: usize) -> Queue {
        Queue::new(
            (0..len)
                .map(|i| QueueItem {
                    track_id: i as i64,
                    title: String::new(),
                    artist: String::new(),
                    album: String::new(),
                    artwork: None,
                    sources: Sources::default(),
                })
                .collect(),
        )
    }

    #[test]
    fn in_order_wraps() {
        let q = queue(3);
        assert_eq!(q.step(0, false, 1), Some(1));
        assert_eq!(q.step(2, false, 1), Some(0));
        assert_eq!(q.step(0, false, -1), Some(2));
        assert_eq!(queue(0).step(0, false, 1), None);
    }

    #[test]
    fn shuffled_visits_everything_once() {
        let q = queue(10);
        let mut seen = vec![q.step(4, true, 0).unwrap()];
        for _ in 0..9 {
            seen.push(q.step(*seen.last().unwrap(), true, 1).unwrap());
        }
        seen.sort();
        assert_eq!(seen, (0..10).collect::<Vec<_>>());
        // And back again
        let next = q.step(4, true, 1).unwrap();
        assert_eq!(q.step(next, true, -1), Some(4));
    }
}
