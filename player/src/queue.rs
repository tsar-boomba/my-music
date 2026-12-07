//! What plays next: songs the user queued first, then the loaded ones in
//! order or shuffled. Edits to the loaded order last until it wraps around

use crate::types::{QueueItem, QueueView, QueuedItem};

#[derive(Debug, Default)]
pub struct Queue {
    items: Vec<QueueItem>,
    /// Made once per load, so toggling shuffle keeps its order
    shuffled: Vec<usize>,
    /// Indexes into `items` in play order, edits change this
    order: Vec<usize>,
    /// In `order`, the loaded song playing or last played
    position: usize,
    user: Vec<QueuedItem>,
    /// The user's song playing, if one is
    playing: Option<QueuedItem>,
    next_id: u32,
}

impl Queue {
    /// Replaces the loaded songs, the user's queue stays
    pub fn load(&mut self, items: Vec<QueueItem>, index: usize, shuffle: bool) {
        let mut shuffled: Vec<usize> = (0..items.len()).collect();
        fastrand::shuffle(&mut shuffled);
        self.items = items;
        self.shuffled = shuffled;
        self.order = self.original(shuffle);
        self.position = self.order.iter().position(|&i| i == index).unwrap_or(0);
        self.playing = None;
    }

    fn original(&self, shuffle: bool) -> Vec<usize> {
        if shuffle {
            self.shuffled.clone()
        } else {
            (0..self.items.len()).collect()
        }
    }

    /// The loaded song playing or last played
    pub fn index(&self) -> Option<usize> {
        self.order.get(self.position).copied()
    }

    pub fn current(&self) -> Option<&QueueItem> {
        match &self.playing {
            Some(queued) => Some(&queued.item),
            None => self.index().and_then(|i| self.items.get(i)),
        }
    }

    /// Songs left to play through, the loaded and the user's
    pub fn songs(&self) -> usize {
        self.order.len() + self.user.len()
    }

    pub fn playing_queued(&self) -> bool {
        self.playing.is_some()
    }

    /// The user's next song, else the next loaded one. Past the end, the
    /// loaded songs go back to how they were. False when there's nothing
    pub fn next(&mut self, shuffle: bool) -> bool {
        if !self.user.is_empty() {
            self.playing = Some(self.user.remove(0));
            return true;
        }
        if self.order.is_empty() {
            return false;
        }
        self.playing = None;
        self.position += 1;
        if self.position >= self.order.len() {
            self.order = self.original(shuffle);
            self.position = 0;
        }
        true
    }

    /// What `next` would play
    pub fn peek_next(&self, shuffle: bool) -> Option<&QueueItem> {
        self.peek_ahead(shuffle, 0)
    }

    /// What `next` would play after `n` more of them
    pub fn peek_ahead(&self, shuffle: bool, n: usize) -> Option<&QueueItem> {
        if let Some(queued) = self.user.get(n) {
            return Some(&queued.item);
        }
        let n = n - self.user.len();
        let left = self.order.len().saturating_sub(self.position + 1);
        let index = if n < left {
            self.order[self.position + 1 + n]
        } else {
            // Every wrap plays the original order again
            let original = self.original(shuffle);
            *original.get((n - left) % original.len().max(1))?
        };
        self.items.get(index)
    }

    /// From the user's song back to the loaded one before it, else the
    /// loaded one before this
    pub fn prev(&mut self) -> bool {
        if self.order.is_empty() {
            return false;
        }
        if self.playing.take().is_none() {
            self.position = (self.position + self.order.len() - 1) % self.order.len();
        }
        true
    }

    pub fn peek_prev(&self) -> Option<&QueueItem> {
        if self.order.is_empty() {
            return None;
        }
        let position = if self.playing.is_some() {
            self.position
        } else {
            (self.position + self.order.len() - 1) % self.order.len()
        };
        self.items.get(self.order[position])
    }

    /// Back to the plain or shuffled order, from the song playing
    pub fn set_shuffle(&mut self, shuffle: bool) {
        let index = self.index();
        self.order = self.original(shuffle);
        self.position = index
            .and_then(|index| self.order.iter().position(|&i| i == index))
            .unwrap_or(0);
    }

    pub fn enqueue(&mut self, items: Vec<QueueItem>) {
        for item in items {
            self.next_id = self.next_id.wrapping_add(1);
            self.user.push(QueuedItem {
                id: self.next_id,
                item,
            });
        }
    }

    pub fn clear_queued(&mut self) {
        self.user.clear();
    }

    /// Where the loaded songs left start in `order`
    fn upcoming(&self) -> usize {
        (self.position + 1).min(self.order.len())
    }

    /// False if either is out of range
    pub fn move_item(&mut self, queued: bool, from: usize, to: usize) -> bool {
        let start = self.upcoming();
        let len = if queued {
            self.user.len()
        } else {
            self.order.len() - start
        };
        if from >= len || to >= len {
            return false;
        }
        if queued {
            let item = self.user.remove(from);
            self.user.insert(to, item);
        } else {
            let index = self.order.remove(start + from);
            self.order.insert(start + to, index);
        }
        true
    }

    pub fn remove(&mut self, queued: bool, index: usize) -> bool {
        let start = self.upcoming();
        if queued {
            if index >= self.user.len() {
                return false;
            }
            self.user.remove(index);
        } else {
            if start + index >= self.order.len() {
                return false;
            }
            self.order.remove(start + index);
        }
        true
    }

    /// Jumps to one, the user's songs before it are skipped
    pub fn play(&mut self, queued: bool, index: usize) -> bool {
        if queued {
            if index >= self.user.len() {
                return false;
            }
            self.user.drain(..index);
            self.playing = Some(self.user.remove(0));
        } else {
            let start = self.upcoming();
            if start + index >= self.order.len() {
                return false;
            }
            self.position = start + index;
            self.playing = None;
        }
        true
    }

    pub fn view(&self) -> QueueView {
        QueueView {
            queued: self.user.clone(),
            next: self.order[self.upcoming()..].to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Sources;

    fn item(id: i64) -> QueueItem {
        QueueItem {
            track_id: id,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            artwork: None,
            sources: Sources::default(),
            album_id: None,
            gain: None,
        }
    }

    fn queue(len: usize, index: usize, shuffle: bool) -> Queue {
        let mut q = Queue::default();
        q.load((0..len as i64).map(item).collect(), index, shuffle);
        q
    }

    fn playing(q: &Queue) -> i64 {
        q.current().unwrap().track_id
    }

    #[test]
    fn peeking_ahead_matches_what_plays() {
        for shuffle in [false, true] {
            let mut q = queue(4, 1, shuffle);
            q.enqueue(vec![item(10), item(11)]);
            let ahead: Vec<i64> = (0..7)
                .map(|n| q.peek_ahead(shuffle, n).unwrap().track_id)
                .collect();
            let played: Vec<i64> = (0..7)
                .map(|_| {
                    q.next(shuffle);
                    playing(&q)
                })
                .collect();
            assert_eq!(ahead, played);
        }
    }

    #[test]
    fn in_order_wraps() {
        let mut q = queue(3, 2, false);
        assert!(q.next(false));
        assert_eq!(playing(&q), 0);
        assert!(q.prev());
        assert_eq!(playing(&q), 2);
        assert!(!queue(0, 0, false).next(false));
    }

    #[test]
    fn shuffled_visits_everything_once() {
        let mut q = queue(10, 4, true);
        // Starting mid shuffle it wraps early, after that each round plays all
        for _ in 0..10 {
            q.next(true);
        }
        let mut round = vec![playing(&q)];
        for _ in 0..9 {
            q.next(true);
            round.push(playing(&q));
        }
        round.sort();
        assert_eq!(round, (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn queued_songs_go_first_then_back_where_it_was() {
        let mut q = queue(4, 1, false);
        q.enqueue(vec![item(10), item(11)]);
        assert_eq!(q.peek_next(false).unwrap().track_id, 10);
        q.next(false);
        assert_eq!(playing(&q), 10);
        assert!(q.playing_queued());
        assert_eq!(q.index(), Some(1));
        q.next(false);
        assert_eq!(playing(&q), 11);
        q.next(false);
        assert_eq!(playing(&q), 2);
        assert!(!q.playing_queued());
    }

    #[test]
    fn back_from_a_queued_song_is_the_loaded_one() {
        let mut q = queue(3, 1, false);
        q.enqueue(vec![item(10)]);
        q.next(false);
        assert_eq!(q.peek_prev().unwrap().track_id, 1);
        q.prev();
        assert_eq!(playing(&q), 1);
    }

    #[test]
    fn edits_last_until_it_wraps() {
        let mut q = queue(4, 0, false);
        assert!(q.move_item(false, 2, 0));
        assert_eq!(q.view().next, [3, 1, 2]);
        assert!(q.remove(false, 1));
        assert_eq!(q.view().next, [3, 2]);
        q.next(false);
        assert_eq!(playing(&q), 3);
        q.next(false);
        q.next(false);
        // Around again, as loaded
        assert_eq!(playing(&q), 0);
        assert_eq!(q.view().next, [1, 2, 3]);
    }

    #[test]
    fn moves_stay_in_their_list() {
        let mut q = queue(3, 0, false);
        q.enqueue(vec![item(10), item(11)]);
        assert!(q.move_item(true, 1, 0));
        let ids: Vec<i64> = q.view().queued.iter().map(|q| q.item.track_id).collect();
        assert_eq!(ids, [11, 10]);
        assert!(!q.move_item(true, 0, 2));
        assert!(!q.move_item(false, 0, 2));
    }

    #[test]
    fn playing_a_queued_one_skips_those_before() {
        let mut q = queue(3, 0, false);
        q.enqueue(vec![item(10), item(11), item(12)]);
        assert!(q.play(true, 1));
        assert_eq!(playing(&q), 11);
        let ids: Vec<i64> = q.view().queued.iter().map(|q| q.item.track_id).collect();
        assert_eq!(ids, [12]);
        assert!(q.play(false, 1));
        assert_eq!(playing(&q), 2);
        // The user's queue still goes first
        assert_eq!(q.peek_next(false).unwrap().track_id, 12);
    }
}
