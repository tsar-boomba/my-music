//! What plays next: songs the user queued first, then the loaded ones in
//! order or shuffled. Edits to the loaded order last until it wraps around

use serde::{Deserialize, Serialize};

use crate::types::{QueueItem, QueueView, QueuedItem, Upcoming};

/// Loaded songs said with what they are, more than a list shows
const SHOWN: usize = 100;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Queue {
    /// Saved apart, they only change on a load
    #[serde(skip)]
    items: Vec<QueueItem>,
    /// The next round's order when shuffled, made ahead so it can be peeked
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
        self.items = items;
        self.order = (0..self.items.len()).collect();
        self.position = index.min(self.items.len().saturating_sub(1));
        self.playing = None;
        self.set_shuffle(shuffle);
    }

    /// All the loaded songs in a random order, `first` first
    fn shuffle(&self, first: Option<usize>) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.items.len())
            .filter(|&i| Some(i) != first)
            .collect();
        fastrand::shuffle(&mut order);
        order.splice(0..0, first);
        order
    }

    /// A new next round, not starting with the song this one ends on
    fn reshuffle(&mut self) {
        self.shuffled = self.shuffle(None);
        if self.shuffled.len() > 1 && self.shuffled.first() == self.order.last() {
            let other = fastrand::usize(1..self.shuffled.len());
            self.shuffled.swap(0, other);
        }
    }

    /// Loaded from disk, with its songs saved apart. Checked, a next round
    /// that doesn't fit is made again
    pub fn restored(mut self, items: Vec<QueueItem>, shuffle: bool) -> Option<Self> {
        self.items = items;
        let len = self.items.len();
        let fits = self.order.iter().all(|&i| i < len)
            && (self.order.is_empty() || self.position < self.order.len());
        if !fits {
            return None;
        }
        if shuffle && (self.shuffled.len() != len || self.shuffled.iter().any(|&i| i >= len)) {
            self.reshuffle();
        }
        Some(self)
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

    /// The loaded songs
    pub fn items(&self) -> &[QueueItem] {
        &self.items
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
        self.next_that(shuffle, |_| true)
    }

    /// `next`, past songs that aren't `ok`. The user's stay for later
    pub fn next_that(&mut self, shuffle: bool, ok: impl Fn(&QueueItem) -> bool) -> bool {
        if let Some(at) = self.user.iter().position(|q| ok(&q.item)) {
            self.playing = Some(self.user.remove(at));
            return true;
        }
        if self.order.is_empty() || !self.items.iter().any(&ok) {
            return false;
        }
        self.playing = None;
        loop {
            self.position += 1;
            if self.position >= self.order.len() {
                self.order = self.original(shuffle);
                self.position = 0;
                if shuffle {
                    self.reshuffle();
                }
            }
            if self.current().is_some_and(&ok) {
                return true;
            }
        }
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

    /// Back to the plain order, or a new shuffled one starting from the song
    /// playing so all the rest play after it
    pub fn set_shuffle(&mut self, shuffle: bool) {
        let index = self.index();
        if shuffle {
            self.order = self.shuffle(index);
            self.position = 0;
            self.reshuffle();
        } else {
            self.order = (0..self.items.len()).collect();
            self.position = index.unwrap_or(0);
            self.shuffled.clear();
        }
    }

    /// Where a song is in `QueueView`'s list, by its `QueuedItem` id or its
    /// index in the loaded songs
    pub fn find(&self, queued: bool, id: u32) -> Option<usize> {
        if queued {
            self.user.iter().position(|q| q.id == id)
        } else {
            let id = id as usize;
            self.order[self.upcoming()..].iter().position(|&i| i == id)
        }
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
        let next = &self.order[self.upcoming()..];
        let upcoming = next
            .iter()
            .take(SHOWN)
            .map(|&i| Upcoming {
                id: i as u32,
                track_id: self.items[i].track_id,
            })
            .collect();
        QueueView {
            queued: self.user.clone(),
            next: next.to_vec(),
            upcoming,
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
        // The picked song first, then every round plays all
        assert_eq!(playing(&q), 4);
        assert_eq!(q.view().next.len(), 9);
        for _ in 0..3 {
            let mut round = vec![playing(&q)];
            for _ in 0..9 {
                q.next(true);
                round.push(playing(&q));
            }
            round.sort();
            assert_eq!(round, (0..10).collect::<Vec<_>>());
            q.next(true);
        }
    }

    #[test]
    fn saved_and_restored_the_same() {
        let mut q = queue(6, 2, true);
        q.enqueue(vec![item(10)]);
        q.next(true);
        let back: Queue = serde_json::from_slice(&serde_json::to_vec(&q).unwrap()).unwrap();
        let back = back.restored(q.items().to_vec(), true).unwrap();
        assert_eq!(playing(&back), 10);
        assert_eq!(back.view(), q.view());
        assert_eq!(back.peek_ahead(true, 8), q.peek_ahead(true, 8));
    }

    #[test]
    fn a_shuffle_from_before_doesnt_spoil_restoring() {
        let mut q = queue(20, 0, true);
        q.set_shuffle(false);
        q.load((0..3).map(item).collect(), 1, false);
        let back: Queue = serde_json::from_slice(&serde_json::to_vec(&q).unwrap()).unwrap();
        assert_eq!(
            playing(&back.restored(q.items().to_vec(), false).unwrap()),
            1
        );

        let mut q = queue(20, 0, true);
        q.shuffled = vec![99];
        let items = q.items().to_vec();
        let mut back = q.restored(items, true).unwrap();
        for _ in 0..40 {
            back.next(true);
        }
        assert!(playing(&back) < 20);
    }

    #[test]
    fn says_which_songs_are_next() {
        let mut q = queue(150, 10, false);
        let view = q.view();
        assert_eq!(view.next.len(), 139);
        assert_eq!(view.upcoming.len(), SHOWN);
        assert_eq!((view.upcoming[0].id, view.upcoming[0].track_id), (11, 11));
        q.move_item(false, 2, 0);
        assert_eq!(q.view().upcoming[0].track_id, 13);
    }

    #[test]
    fn found_by_id_after_moving_on() {
        let mut q = queue(5, 0, false);
        q.enqueue(vec![item(10), item(11)]);
        let id = q.view().queued[1].id;
        assert_eq!(q.find(true, id), Some(1));
        assert_eq!(q.find(false, 3), Some(2));
        q.next(false);
        assert_eq!(q.find(true, id), Some(0));
        q.next(false);
        q.next(false);
        assert_eq!(q.find(false, 3), Some(1));
        assert_eq!(q.find(false, 1), None);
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
